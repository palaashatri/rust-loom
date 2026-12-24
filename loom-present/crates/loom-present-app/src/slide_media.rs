//! Inserting audio and video, and playing them in the slideshow.
//!
//! FFmpeg draws the poster frame and decodes video frames into the slide;
//! `ffplay` (shipped with FFmpeg) plays the sound.

use std::cell::RefCell;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::{Duration, Instant};

use loom_desktop::{FileFilter, OpenFileRequest};
use loom_media_runtime::{MediaCapabilities, PreviewConfiguration, PreviewSession};
use loom_present_core::{ImageAsset, MediaAsset, PresentationDocument};
use slint::{Model, Rgba8Pixel, SharedPixelBuffer, Timer, TimerMode};

use crate::movie_export::{ffmpeg_path, TempDir};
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

impl Sound {
    pub(crate) fn play(file: &Path, forever: bool) -> Result<Self, String> {
        let mut command = Command::new(ffplay_path());
        command.args(["-nodisp", "-vn", "-autoexit", "-loglevel", "quiet"]);
        if forever {
            command.args(["-loop", "0"]);
        }
        command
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
    let run = Command::new(ffmpeg_path())
        .args(["-hide_banner", "-nostdin", "-y", "-loglevel", "error", "-i"])
        .arg(source)
        .args(["-filter_complex", filter, "-frames:v", "1"])
        .arg(&output)
        .stdin(Stdio::null())
        .output()
        .map_err(|_| "FFmpeg was not found. Install it or set LOOM_FFMPEG to its path.")?;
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
pub(crate) fn command(app: &PresentApp, state: &GuiState, kind: &str) {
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
    let inserted = load(&path, video).and_then(|(media, image)| {
        let name = media.name.clone();
        let mut session = state.session.borrow_mut();
        if kind == "soundtrack" {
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
        let run = Command::new(ffmpeg_path())
            .args(["-hide_banner", "-list_devices", "true", "-f", "dshow", "-i"])
            .arg("dummy")
            .stdin(Stdio::null())
            .output()
            .map_err(|_| "FFmpeg was not found. Install it or set LOOM_FFMPEG to its path.")?;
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
}

impl Recorder {
    fn start(input: &[String], file: PathBuf, slide: String) -> Result<Self, String> {
        let child = Command::new(ffmpeg_path())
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
        let waiting = Instant::now();
        while matches!(self.child.try_wait(), Ok(None)) {
            if waiting.elapsed() > Duration::from_secs(5) {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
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
    frames: Receiver<Vec<u8>>,
    size: (u32, u32),
    taken: u64,
}

/// Decodes on its own thread, so a slow source never stalls the show. The
/// thread ends when the receiver is dropped.
fn decode(element: usize, source: PathBuf, size: (u32, u32)) -> Video {
    let (send, frames) = std::sync::mpsc::sync_channel(2);
    std::thread::spawn(move || {
        // Only the program is used to decode; `probe` would also need a full path.
        let capabilities = MediaCapabilities {
            ffmpeg: ffmpeg_path(),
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
        let Ok(mut session) = PreviewSession::start(capabilities, configuration) else {
            return;
        };
        while let Ok(frame) = session.decode_video_frame() {
            if send.send(frame.rgba).is_err() {
                break;
            }
        }
    });
    Video {
        element,
        frames,
        size,
        taken: 0,
    }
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
}

struct Show {
    dir: TempDir,
    playing: Playing,
    soundtrack: Option<Sound>,
    /// Set while recording: the microphone input.
    microphone: Option<Vec<String>>,
    recorder: Option<Recorder>,
    takes: u32,
    failure: Option<String>,
}

thread_local! {
    static SHOW: RefCell<Option<Show>> = const { RefCell::new(None) };
    /// The microphone for the show that is about to start.
    static RECORD_NEXT: RefCell<Option<Vec<String>>> = const { RefCell::new(None) };
    static TIMER: Timer = Timer::default();
}

fn start_slide(show: &mut Show, document: &PresentationDocument) -> Result<(), String> {
    let Some(slide) = document.active_slide() else {
        return Ok(());
    };
    show.playing = Playing {
        slide: slide.id.clone(),
        started: Some(Instant::now()),
        ..Default::default()
    };
    for (index, element) in slide.elements.iter().enumerate() {
        let Some(media) = document.media_for(element) else {
            continue;
        };
        let file = file_in(&show.dir, media)?;
        if media.is_video() {
            let width = (element.width.clamp(64.0, 640.0) as u32) & !1;
            let height = ((width as f32 * element.height / element.width.max(1.0)) as u32)
                .clamp(2, 720)
                & !1;
            show.playing
                .videos
                .push(decode(index, file.clone(), (width, height)));
        }
        show.playing.sounds.push(Sound::play(&file, false)?);
    }
    if let Some(input) = &show.microphone {
        show.takes += 1;
        let file = show.dir.0.join(format!("take-{}.m4a", show.takes));
        show.recorder = Some(Recorder::start(input, file, slide.id.clone())?);
    } else if let Some(narration) = document.narrations.get(&slide.id) {
        if let Some(media) = document.media.get(&narration.media) {
            let file = file_in(&show.dir, media)?;
            show.playing.sounds.push(Sound::play(&file, false)?);
            show.playing.advance_at = Some(Duration::from_millis(u64::from(narration.ms)));
        }
    }
    Ok(())
}

/// Ends the take in progress, if any, and stores it in the deck.
fn save_take(state: &GuiState) {
    let recorder = SHOW.with(|cell| cell.borrow_mut().as_mut()?.recorder.take());
    let Some(recorder) = recorder else {
        return;
    };
    match recorder.finish() {
        Ok((slide, media, ms)) => state
            .session
            .borrow_mut()
            .record_narration(&slide, media, ms),
        Err(error) => SHOW.with(|cell| {
            if let Some(show) = cell.borrow_mut().as_mut() {
                show.failure = Some(error);
            }
        }),
    }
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
        Some((show.takes, show.failure.take()))
    });
    stop();
    match recorded {
        Some((_, Some(error))) => set_failure_status(app, format!("Narration: {error}")),
        Some(_) => {
            refresh(app, state);
            set_status(app, "Recorded the slideshow narration");
        }
        None => {}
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
                return Some(error);
            }
        }
        let elapsed = show.playing.started.map_or(Duration::ZERO, |t| t.elapsed());
        if let Some(at) = show.playing.advance_at.filter(|at| elapsed >= *at) {
            advance = true;
            // A slide with click builds needs one more step per build.
            show.playing.advance_at = Some(at + Duration::from_secs(1));
        }
        let due = (elapsed.as_secs_f64() * f64::from(FPS)) as u64 + 1;
        let images = app.get_element_images();
        for video in &mut show.playing.videos {
            let mut latest = None;
            while video.taken < due {
                match video.frames.try_recv() {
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
    let started = TempDir::new("show").and_then(|dir| {
        let soundtrack = soundtrack
            .map(|media| Sound::play(&file_in(&dir, media)?, true))
            .transpose()?;
        Ok(Show {
            dir,
            playing: Playing::default(),
            soundtrack,
            microphone,
            recorder: None,
            takes: 0,
            failure: None,
        })
    });
    match started {
        Ok(show) => SHOW.with(|cell| *cell.borrow_mut() = Some(show)),
        Err(error) => return set_failure_status(app, error),
    }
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
        drop(dir);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let video = decode(0, file, (32, 24));
        let frame = video
            .frames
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
    }
}
