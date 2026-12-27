//! Inserting audio and video, and playing them in the slideshow.
//!
//! FFmpeg draws the poster frame and decodes video frames into the slide;
//! `ffplay` (shipped with FFmpeg) plays the sound.

use std::cell::RefCell;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::{Duration, Instant};

use loom_desktop::{FileFilter, OpenFileRequest};
use loom_media_runtime::{command, MediaCapabilities, PreviewConfiguration, PreviewSession};
use loom_present_core::{ImageAsset, MediaAsset, PresentationDocument, SlideElement};
use slint::{Model, Rgba8Pixel, SharedPixelBuffer, Timer, TimerMode};

use crate::deck_generation;
use crate::movie_export::{ffmpeg_path, TempDir, PROTOCOL_WHITELIST};
use crate::{refresh, set_failure_status, set_status, GuiState, PresentApp};

const FPS: u32 = 25;

/// The `ffplay` that belongs to the FFmpeg in use.
fn ffplay_path() -> PathBuf {
    let ffmpeg = ffmpeg_path();
    match ffmpeg.parent().filter(|p| !p.as_os_str().is_empty()) {
        Some(dir) => dir.join(format!("ffplay{}", std::env::consts::EXE_SUFFIX)),
        None => PathBuf::from("ffplay"),
    }
}

/// A running `ffplay`, stopped when dropped.
pub(crate) struct Sound(Child);

/// Runs a short FFmpeg job, killing it after `limit` so a bad file or a stuck
/// device cannot freeze the window.
// shortcut: still waits on the UI thread; move to a worker if large files make
// inserting feel slow.
fn output_within(mut command: Command, limit: Duration) -> Result<Output, String> {
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|_| "FFmpeg was not found. Install it or set LOOM_FFMPEG to its path.")?;
    let mut pipe = child.stderr.take().ok_or("no error stream")?;
    let reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = pipe.read_to_end(&mut bytes);
        bytes
    });
    let status = wait_within(&mut child, limit).ok_or("FFmpeg took too long and was stopped")?;
    Ok(Output {
        status,
        stdout: Vec::new(),
        stderr: reader.join().unwrap_or_default(),
    })
}

/// The exit status, or `None` after killing a process that outlived `limit`.
fn wait_within(child: &mut Child, limit: Duration) -> Option<std::process::ExitStatus> {
    let waiting = Instant::now();
    while waiting.elapsed() < limit {
        match child.try_wait() {
            Ok(Some(status)) => return Some(status),
            Ok(None) => std::thread::sleep(Duration::from_millis(10)),
            Err(_) => break,
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    None
}

impl Sound {
    fn play(player: &Path, file: &Path, forever: bool) -> Result<Self, String> {
        let mut command = command(player);
        command.args(["-nodisp", "-vn", "-autoexit", "-loglevel", "quiet"]);
        if forever {
            command.args(["-loop", "0"]);
        }
        command
            .args(["-protocol_whitelist", PROTOCOL_WHITELIST])
            .arg(file)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map(Sound)
            .map_err(|_| "Could not play sound: ffplay (part of FFmpeg) was not found".into())
    }
}

impl Drop for Sound {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Writes a clip where FFmpeg can read it, once per folder.
pub(crate) fn file_in(dir: &TempDir, asset: &MediaAsset) -> Result<PathBuf, String> {
    let path = dir.0.join(&asset.id);
    if !path.exists() {
        std::fs::write(&path, asset.bytes.as_slice()).map_err(|e| e.to_string())?;
    }
    Ok(path)
}

/// The first frame of a video, or the waveform of an audio file, as PNG.
fn poster(source: &Path, video: bool) -> Result<Vec<u8>, String> {
    let output = source.with_extension("poster.png");
    let filter = if video {
        "scale=min(1280\\,iw):-2"
    } else {
        "showwavespic=s=640x160:colors=#0071e3"
    };
    let mut render = command(ffmpeg_path());
    render
        .args(["-hide_banner", "-nostdin", "-y", "-loglevel", "error"])
        .args(["-protocol_whitelist", PROTOCOL_WHITELIST, "-i"])
        .arg(source)
        .args(["-filter_complex", filter, "-frames:v", "1"])
        .arg(&output);
    let run = output_within(render, Duration::from_secs(20))?;
    if !run.status.success() {
        let error = String::from_utf8_lossy(&run.stderr);
        return Err(error.lines().last().unwrap_or("FFmpeg failed").to_string());
    }
    std::fs::read(output).map_err(|e| e.to_string())
}

/// Reads a picked file and, for a clip on a slide, its poster frame.
fn load(path: &Path, video: bool) -> Result<(MediaAsset, ImageAsset), String> {
    let name = path
        .file_name()
        .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
    let length = std::fs::metadata(path).map_err(|e| e.to_string())?.len();
    if length > loom_present_core::MAX_MEDIA_BYTES as u64 {
        return Err("the file is too large to embed".into());
    }
    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    let media = MediaAsset::from_bytes(&name, bytes)?;
    if media.is_video() != video {
        return Err(format!(
            "'{name}' is not {} file",
            if video { "a video" } else { "an audio" }
        ));
    }
    let dir = TempDir::new("poster")?;
    let image = ImageAsset::from_bytes(&name, poster(&file_in(&dir, &media)?, video)?)?;
    Ok((media, image))
}

/// The Media popover: `audio` and `video` put a clip on the slide,
/// `soundtrack` and `remove-soundtrack` set the show's background audio.
pub(crate) fn media_action(app: &PresentApp, state: &std::rc::Rc<GuiState>, kind: &str) {
    if kind == "remove-soundtrack" {
        state.session.borrow_mut().set_soundtrack(None);
        refresh(app, state);
        return set_status(app, "Removed the soundtrack");
    }
    let video = kind == "video";
    let filter = FileFilter::new(
        if video { "Video" } else { "Audio" },
        loom_present_core::media_extensions(video),
    );
    let chosen = filter.map_err(|e| e.to_string()).and_then(|filter| {
        state
            .dialogs
            .open_file(&OpenFileRequest {
                title: if video {
                    "Choose a video".into()
                } else {
                    "Choose an audio file".into()
                },
                initial_directory: None,
                suggested_name: None,
                filters: vec![filter],
            })
            .map_err(|e| e.to_string())
    });
    let path = match chosen {
        Ok(Some(path)) => path,
        Ok(None) => return set_status(app, "Insert media cancelled"),
        Err(error) => return set_failure_status(app, format!("Media dialog failed: {error}")),
    };
    add_in_background(app, state, path, video, kind == "soundtrack");
}

/// Reads the file and renders its poster off the UI thread, then adds it to the
/// deck, unless another slide or deck is on screen by then.
fn add_in_background(
    app: &PresentApp,
    state: &std::rc::Rc<GuiState>,
    path: PathBuf,
    video: bool,
    soundtrack: bool,
) {
    if LOAD.with(Timer::running) {
        return set_status(app, "Still reading the previous file");
    }
    let target = on_screen(&state.session.borrow().document);
    let generation = deck_generation::current();
    let (send, loaded) = std::sync::mpsc::channel();
    let mut worker = Some(std::thread::spawn(move || {
        let _ = send.send(load(&path, video));
    }));
    set_status(app, "Reading the media file...");
    let weak = slint::ComponentHandle::as_weak(app);
    let state = state.clone();
    LOAD.with(|timer| {
        timer.start(TimerMode::Repeated, Duration::from_millis(30), move || {
            let result = match loaded.try_recv() {
                Ok(result) => result,
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => Err("the file could not be read".into()),
            };
            LOAD.with(Timer::stop);
            // Its temporary folder is gone once the thread has ended.
            if let Some(worker) = worker.take() {
                let _ = worker.join();
            }
            if let Some(app) = weak.upgrade() {
                add_loaded(&app, &state, (generation, &target), soundtrack, result);
            }
        });
    });
}

/// The deck and slide a picked file is meant for.
fn on_screen(document: &PresentationDocument) -> (String, String) {
    let slide = document.active_slide().map_or("", |s| s.id.as_str());
    (document.id.clone(), slide.to_string())
}

fn add_loaded(
    app: &PresentApp,
    state: &GuiState,
    (generation, target): (u64, &(String, String)),
    soundtrack: bool,
    loaded: Result<(MediaAsset, ImageAsset), String>,
) {
    let inserted = loaded.and_then(|(media, image)| {
        let name = media.name.clone();
        let mut session = state.session.borrow_mut();
        if let Some(error) = deck_generation::insertion_target_error(
            generation,
            deck_generation::current(),
            target,
            &session.document,
            soundtrack,
            &name,
        ) {
            return Err(error);
        }
        if soundtrack {
            session.set_soundtrack(Some(media));
            Ok(format!("{name} now plays through the slideshow"))
        } else {
            session.insert_media(media, image)?;
            Ok(format!("Inserted {name}"))
        }
    });
    match inserted {
        Ok(message) => {
            refresh(app, state);
            set_status(app, message);
        }
        Err(error) => set_failure_status(app, format!("Could not add the media: {error}")),
    }
}

/// The FFmpeg input that captures the default microphone.
fn microphone() -> Result<Vec<String>, String> {
    let input = if cfg!(windows) {
        let mut list = command(ffmpeg_path());
        list.args(["-hide_banner", "-list_devices", "true", "-f", "dshow", "-i"])
            .arg("dummy");
        let run = output_within(list, Duration::from_secs(5))?;
        let name = dshow_microphone(&String::from_utf8_lossy(&run.stderr))
            .ok_or("no microphone was found")?;
        ["-f", "dshow", "-i", &format!("audio={name}")].map(String::from)
    } else if cfg!(target_os = "macos") {
        ["-f", "avfoundation", "-i", ":0"].map(String::from)
    } else {
        ["-f", "pulse", "-i", "default"].map(String::from)
    };
    Ok(input.to_vec())
}

/// The first capture device in FFmpeg's DirectShow listing.
// shortcut: FFmpeg 4.4+ output and the first device only; add a picker when
// people need another one.
fn dshow_microphone(listing: &str) -> Option<String> {
    listing
        .lines()
        .filter(|line| line.trim_end().ends_with("(audio)"))
        .find_map(|line| line.split('"').nth(1).map(str::to_string))
}

/// FFmpeg capturing the narration of one slide.
struct Recorder {
    child: Child,
    file: PathBuf,
    slide: String,
    started: Instant,
    /// The deck generation when the take began; a take never joins another deck.
    generation: u64,
}

impl Recorder {
    fn start(input: &[String], file: PathBuf, slide: String) -> Result<Self, String> {
        let child = command(ffmpeg_path())
            .args(["-hide_banner", "-loglevel", "error", "-y"])
            .args(input)
            .args(["-c:a", "aac"])
            .arg(&file)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("could not start recording: {e}"))?;
        Ok(Self {
            child,
            file,
            slide,
            started: Instant::now(),
            generation: deck_generation::current(),
        })
    }

    /// Ends the capture and returns the audio with the time the slide was up.
    // shortcut: waits on the UI thread for FFmpeg to close the file (well under
    // a second); move to a thread if slide changes while recording feel slow.
    fn finish(mut self) -> Result<(String, MediaAsset, u32), String> {
        let ms = u32::try_from(self.started.elapsed().as_millis()).unwrap_or(u32::MAX);
        if let Some(mut stdin) = self.child.stdin.take() {
            let _ = stdin.write_all(b"q\n");
        }
        // A take that FFmpeg did not close cleanly may be cut short; an
        // earlier take of the slide is better than that.
        match wait_within(&mut self.child, Duration::from_secs(5)) {
            Some(status) if status.success() => {}
            _ => return Err("the microphone could not be recorded".into()),
        }
        let bytes = std::fs::read(&self.file)
            .map_err(|_| "the microphone could not be recorded".to_string())?;
        let media = MediaAsset::from_bytes("narration.m4a", bytes)?;
        Ok((std::mem::take(&mut self.slide), media, ms))
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

struct Video {
    element: usize,
    frames: Option<Receiver<Vec<u8>>>,
    worker: Option<Worker>,
    size: (u32, u32),
    taken: u64,
    /// When this video's decoder was started. Its frames count from here.
    begun: Instant,
}

/// A decoder thread, and what stops its FFmpeg process so the thread can end.
struct Worker {
    thread: std::thread::JoinHandle<()>,
    kill: Box<dyn Fn() + Send>,
    /// The folder of the clips that the decoder reads.
    owner: PathBuf,
}

/// Stopped decoders that have not ended yet, and the folders they read from. A
/// folder is removed once no stopped decoder that reads from it is left.
#[derive(Default)]
struct Lingering {
    workers: Vec<Worker>,
    folders: Vec<TempDir>,
}

/// How many stopped decoders may still be running before another clip is refused.
const MAX_LINGERING_DECODERS: usize = 4;
/// How often stopped decoders are checked for having ended.
const REAP_INTERVAL: Duration = Duration::from_millis(50);

// Stopping never waits on a decoder. It is killed, which ends a blocked read, and
// the reaper joins its thread once that thread has ended.
impl Drop for Video {
    fn drop(&mut self) {
        self.frames = None;
        if let Some(worker) = self.worker.take() {
            (worker.kill)();
            LINGERING.with(|lingering| lingering.borrow_mut().workers.push(worker));
            REAPER.with(|timer| timer.start(TimerMode::Repeated, REAP_INTERVAL, reap));
        }
    }
}

/// Joins the stopped decoders that have ended, and drops their folders once none
/// is left. Stops its own timer when nothing is left to check.
fn reap() {
    let idle = LINGERING.with(|lingering| {
        let mut lingering = lingering.borrow_mut();
        let (ended, running): (Vec<Worker>, Vec<Worker>) = std::mem::take(&mut lingering.workers)
            .into_iter()
            .partition(|worker| worker.thread.is_finished());
        lingering.workers = running;
        for worker in ended {
            let _ = worker.thread.join();
        }
        let Lingering { workers, folders } = &mut *lingering;
        folders.retain(|folder| workers.iter().any(|worker| worker.owner == folder.0));
        workers.is_empty()
    });
    if idle {
        REAPER.with(Timer::stop);
    }
}

/// Whether so many stopped decoders are still running that another must wait.
fn decoder_room() -> usize {
    LINGERING
        .with(|lingering| MAX_LINGERING_DECODERS.saturating_sub(lingering.borrow().workers.len()))
}

/// Decodes on its own thread, so a slow source never stalls the show. The
/// thread ends when the receiver is dropped or the decoder is stopped. Fails when
/// the decoder cannot be started, so the caller can report it.
fn decode_with(
    ffmpeg: PathBuf,
    element: usize,
    source: PathBuf,
    size: (u32, u32),
) -> Result<Video, String> {
    let (send, frames) = std::sync::mpsc::sync_channel(2);
    let owner = source.parent().map(Path::to_path_buf).unwrap_or_default();
    // Only the program is used to decode; `probe` would also need a full path.
    let capabilities = MediaCapabilities {
        ffmpeg,
        version: String::new(),
        hardware_accelerators: Default::default(),
        filters: Default::default(),
        encoders: Default::default(),
    };
    let configuration = PreviewConfiguration {
        source,
        width: size.0,
        height: size.1,
        frames_per_second: f64::from(FPS),
        sample_rate: 48_000,
        channels: 2,
        start_seconds: 0.0,
        video_queue_frames: 1,
        audio_queue_frames: 1,
    };
    // Started here rather than on the thread, so the show holds the handle that
    // stops the decoder.
    let mut session = PreviewSession::start(capabilities, configuration)
        .map_err(|error| format!("the video decoder did not start: {error}"))?;
    let kill = session.kill_handle();
    let thread = std::thread::spawn(move || {
        while let Ok(frame) = session.decode_video_frame() {
            if send.send(frame.rgba).is_err() {
                break;
            }
        }
    });
    Ok(Video {
        element,
        frames: Some(frames),
        worker: Some(Worker {
            thread,
            kill: Box::new(move || kill.kill()),
            owner,
        }),
        size,
        taken: 0,
        begun: Instant::now(),
    })
}

/// What is playing for the slide on screen.
#[derive(Default)]
struct Playing {
    slide: String,
    videos: Vec<Video>,
    sounds: Vec<Sound>,
    started: Option<Instant>,
    /// Replaying a recording: when to move on.
    advance_at: Option<Duration>,
    /// What the slide starts together, while a video waits for a decoder.
    held: Option<Held>,
}

/// The media of a slide that starts together, once each of its videos has a decoder.
struct Held {
    since: Instant,
    /// The deck the slide belongs to. Media of a deck that was replaced never starts.
    generation: u64,
    videos: Vec<HeldVideo>,
    /// Every clip sound of the slide, in order.
    sounds: Vec<PathBuf>,
    narration: Option<PathBuf>,
    advance_at: Option<Duration>,
}

struct HeldVideo {
    element: usize,
    file: PathBuf,
    size: (u32, u32),
}

/// How long a slide waits for its videos' decoders before it starts without them.
const HOLD_LIMIT: Duration = Duration::from_secs(2);

/// The size a slide's video is decoded at.
fn video_size(element: &SlideElement) -> (u32, u32) {
    let width = (element.width.clamp(64.0, 640.0) as u32) & !1;
    let height =
        ((width as f32 * element.height / element.width.max(1.0)) as u32).clamp(2, 720) & !1;
    (width, height)
}

struct Show {
    dir: TempDir,
    playing: Playing,
    soundtrack: Option<Sound>,
    /// Set while recording: the microphone input.
    microphone: Option<Vec<String>>,
    recorder: Option<Recorder>,
    takes: u32,
    /// Takes that reached the deck.
    saved: u32,
    /// The first thing that went wrong, reported when the show ends.
    failure: Option<String>,
    player: PathBuf,
    /// The FFmpeg program that decodes the videos of this show.
    decoder: PathBuf,
}

thread_local! {
    static SHOW: RefCell<Option<Show>> = const { RefCell::new(None) };
    /// The microphone for the show that is about to start.
    static RECORD_NEXT: RefCell<Option<Vec<String>>> = const { RefCell::new(None) };
    static TIMER: Timer = Timer::default();
    static LOAD: Timer = Timer::default();
    static REAPER: Timer = Timer::default();
    static LINGERING: RefCell<Lingering> = RefCell::new(Lingering::default());
}

/// Plays the slide on screen and, when recording, starts its take. Returns the
/// first failure; one broken player or clip does not stop the rest.
fn start_slide(show: &mut Show, document: &PresentationDocument) -> Result<(), String> {
    let Some(slide) = document.active_slide() else {
        reap();
        return Ok(());
    };
    // The outgoing slide's decoders are stopped first, so the ones that have already
    // ended are reaped before this slide's videos are admitted.
    drop(std::mem::take(&mut show.playing));
    reap();
    show.playing = Playing {
        slide: slide.id.clone(),
        ..Default::default()
    };
    let mut outcome = Ok(());
    let mut held = Held {
        since: Instant::now(),
        generation: crate::deck_generation::current(),
        videos: Vec::new(),
        sounds: Vec::new(),
        narration: None,
        advance_at: None,
    };
    for (index, element) in slide.elements.iter().enumerate() {
        let Some(media) = document.media_for(element) else {
            continue;
        };
        match file_in(&show.dir, media) {
            Ok(file) => {
                // A video's clip sound starts with the video, so it is not held apart.
                if media.is_video() {
                    held.videos.push(HeldVideo {
                        element: index,
                        file,
                        size: video_size(element),
                    });
                } else {
                    held.sounds.push(file);
                }
            }
            Err(error) => outcome = outcome.and(Err(error)),
        }
    }
    let narration = document.narrations.get(&slide.id);
    if let Some(narration) = narration.filter(|_| show.microphone.is_none()) {
        if let Some(media) = document.media.get(&narration.media) {
            held.advance_at = Some(Duration::from_millis(u64::from(narration.ms)));
            match file_in(&show.dir, media) {
                Ok(file) => held.narration = Some(file),
                Err(error) => outcome = outcome.and(Err(error)),
            }
        }
    }
    // A recording starts only when every video of the slide can get a decoder now.
    // Otherwise the take would hold speech over media that did not play, so the
    // slide is reported as not recorded and plays as it would without a recording.
    if show.microphone.is_some() {
        if held.videos.len() <= decoder_room() {
            outcome = start_take(show);
        } else {
            show.failure.get_or_insert_with(|| {
                "a video on a slide had no decoder, so that slide was not recorded".to_string()
            });
        }
    }
    show.playing.held = Some(held);
    let released = start_held(show);
    outcome.and(released)
}

/// Starts the held media of the slide on screen, and its clock, once every video of
/// the slide has a decoder. Narration, clip sound and the advance clock wait with the
/// videos, so the slide plays as one. A video still refused after `HOLD_LIMIT` is
/// left out and the rest start. Media of a replaced deck is dropped: the clock runs
/// over an empty slide, so the show still moves on.
fn start_held(show: &mut Show) -> Result<(), String> {
    let Some(held) = show.playing.held.as_ref() else {
        return Ok(());
    };
    if !held.videos.is_empty() {
        // Decoders that have ended free their places before the limit is checked.
        reap();
    }
    let Some(held) = show.playing.held.as_ref() else {
        return Ok(());
    };
    let usable = crate::deck_generation::is_current(held.generation);
    let room = decoder_room();
    // Videos that do not fit the free places wait for decoders to end, up to the hold limit.
    let short = usable && held.videos.len() > room;
    if short && held.since.elapsed() < HOLD_LIMIT {
        return Ok(());
    }
    let Some(held) = show.playing.held.take() else {
        return Ok(());
    };
    show.playing.started = Some(Instant::now());
    show.playing.advance_at = held.advance_at;
    let mut first_error = None;
    if !usable {
        return first_error.map_or(Ok(()), Err);
    }
    // Each video admitted takes one of the free places, so the stopping decoders that
    // the next slide leaves behind stay within the limit.
    let mut places = room;
    let mut refused = 0;
    for video in held.videos {
        if places == 0 {
            refused += 1;
            continue;
        }
        match decode_with(
            show.decoder.clone(),
            video.element,
            video.file.clone(),
            video.size,
        ) {
            Ok(decoded) => {
                places -= 1;
                show.playing.videos.push(decoded);
                play_sound(show, &video.file, &mut first_error);
            }
            Err(error) => {
                first_error.get_or_insert(error);
            }
        }
    }
    if refused > 0 {
        first_error.get_or_insert_with(|| {
            format!("earlier clips were still stopping, so {refused} video(s) did not start")
        });
    }
    for file in held.sounds.iter().chain(held.narration.iter()) {
        play_sound(show, file, &mut first_error);
    }
    first_error.map_or(Ok(()), Err)
}

/// Starts the take for the slide on screen, when recording. Called as the slide
/// starts, and only when the slide's videos can all start, so the take and the
/// media start together.
fn start_take(show: &mut Show) -> Result<(), String> {
    let Some(input) = show.microphone.clone() else {
        return Ok(());
    };
    show.takes += 1;
    let file = show.dir.0.join(format!("take-{}.m4a", show.takes));
    let recorder = Recorder::start(&input, file, show.playing.slide.clone())?;
    show.recorder = Some(recorder);
    Ok(())
}

/// Plays a sound for the slide on screen. The first failure is kept.
fn play_sound(show: &mut Show, file: &Path, first_error: &mut Option<String>) {
    match Sound::play(&show.player, file, false) {
        Ok(sound) => show.playing.sounds.push(sound),
        Err(error) => {
            first_error.get_or_insert(error);
        }
    }
}

/// Ends the take in progress, if any, and stores it in the deck.
fn save_take(state: &GuiState) {
    let recorder = SHOW.with(|cell| cell.borrow_mut().as_mut()?.recorder.take());
    let Some(recorder) = recorder else {
        return;
    };
    if !deck_generation::is_current(recorder.generation) {
        // Dropping the recorder stops FFmpeg; the take belongs to a deck that is gone.
        drop(recorder);
        SHOW.with(|cell| {
            if let Some(show) = cell.borrow_mut().as_mut() {
                show.failure.get_or_insert_with(|| {
                    "a recording was for a deck that was replaced, so it was not kept".into()
                });
            }
        });
        return;
    }
    let taken = recorder.finish();
    SHOW.with(|cell| {
        let mut cell = cell.borrow_mut();
        let Some(show) = cell.as_mut() else { return };
        match taken {
            Ok((slide, media, ms)) => {
                state
                    .session
                    .borrow_mut()
                    .record_narration(&slide, media, ms);
                show.saved += 1;
            }
            Err(error) => {
                show.failure.get_or_insert(error);
            }
        }
    });
}

/// Stores a take still in progress, so the edit check and any replacement see it.
pub(crate) fn finish_take(app: &PresentApp, state: &GuiState) {
    let saved = |cell: &RefCell<Option<Show>>| cell.borrow().as_ref().map_or(0, |show| show.saved);
    let before = SHOW.with(saved);
    save_take(state);
    if SHOW.with(saved) != before {
        refresh(app, state);
    }
}

/// Stops a take in progress without keeping it. Used before the deck it was
/// recorded for is replaced.
pub(crate) fn cancel_take() {
    let recorder = SHOW.with(|cell| cell.borrow_mut().as_mut()?.recorder.take());
    drop(recorder);
}

/// Starts the slideshow and records the voice-over and timing of each slide.
pub(crate) fn record_show(app: &PresentApp) {
    if app.get_is_preview_mode() {
        return set_status(app, "Leave the slideshow before recording");
    }
    // Looked up first, so a missing microphone never starts an unrecorded show.
    match microphone() {
        Ok(input) => RECORD_NEXT.set(Some(input)),
        Err(error) => return set_failure_status(app, format!("Cannot record: {error}")),
    }
    app.invoke_toggle_preview_mode();
}

/// Whether a recording show is running: the slideshow was started to record.
pub(crate) fn recording_show_running() -> bool {
    SHOW.with(|cell| {
        cell.borrow()
            .as_ref()
            .is_some_and(|show| show.microphone.is_some())
    })
}

/// Whether a take is recording right now, for tests of the show's timing.
#[cfg(test)]
pub(crate) fn take_in_progress() -> bool {
    SHOW.with(|cell| {
        cell.borrow()
            .as_ref()
            .is_some_and(|show| show.recorder.is_some())
    })
}

/// Starts a recording show with `input` in place of the microphone, so a test can
/// record without a capture device.
#[cfg(test)]
pub(crate) fn record_show_with_input_for_tests(app: &PresentApp, input: &[&str]) {
    RECORD_NEXT.set(Some(input.iter().map(|part| part.to_string()).collect()));
    app.invoke_toggle_preview_mode();
}

pub(crate) fn clear_narration(app: &PresentApp, state: &GuiState) {
    if state.session.borrow().document.narrations.is_empty() {
        return set_status(app, "This deck has no recorded narration");
    }
    state.session.borrow_mut().clear_narrations();
    refresh(app, state);
    set_status(app, "Removed the recorded narration");
}

/// Leaving the slideshow: keeps the last take, then stops everything.
pub(crate) fn end(app: &PresentApp, state: &GuiState) {
    save_take(state);
    let recorded = SHOW.with(|cell| {
        let mut cell = cell.borrow_mut();
        let show = cell.as_mut()?;
        show.microphone.as_ref()?;
        Some((show.saved, show.failure.take()))
    });
    stop();
    let Some((saved, failure)) = recorded else {
        return;
    };
    if saved > 0 {
        refresh(app, state);
    }
    match failure {
        Some(error) => set_failure_status(app, format!("Narration: {error}")),
        None if saved == 0 => set_status(app, "No narration was recorded"),
        None => set_status(app, "Recorded the slideshow narration"),
    }
}

fn tick(app: &PresentApp, state: &GuiState) {
    if !app.get_is_preview_mode() {
        return end(app, state);
    }
    let changed = SHOW.with(|cell| {
        let current = state.session.borrow();
        let current = current
            .document
            .active_slide()
            .map_or("", |s| s.id.as_str());
        cell.borrow()
            .as_ref()
            .is_some_and(|show| show.playing.slide != current)
    });
    if changed {
        save_take(state);
    }
    let mut advance = false;
    let session = state.session.borrow();
    let document = &session.document;
    let failed = SHOW.with(|cell| {
        let mut cell = cell.borrow_mut();
        let show = cell.as_mut()?;
        let current = document.active_slide().map_or("", |s| s.id.as_str());
        if show.playing.slide != current {
            if let Err(error) = start_slide(show, document) {
                show.failure.get_or_insert_with(|| error.clone());
                return Some(error);
            }
        }
        if let Err(error) = start_held(show) {
            show.failure.get_or_insert_with(|| error.clone());
            return Some(error);
        }
        let elapsed = show.playing.started.map_or(Duration::ZERO, |t| t.elapsed());
        if let Some(at) = show.playing.advance_at.filter(|at| elapsed >= *at) {
            advance = true;
            // A slide with click builds needs one more step per build.
            show.playing.advance_at = Some(at + Duration::from_secs(1));
        }
        let images = app.get_element_images();
        for video in &mut show.playing.videos {
            // Each video counts its frames from its own start.
            let due = (video.begun.elapsed().as_secs_f64() * f64::from(FPS)) as u64 + 1;
            let mut latest = None;
            while video.taken < due {
                let Some(frames) = &video.frames else { break };
                match frames.try_recv() {
                    Ok(frame) => {
                        latest = Some(frame);
                        video.taken += 1;
                    }
                    Err(TryRecvError::Empty | TryRecvError::Disconnected) => break,
                }
            }
            if let Some(frame) = latest {
                if video.element < images.row_count() {
                    let buffer = SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(
                        &frame,
                        video.size.0,
                        video.size.1,
                    );
                    images.set_row_data(video.element, slint::Image::from_rgba8(buffer));
                }
            }
        }
        None
    });
    drop(session);
    if let Some(error) = failed {
        set_failure_status(app, error);
    }
    if advance {
        app.invoke_next_slide();
    }
}

/// Entering the slideshow: starts the soundtrack and follows the slides.
pub(crate) fn start(app: &PresentApp, state: &std::rc::Rc<GuiState>) {
    stop();
    let microphone = RECORD_NEXT.take();
    if microphone.is_some() {
        state.session.borrow_mut().checkpoint();
    }
    let session = state.session.borrow();
    let document = &session.document;
    let soundtrack = document
        .soundtrack
        .as_ref()
        .and_then(|id| document.media.get(id));
    let has_clips = document
        .slides
        .iter()
        .flat_map(|s| &s.elements)
        .any(|e| document.media_for(e).is_some());
    if soundtrack.is_none() && !has_clips && microphone.is_none() && document.narrations.is_empty()
    {
        return;
    }
    let dir = match TempDir::new("show") {
        Ok(dir) => dir,
        Err(error) => return set_failure_status(app, error),
    };
    let player = ffplay_path();
    let mut failure = None;
    let soundtrack = soundtrack.and_then(|media| {
        file_in(&dir, media)
            .and_then(|file| Sound::play(&player, &file, true))
            .map_err(|error| failure = Some(error))
            .ok()
    });
    if let Some(error) = &failure {
        set_failure_status(app, error.clone());
    }
    SHOW.with(|cell| {
        *cell.borrow_mut() = Some(Show {
            dir,
            playing: Playing::default(),
            soundtrack,
            microphone,
            recorder: None,
            takes: 0,
            saved: 0,
            failure,
            player,
            decoder: ffmpeg_path(),
        })
    });
    let weak = slint::ComponentHandle::as_weak(app);
    let state = state.clone();
    TIMER.with(|timer| {
        timer.start(
            TimerMode::Repeated,
            Duration::from_millis(u64::from(1000 / FPS)),
            move || {
                if let Some(app) = weak.upgrade() {
                    tick(&app, &state);
                }
            },
        );
    });
}

/// Leaving the slideshow (or the app): every player and decoder stops.
pub(crate) fn stop() {
    TIMER.with(Timer::stop);
    // The sounds drop, and so stop, before their files are removed.
    let show = SHOW.with(|cell| cell.borrow_mut().take());
    if let Some(Show {
        dir,
        playing,
        soundtrack,
        recorder,
        ..
    }) = show
    {
        drop((playing, soundtrack, recorder));
        // A decoder still stopping reads its clips from `dir`, so the folder waits for it.
        let stopping = LINGERING.with(|lingering| {
            lingering
                .borrow()
                .workers
                .iter()
                .any(|worker| worker.owner == dir.0)
        });
        if stopping {
            LINGERING.with(|lingering| lingering.borrow_mut().folders.push(dir));
        } else {
            drop(dir);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stopping_decoders_are_bounded_while_they_are_still_running() {
        for _ in 0..MAX_LINGERING_DECODERS {
            let (release, blocked) = std::sync::mpsc::channel::<()>();
            let thread = std::thread::spawn(move || {
                let _ = blocked.recv();
            });
            let worker = Worker {
                owner: PathBuf::new(),
                thread,
                kill: Box::new(move || {
                    let _ = release.send(());
                }),
            };
            LINGERING.with(|lingering| lingering.borrow_mut().workers.push(worker));
        }
        assert!(
            (decoder_room() == 0),
            "a full set of stopping decoders must refuse another clip"
        );
        // Ending them lets the reaper clear the list.
        LINGERING.with(|lingering| {
            for worker in &lingering.borrow().workers {
                (worker.kill)();
            }
        });
        let deadline = Instant::now() + Duration::from_secs(10);
        while (decoder_room() == 0) && Instant::now() < deadline {
            reap();
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(!(decoder_room() == 0), "the reaper did not clear them");
    }

    #[cfg(unix)]
    #[test]
    fn a_stopped_decoder_is_killed_and_its_folder_outlives_it_only_until_it_ends() {
        use std::os::unix::fs::PermissionsExt;
        let show_dir = TempDir::new("stalled-show").unwrap();
        let folder = show_dir.0.clone();
        // A stand-in FFmpeg that never writes a frame, so its reads block.
        let fake = folder.join("fake-ffmpeg");
        std::fs::write(&fake, "#!/bin/sh\nexec sleep 30\n").unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        let clip = folder.join("clip.mp4");
        std::fs::write(&clip, b"not a real clip").unwrap();
        let video = decode_with(fake, 0, clip, (64, 64)).unwrap();
        let show = Show {
            dir: show_dir,
            playing: Playing {
                videos: vec![video],
                ..Default::default()
            },
            soundtrack: None,
            microphone: None,
            recorder: None,
            takes: 0,
            saved: 0,
            failure: None,
            player: PathBuf::new(),
            decoder: PathBuf::new(),
        };
        SHOW.with(|cell| *cell.borrow_mut() = Some(show));
        std::thread::sleep(Duration::from_millis(50));

        let started = Instant::now();
        stop();
        assert!(
            started.elapsed() < Duration::from_millis(200),
            "stopping the show waited on its decoder"
        );
        assert!(
            folder.exists(),
            "the folder was removed while its decoder was still reading from it"
        );
        // Once the stopped decoder has ended, its folder is removed.
        let deadline = Instant::now() + Duration::from_secs(10);
        while folder.exists() && Instant::now() < deadline {
            reap();
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(!folder.exists(), "the folder outlived its decoder");
    }

    #[cfg(unix)]
    #[test]
    fn the_next_slide_gets_its_video_after_a_slide_of_four_videos_has_ended() {
        use std::os::unix::fs::PermissionsExt;
        let show_dir = TempDir::new("next-slide-video").unwrap();
        // A stand-in FFmpeg that ends at once, so every outgoing decoder finishes.
        let fake = show_dir.0.join("fake-ffmpeg");
        std::fs::write(&fake, "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut playing = Playing::default();
        for element in 0..MAX_LINGERING_DECODERS {
            let source = show_dir.0.join(format!("outgoing-{element}.mp4"));
            std::fs::write(&source, b"not a real clip").unwrap();
            playing
                .videos
                .push(decode_with(fake.clone(), element, source, (64, 64)).unwrap());
        }
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline
            && !playing.videos.iter().all(|video| {
                video
                    .worker
                    .as_ref()
                    .is_some_and(|worker| worker.thread.is_finished())
            })
        {
            std::thread::sleep(Duration::from_millis(10));
        }

        let mut session =
            loom_present_core::PresentationSession::new(PresentationDocument::new("d", "D"));
        let mut png = Vec::new();
        image::RgbaImage::new(2, 2)
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let clip = MediaAsset::from_bytes("next.mp4", vec![9; 16]).unwrap();
        let poster = ImageAsset::from_bytes("next.png", png).unwrap();
        session.insert_media(clip, poster).unwrap();
        let mut show = Show {
            dir: show_dir,
            playing,
            soundtrack: None,
            microphone: None,
            recorder: None,
            takes: 0,
            saved: 0,
            failure: None,
            player: PathBuf::new(),
            decoder: fake.clone(),
        };

        // The sound of the next clip may fail here (no player is installed in the
        // test); the video admission is what this test checks.
        if let Err(error) = start_slide(&mut show, &session.document) {
            assert!(
                !error.contains("still stopping"),
                "the outgoing decoders that had already ended refused the next video: {error}"
            );
        }
        assert_eq!(
            show.playing.videos.len(),
            1,
            "the next slide's video was not started"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_recorded_slide_without_a_decoder_is_not_recorded_and_plays_nothing() {
        block_decoder_limit();
        let (mut show, session) = show_with_video("mic-hold.mp4", PathBuf::new());
        show.microphone = Some(
            ["-f", "lavfi", "-i", "anullsrc=r=48000:cl=stereo"]
                .map(String::from)
                .to_vec(),
        );
        let _ = start_slide(&mut show, &session.document);
        release_decoder_limit();
        // No take is attempted for a slide whose video has no decoder, so no speech is
        // saved against media that did not play.
        assert_eq!(
            show.takes, 0,
            "a take was attempted for a slide whose video had no decoder"
        );
        assert!(
            show.recorder.is_none(),
            "a recorder was started for that slide"
        );
        assert!(
            show.playing.videos.is_empty(),
            "a video started while the decoder limit held"
        );
        assert!(
            show.playing.sounds.is_empty(),
            "a clip sound started while its video was refused"
        );
        assert!(
            show.failure
                .as_deref()
                .is_some_and(|error| error.contains("not recorded")),
            "the slide that was not recorded was not reported"
        );
    }

    #[cfg(unix)]
    #[test]
    fn the_decoder_limit_counts_the_videos_a_slide_admits() {
        // No decoder is stopping, so the slide has every place; five videos can take
        // only four of them, or the next slide would leave more than the limit stopping.
        let (mut show, _session) = show_with_video("five.mp4", PathBuf::new());
        let videos = (0..MAX_LINGERING_DECODERS + 1)
            .map(|element| {
                let file = show.dir.0.join(format!("five-{element}.mp4"));
                std::fs::write(&file, b"not a real clip").unwrap();
                HeldVideo {
                    element,
                    file,
                    size: (2, 2),
                }
            })
            .collect();
        show.playing.held = Some(Held {
            since: Instant::now() - HOLD_LIMIT - Duration::from_secs(1),
            generation: crate::deck_generation::current(),
            videos,
            sounds: Vec::new(),
            narration: None,
            advance_at: None,
        });
        let _ = start_held(&mut show);
        assert_eq!(
            show.playing.videos.len(),
            MAX_LINGERING_DECODERS,
            "the slide admitted more videos than the decoder limit leaves room for"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_video_left_out_after_the_hold_limit_takes_its_sound_with_it() {
        block_decoder_limit();
        // `true` exits at once, so a sound that starts is recorded as one.
        let (mut show, session) = show_with_video("left-out.mp4", PathBuf::from("true"));
        start_slide(&mut show, &session.document).expect("the video waits");
        show.playing.held.as_mut().expect("held").since =
            Instant::now() - HOLD_LIMIT - Duration::from_secs(1);
        let _ = start_held(&mut show);
        release_decoder_limit();
        assert!(
            show.playing.videos.is_empty(),
            "a video started over the limit"
        );
        assert!(
            show.playing.sounds.is_empty(),
            "the sound of a video left out started"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_decoder_that_cannot_start_is_reported_not_taken_for_a_video() {
        let show_dir = TempDir::new("decoder-start").unwrap();
        let source = show_dir.0.join("clip.mp4");
        std::fs::write(&source, b"not a real clip").unwrap();
        let result = decode_with(
            PathBuf::from("/no/such/ffmpeg-for-this-test"),
            0,
            source,
            (64, 64),
        );
        assert!(
            result.is_err(),
            "a decoder that did not start was accepted as a video"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_stopped_show_does_not_keep_its_folder_for_another_shows_decoder() {
        // Another show's decoder is still stopping.
        let (release, blocked) = std::sync::mpsc::channel::<()>();
        let thread = std::thread::spawn(move || {
            let _ = blocked.recv();
        });
        let other = TempDir::new("other-show").unwrap();
        let worker = Worker {
            thread,
            kill: Box::new(move || {
                let _ = release.send(());
            }),
            owner: other.0.clone(),
        };
        LINGERING.with(|lingering| lingering.borrow_mut().workers.push(worker));
        let dir = TempDir::new("stopped-show").unwrap();
        let folder = dir.0.clone();
        let show = Show {
            dir,
            playing: Playing::default(),
            soundtrack: None,
            microphone: None,
            recorder: None,
            takes: 0,
            saved: 0,
            failure: None,
            player: PathBuf::new(),
            decoder: PathBuf::new(),
        };
        SHOW.with(|cell| *cell.borrow_mut() = Some(show));
        stop();
        release_decoder_limit();
        assert!(
            !folder.exists(),
            "a stopped show's folder is kept for another show's decoder"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_video_the_decoder_limit_refused_starts_once_the_stopping_decoders_end() {
        // Four decoders stay blocked after being stopped, which fills the limit.
        for _ in 0..MAX_LINGERING_DECODERS {
            let (release, blocked) = std::sync::mpsc::channel::<()>();
            let thread = std::thread::spawn(move || {
                let _ = blocked.recv();
            });
            let worker = Worker {
                owner: PathBuf::new(),
                thread,
                kill: Box::new(move || {
                    let _ = release.send(());
                }),
            };
            LINGERING.with(|lingering| lingering.borrow_mut().workers.push(worker));
        }
        let show_dir = TempDir::new("refused-video").unwrap();
        let mut session =
            loom_present_core::PresentationSession::new(PresentationDocument::new("d", "D"));
        let mut png = Vec::new();
        image::RgbaImage::new(2, 2)
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let clip = MediaAsset::from_bytes("refused.mp4", vec![9; 16]).unwrap();
        let poster = ImageAsset::from_bytes("refused.png", png).unwrap();
        session.insert_media(clip, poster).unwrap();
        let decoder = fake_decoder(&show_dir);
        let mut show = Show {
            dir: show_dir,
            playing: Playing::default(),
            soundtrack: None,
            microphone: None,
            recorder: None,
            takes: 0,
            saved: 0,
            failure: None,
            player: PathBuf::new(),
            decoder,
        };

        start_slide(&mut show, &session.document)
            .expect("a refused video is not a failure of the slide");
        assert!(
            show.playing.videos.is_empty(),
            "a video started while the decoder limit held"
        );
        assert!(
            show.playing.started.is_none(),
            "the slide clock started before its refused video"
        );

        // Ending the stopped decoders frees the limit; a later tick starts the video.
        LINGERING.with(|lingering| {
            for worker in &lingering.borrow().workers {
                (worker.kill)();
            }
        });
        let deadline = Instant::now() + Duration::from_secs(5);
        while show.playing.videos.is_empty() && Instant::now() < deadline {
            // The clip's sound fails here (no player is installed in the test); the
            // video's admission is what this test checks.
            let _ = start_held(&mut show);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            show.playing.videos.len(),
            1,
            "the refused video never started after the decoders ended"
        );
    }

    #[cfg(unix)]
    /// Fills the decoder limit with decoders that stay blocked until released.
    fn block_decoder_limit() {
        for _ in 0..MAX_LINGERING_DECODERS {
            let (release, blocked) = std::sync::mpsc::channel::<()>();
            let thread = std::thread::spawn(move || {
                let _ = blocked.recv();
            });
            let worker = Worker {
                owner: PathBuf::new(),
                thread,
                kill: Box::new(move || {
                    let _ = release.send(());
                }),
            };
            LINGERING.with(|lingering| lingering.borrow_mut().workers.push(worker));
        }
    }

    #[cfg(unix)]
    fn release_decoder_limit() {
        LINGERING.with(|lingering| {
            for worker in &lingering.borrow().workers {
                (worker.kill)();
            }
        });
    }

    /// A stand-in FFmpeg that ends at once, so the tests do not need FFmpeg installed.
    #[cfg(unix)]
    fn fake_decoder(dir: &TempDir) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let fake = dir.0.join("fake-ffmpeg");
        std::fs::write(&fake, "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        fake
    }

    #[cfg(unix)]
    /// A show whose slide has one video, played with `player`.
    fn show_with_video(
        name: &str,
        player: PathBuf,
    ) -> (Show, loom_present_core::PresentationSession) {
        let mut session =
            loom_present_core::PresentationSession::new(PresentationDocument::new("d", "D"));
        let mut png = Vec::new();
        image::RgbaImage::new(2, 2)
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let clip = MediaAsset::from_bytes(name, vec![9; 16]).unwrap();
        let poster = ImageAsset::from_bytes("poster.png", png).unwrap();
        session.insert_media(clip, poster).unwrap();
        let dir = TempDir::new("held-video").unwrap();
        let decoder = fake_decoder(&dir);
        let show = Show {
            dir,
            playing: Playing::default(),
            soundtrack: None,
            microphone: None,
            recorder: None,
            takes: 0,
            saved: 0,
            failure: None,
            player,
            decoder,
        };
        (show, session)
    }

    #[cfg(unix)]
    #[test]
    fn a_video_queued_for_a_replaced_deck_does_not_start() {
        block_decoder_limit();
        let (mut show, session) = show_with_video("replaced.mp4", PathBuf::new());
        start_slide(&mut show, &session.document).expect("the slide starts");
        // Another deck replaces this one, with the same slide on screen.
        crate::deck_generation::advance();
        release_decoder_limit();
        for _ in 0..50 {
            let _ = start_held(&mut show);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(
            show.playing.videos.is_empty(),
            "a video queued for the replaced deck started over the new deck"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_deferred_playback_failure_is_returned_to_the_caller() {
        block_decoder_limit();
        // The player is missing, so the clip's sound cannot start.
        let (mut show, session) =
            show_with_video("deferred-failure.mp4", PathBuf::from("no-such-ffplay"));
        start_slide(&mut show, &session.document).expect("the video waits; nothing fails yet");
        release_decoder_limit();
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut result = Ok(());
        while show.playing.videos.is_empty() && result.is_ok() && Instant::now() < deadline {
            result = start_held(&mut show);
            std::thread::sleep(Duration::from_millis(10));
        }
        let error = result.expect_err("a deferred sound failure was not reported");
        assert!(error.contains("ffplay"), "{error}");
    }

    #[test]
    fn a_stalled_decoder_does_not_hold_up_the_window_when_the_show_ends() {
        // Stands in for a decoder blocked on a pipe read that never returns.
        let (release, blocked) = std::sync::mpsc::channel::<()>();
        let thread = std::thread::spawn(move || {
            let _ = blocked.recv();
        });
        let video = Video {
            element: 0,
            frames: None,
            worker: Some(Worker {
                owner: PathBuf::new(),
                thread,
                kill: Box::new(move || {
                    let _ = release.send(());
                }),
            }),
            size: (2, 2),
            taken: 0,
            begun: Instant::now(),
        };
        let (done_send, done) = std::sync::mpsc::channel::<()>();
        std::thread::spawn(move || {
            drop(video);
            let _ = done_send.send(());
        });
        let returned = done.recv_timeout(Duration::from_secs(5)).is_ok();
        assert!(
            returned,
            "dropping a show must not wait on a decoder that has stalled"
        );
    }

    #[test]
    fn a_picked_video_gets_a_poster_and_decodes_frames() {
        if Command::new(ffmpeg_path())
            .arg("-version")
            .output()
            .is_err()
        {
            eprintln!("skipping: FFmpeg is not installed");
            return;
        }
        let dir = TempDir::new("media-test").unwrap();
        let file = dir.0.join("clip.mp4");
        let made = Command::new(ffmpeg_path())
            .args(["-loglevel", "error", "-f", "lavfi", "-i"])
            .arg("testsrc=size=64x48:rate=25:duration=0.4")
            .args(["-pix_fmt", "yuv420p"])
            .arg(&file)
            .status()
            .unwrap();
        assert!(made.success());
        let (media, poster) = load(&file, true).unwrap();
        assert!(media.is_video());
        assert_eq!((poster.width, poster.height), (64, 48));
        assert!(load(&file, false).is_err(), "a video is not an audio file");
        let video = decode_with(ffmpeg_path(), 0, file, (32, 24)).unwrap();
        let frame = video
            .frames
            .as_ref()
            .unwrap()
            .recv_timeout(Duration::from_secs(20))
            .expect("a decoded frame");
        assert_eq!(frame.len(), 32 * 24 * 4);
    }

    #[test]
    fn a_take_stops_on_request_and_keeps_its_audio() {
        let listing = "[dshow @ 1] \"Cam\" (video)\n[dshow @ 1] \"Mic (USB)\" (audio)\n";
        assert_eq!(dshow_microphone(listing).as_deref(), Some("Mic (USB)"));
        if Command::new(ffmpeg_path())
            .arg("-version")
            .output()
            .is_err()
        {
            eprintln!("skipping: FFmpeg is not installed");
            return;
        }
        let dir = TempDir::new("take-test").unwrap();
        // A live generator stands in for the microphone.
        let input = ["-re", "-f", "lavfi", "-i", "sine"].map(String::from);
        let take = Recorder::start(&input, dir.0.join("take.m4a"), "s1".into()).unwrap();
        std::thread::sleep(Duration::from_millis(700));
        let (slide, media, ms) = take.finish().unwrap();
        assert_eq!(slide, "s1");
        assert!((700..5000).contains(&ms), "{ms}");
        assert!(!media.is_video() && media.bytes.len() > 100);

        // FFmpeg fails here and leaves the old file: it must not become a take.
        let stale = dir.0.join("stale.m4a");
        std::fs::write(&stale, b"half a take").unwrap();
        let input = ["-i", "does-not-exist.wav"].map(String::from);
        assert!(Recorder::start(&input, stale, "s1".into())
            .unwrap()
            .finish()
            .is_err());
    }

    #[test]
    fn a_missing_player_is_reported_and_the_take_keeps_recording() {
        if Command::new(ffmpeg_path())
            .arg("-version")
            .output()
            .is_err()
        {
            eprintln!("skipping: FFmpeg is not installed");
            return;
        }
        let mut session =
            loom_present_core::PresentationSession::new(PresentationDocument::new("d", "D"));
        let mut png = Vec::new();
        image::RgbaImage::new(2, 2)
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let clip = MediaAsset::from_bytes("a.mp3", vec![1, 2, 3]).unwrap();
        let poster = ImageAsset::from_bytes("a.png", png).unwrap();
        session.insert_media(clip, poster).unwrap();
        let mut show = Show {
            dir: TempDir::new("player-test").unwrap(),
            playing: Playing::default(),
            soundtrack: None,
            microphone: Some(
                ["-re", "-f", "lavfi", "-i", "sine"]
                    .map(String::from)
                    .to_vec(),
            ),
            recorder: None,
            takes: 0,
            saved: 0,
            failure: None,
            player: PathBuf::from("no-such-ffplay"),
            decoder: PathBuf::new(),
        };
        let error = start_slide(&mut show, &session.document).unwrap_err();
        assert!(error.contains("ffplay"), "{error}");
        assert!(show.recorder.is_some());
    }

    #[test]
    fn a_picked_file_is_not_added_once_another_slide_is_on_screen() {
        let mut document = PresentationDocument::new("d", "D");
        let target = on_screen(&document);
        document.id = "other".into();
        assert_ne!(on_screen(&document), target);
    }

    #[test]
    fn a_stuck_job_is_stopped() {
        let job = if cfg!(windows) {
            let mut c = command("ping");
            c.args(["-n", "30", "127.0.0.1"]);
            c
        } else {
            let mut c = command("sleep");
            c.arg("30");
            c
        };
        let started = Instant::now();
        assert!(output_within(job, Duration::from_millis(200)).is_err());
        assert!(started.elapsed() < Duration::from_secs(10));
    }
}
