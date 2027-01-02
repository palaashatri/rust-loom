//! Export the slideshow as an MP4 movie or an animated GIF.
//!
//! Slides are drawn by the same canvas the thumbnails use, on the headless
//! software renderer, with each build's offsets applied. The GUI runs this in a
//! child process (`--export-movie`): the headless renderer is a Slint platform
//! of its own, and the editor stays responsive. FFmpeg does the encoding.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStderr, Command, Stdio};
use std::sync::{Mutex, MutexGuard, PoisonError};

use image::RgbaImage;
use loom_desktop::{FileFilter, SaveFileRequest};
use loom_media_runtime::{command, CompiledRender, GpuBackend};
use loom_present_core::{PresentationDocument, PresentationSession, TransitionKind};
use loom_test_support::capture::{set_platform, snapshot_component};
use slint::{ComponentHandle, Model, ModelRc, VecModel};

use crate::{set_failure_status, set_status, ElementInk, ExportStage, GuiState, PresentApp};

const FPS: u32 = 30;
/// Time a finished slide stays up.
// shortcut: one hold for every slide, until slides carry their own timing.
const HOLD_SECS: f64 = 3.0;
/// Time between a build finishing and the next click.
const CLICK_SECS: f64 = 1.0;
/// The show's own transition length (28 ticks of 16 ms).
const TRANSITION_FRAMES: u32 = 14;
/// Longest click stage rendered.
const MAX_STAGE_MS: u32 = 10 * 60 * 1000;
/// How often an animated background is sampled while a slide holds still.
const BACKGROUND_SAMPLE_SECS: f64 = 0.1;

/// The only protocols FFmpeg and ffplay may open for staged media. This narrows
/// what a decoder can be pointed at; it does not sandbox the decoder itself.
pub(crate) const PROTOCOL_WHITELIST: &str = "file,pipe";

/// `LOOM_FFMPEG` when set, else `ffmpeg` from PATH.
pub(crate) fn ffmpeg_path() -> PathBuf {
    std::env::var_os("LOOM_FFMPEG")
        .filter(|value| !value.is_empty())
        .map_or_else(|| PathBuf::from("ffmpeg"), PathBuf::from)
}

/// Removed, with everything in it, when dropped.
pub(crate) struct TempDir(pub(crate) PathBuf);

impl TempDir {
    /// A new folder in the system temporary root. Only the owner can enter it:
    /// it holds the deck copy and every frame, and the root itself is shared.
    pub(crate) fn new(tag: &str) -> Result<Self, String> {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let path =
            std::env::temp_dir().join(format!("loom-present-{tag}-{}-{stamp}", std::process::id()));
        // `create`, never reuse: stale frames must not be encoded.
        #[cfg_attr(not(unix), allow(unused_mut))]
        let mut builder = std::fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        builder
            .create(&path)
            .map_err(|e| format!("temporary folder: {e}"))?;
        Ok(Self(path))
    }
}

/// Writes `bytes` to a new file that only the owner can read, for a copy of the
/// deck that exists only while an export runs.
pub(crate) fn write_private(path: &Path, bytes: &[u8]) -> Result<(), String> {
    use std::io::Write;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options
        .open(path)
        .map_err(|e| format!("temporary file: {e}"))?;
    file.write_all(bytes).map_err(|e| e.to_string())
}

impl Drop for TempDir {
    fn drop(&mut self) {
        // A just-killed process can hold a file open for a moment.
        for _ in 0..20 {
            match std::fs::remove_dir_all(&self.0) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
                _ => break,
            }
        }
    }
}

/// The export in progress and the folder with its copy of the deck.
static EXPORT: Mutex<Option<(Child, TempDir)>> = Mutex::new(None);

fn running() -> MutexGuard<'static, Option<(Child, TempDir)>> {
    EXPORT.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Starts the export process with `dir` as its temporary folder, so everything
/// it writes goes away with `dir`. Returns its error stream.
fn track(mut child: Command, dir: TempDir) -> Result<ChildStderr, String> {
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut child, 0);
    let mut child = child
        .env("TMP", &dir.0)
        .env("TEMP", &dir.0)
        .env("TMPDIR", &dir.0)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    let stderr = child.stderr.take().ok_or("no error stream")?;
    *running() = Some((child, dir));
    Ok(stderr)
}

/// Quitting mid-export: ends the export and its FFmpeg, and removes its files.
pub(crate) fn cancel() {
    let Some((mut child, dir)) = running().take() else {
        return;
    };
    let id = child.id().to_string();
    let tree = if cfg!(windows) {
        command("taskkill").args(["/T", "/F", "/PID", &id]).output()
    } else {
        command("kill")
            .args(["-KILL", "--", &format!("-{id}")])
            .output()
    };
    if let Err(error) = tree {
        eprintln!("Present could not stop the export's processes: {error}");
    }
    let _ = child.kill();
    let _ = child.wait();
    drop(dir);
}

/// What a movie or GIF leaves out of this deck, for the status line.
fn movie_omissions(document: &PresentationDocument, gif: bool) -> String {
    let clips = document
        .slides
        .iter()
        .flat_map(|s| &s.elements)
        .any(|e| document.media_for(e).is_some());
    let sound = document.soundtrack.is_some() || !document.narrations.is_empty();
    let mut omitted = String::from(match (gif, clips, sound) {
        (false, true, _) => "; slide clips are still pictures, without their sound or video",
        (true, true, _) => "; a GIF has no sound, and slide clips are still pictures",
        (true, false, true) => "; a GIF has no sound, so narration and soundtrack are left out",
        _ => "",
    });
    // The export draws with the software renderer, which cannot turn content.
    let turned = document
        .slides
        .iter()
        .filter(|slide| !slide.hidden)
        .flat_map(|slide| &slide.elements)
        .any(|e| loom_present_core::normalize_angle_degrees(e.rotation_deg) != 0.0);
    if turned {
        omitted += "; text and pictures on rotated objects are drawn upright";
    }
    omitted
}

/// What a PowerPoint export leaves out of this deck, for the status line.
pub(crate) fn pptx_omissions(document: &PresentationDocument) -> &'static str {
    if document.soundtrack.is_some() || !document.narrations.is_empty() {
        "; narration and soundtrack are not exported to PowerPoint"
    } else {
        ""
    }
}

/// The distinct pictures of the movie and how long each one stays.
struct Reel {
    dir: TempDir,
    frames: Vec<f64>,
    last: Option<RgbaImage>,
}

impl Reel {
    fn push(&mut self, image: RgbaImage, seconds: f64) -> Result<(), String> {
        if self.last.as_ref() == Some(&image) {
            if let Some(last) = self.frames.last_mut() {
                *last += seconds;
            }
            return Ok(());
        }
        image
            .save(self.dir.0.join(format!("{}.png", self.frames.len())))
            .map_err(|e| format!("could not write a frame: {e}"))?;
        self.frames.push(seconds);
        self.last = Some(image);
        Ok(())
    }

    fn seconds(&self) -> f64 {
        self.frames.iter().sum()
    }

    /// FFmpeg's concat list. The last file is repeated because the demuxer
    /// ignores the final duration otherwise.
    fn list(&self) -> String {
        let mut list = String::from("ffconcat version 1.0\n");
        for (index, seconds) in self.frames.iter().enumerate() {
            list += &format!("file {index}.png\nduration {seconds:.6}\n");
        }
        if let Some(last) = self.frames.len().checked_sub(1) {
            list += &format!("file {last}.png\n");
        }
        list
    }
}

fn transition_frame(kind: &TransitionKind, from: &RgbaImage, to: &RgbaImage, p: f32) -> RgbaImage {
    let width = to.width();
    let eased = 1.0 - (1.0 - p) * (1.0 - p);
    RgbaImage::from_fn(width, to.height(), |x, y| {
        if *kind == TransitionKind::Push {
            let shift = (eased * width as f32) as u32;
            return if x + shift < width {
                *from.get_pixel(x + shift, y)
            } else {
                *to.get_pixel(x + shift - width, y)
            };
        }
        // Dissolve, and Morph, which the movie shows as a fade.
        let (a, b) = (from.get_pixel(x, y).0, to.get_pixel(x, y).0);
        image::Rgba(std::array::from_fn(|c| {
            (f32::from(a[c]) + (f32::from(b[c]) - f32::from(a[c])) * eased).round() as u8
        }))
    })
}

struct Stage<'a> {
    window: ExportStage,
    session: &'a PresentationSession,
    size: (u32, u32),
}

impl Stage<'_> {
    /// The slide at its offsets. `phase` is the animated background's time on the
    /// slide; a static background ignores it.
    fn render(
        &self,
        index: usize,
        offsets: &[(f32, f32, f32)],
        phase: f64,
    ) -> Result<RgbaImage, String> {
        let document = &self.session.document;
        let slide = &document.slides[index];
        let mut rows = crate::picture_view::rows_for_index(document, Some(slide), Some(index));
        rows.hidden = false;
        rows.meta = ModelRc::new(VecModel::from(
            rows.meta
                .iter()
                .enumerate()
                .map(|(element, mut meta)| {
                    if let Some(&(opacity, dx, dy)) = offsets.get(element) {
                        (meta.anim_opacity, meta.anim_dx, meta.anim_dy) = (opacity, dx, dy);
                    }
                    meta
                })
                .collect::<Vec<_>>(),
        ));
        if let Some(background) = &slide.dynamic_bg {
            // A still of the animated background, at the movie's resolution.
            let phase = if background.animate {
                phase as f32
            } else {
                0.0
            };
            rows.dynamic_bg_image =
                crate::dynamic_bg_view::still(background, self.size.0, self.size.1, phase);
        }
        self.window.set_rows(rows);
        self.window.set_slide_number(index as i32 + 1);
        snapshot_component(&self.window, self.size.0 as f32, self.size.1 as f32, 1.0)
            .map_err(|e| format!("could not draw slide {}: {e}", index + 1))
    }
}

/// Holds a slide at `offsets` for `seconds`. `shown_at` is when the slide appeared
/// in the movie. An animated background moves through the hold, so it is sampled
/// across it; a static background is one still.
fn hold_slide(
    reel: &mut Reel,
    stage: &Stage,
    index: usize,
    offsets: &[(f32, f32, f32)],
    (shown_at, animated): (f64, bool),
    seconds: f64,
) -> Result<(), String> {
    if !animated {
        return reel.push(stage.render(index, offsets, 0.0)?, seconds);
    }
    let samples = (seconds / BACKGROUND_SAMPLE_SECS).ceil().max(1.0) as u32;
    for _ in 0..samples {
        let frame = stage.render(index, offsets, reel.seconds() - shown_at)?;
        reel.push(frame, seconds / f64::from(samples))?;
    }
    Ok(())
}

/// The frame size and each voice-over with the second it starts at.
type Recorded = ((u32, u32), Vec<(f64, String)>);

fn record(session: &PresentationSession, reel: &mut Reel) -> Result<Recorded, String> {
    set_platform();
    let wide = session.document.aspect_ratio_wide;
    let size = (if wide { 1280 } else { 960 }, 720);
    let window = ExportStage::new().map_err(|e| e.to_string())?;
    window.set_wide(wide);
    let ink = window.global::<ElementInk>();
    ink.set_slide_footer_text(session.document.footer_text.as_str().into());
    ink.set_show_slide_number(session.document.show_slide_number);
    let stage = Stage {
        window,
        session,
        size,
    };
    let tick = 1.0 / f64::from(FPS);
    let mut voices = Vec::new();
    for (index, slide) in session.document.slides.iter().enumerate() {
        if slide.hidden {
            continue;
        }
        let stages = crate::animation_playback::stage_lengths_ms(slide);
        let offsets = |s, ms| crate::animation_playback::offsets_at(slide, s, ms);
        let first = stage.render(index, &offsets(0, 0), 0.0)?;
        let transition = session.transition_for(&slide.id);
        if transition != TransitionKind::None {
            if let Some(previous) = reel.last.clone() {
                for step in 1..TRANSITION_FRAMES {
                    let p = step as f32 / TRANSITION_FRAMES as f32;
                    reel.push(transition_frame(&transition, &previous, &first, p), tick)?;
                }
            }
        }
        let shown_at = reel.seconds();
        let narration = session.document.narrations.get(&slide.id);
        if let Some(narration) = narration {
            voices.push((shown_at, narration.media.clone()));
        }
        let animated = slide.dynamic_bg.as_ref().is_some_and(|bg| bg.animate);
        // The background's time on this slide, as the preview counts it.
        let phase = |reel: &Reel| reel.seconds() - shown_at;
        // A narrated slide keeps the length it had while recording: a build that
        // would run past it is cut short and the final state holds instead.
        let budget = narration.map(|n| f64::from(n.ms) / 1000.0);
        let fits = |reel: &Reel, secs: f64| budget.is_none_or(|b| phase(reel) + secs <= b);
        reel.push(first, tick)?;
        for (number, &length) in stages.iter().enumerate() {
            if number > 0 {
                if !fits(reel, CLICK_SECS) {
                    break;
                }
                hold_slide(
                    reel,
                    &stage,
                    index,
                    &offsets(number, 0),
                    (shown_at, animated),
                    CLICK_SECS,
                )?;
            }
            // Bounded and in u64: a chain of builds from a file can be huge.
            let length = u64::from(length.min(MAX_STAGE_MS));
            let steps = (length * u64::from(FPS)).div_ceil(1000);
            for step in 1..=steps {
                if !fits(reel, tick) {
                    break;
                }
                let ms = (step * 1000).div_ceil(u64::from(FPS)).min(length) as u32;
                reel.push(
                    stage.render(index, &offsets(number, ms), phase(reel))?,
                    tick,
                )?;
            }
        }
        let end = stages.len().saturating_sub(1);
        let last_ms = stages.last().copied().unwrap_or(0);
        // A narrated slide stays as long as it did while recording.
        let hold = budget.map_or(HOLD_SECS, |b| (b - phase(reel)).max(tick));
        let final_state = offsets(end, last_ms);
        hold_slide(
            reel,
            &stage,
            index,
            &final_state,
            (shown_at, animated),
            hold,
        )?;
    }
    if reel.frames.is_empty() {
        return Err("every slide is skipped, so there is nothing to export".into());
    }
    Ok((size, voices))
}

/// Audio under the movie: each voice-over at its slide, over the soundtrack.
#[derive(Default)]
struct Audio {
    voices: Vec<(f64, PathBuf)>,
    soundtrack: Option<PathBuf>,
}

fn encode_args(list: &Path, audio: &Audio, seconds: f64, output: &Path) -> Vec<String> {
    let gif = output.extension().is_some_and(|e| e == "gif");
    // Staged clips and frames are files; the concat list may not name anything else.
    let mut args: Vec<String> = [
        "-hide_banner",
        "-nostdin",
        "-y",
        "-protocol_whitelist",
        PROTOCOL_WHITELIST,
        "-f",
        "concat",
        "-i",
    ]
    .map(String::from)
    .to_vec();
    args.push(list.to_string_lossy().into_owned());
    let mut filters = Vec::new();
    let mut mix = String::new();
    for (input, (start, file)) in audio.voices.iter().enumerate() {
        args.push("-i".into());
        args.push(file.to_string_lossy().into_owned());
        let delay = (start * 1000.0).round() as u64;
        filters.push(format!("[{}:a]adelay={delay}:all=1[v{input}]", input + 1));
        mix.push_str(&format!("[v{input}]"));
    }
    if let Some(soundtrack) = &audio.soundtrack {
        // Repeated under the whole movie; `-t` ends it.
        args.extend(["-stream_loop", "-1", "-i"].map(String::from));
        args.push(soundtrack.to_string_lossy().into_owned());
        mix.push_str(&format!("[{}:a]", audio.voices.len() + 1));
    }
    let inputs = audio.voices.len() + usize::from(audio.soundtrack.is_some());
    if inputs > 0 {
        filters.push(format!(
            "{mix}amix=inputs={inputs}:duration=longest:normalize=0,apad[a]"
        ));
        args.extend(["-filter_complex".into(), filters.join(";")]);
        args.extend(["-map", "0:v", "-map", "[a]", "-c:a", "aac"].map(String::from));
    }
    let codec: &[&str] = if gif {
        &[
            "-vf",
            "fps=10,scale=640:-2:flags=lanczos,split[a][b];[a]palettegen[p];[b][p]paletteuse",
            "-loop",
            "0",
        ]
    } else {
        &[
            "-vf",
            "fps=30,format=yuv420p",
            "-c:v",
            "libx264",
            "-crf",
            "18",
            "-movflags",
            "+faststart",
        ]
    };
    args.extend(codec.iter().map(|a| a.to_string()));
    args.extend(["-t".into(), format!("{seconds:.3}")]);
    args.push(output.to_string_lossy().into_owned());
    args
}

/// Writes `output` (`.gif`, otherwise H.264 MP4). Nothing is left at `output`
/// unless the whole export succeeds.
pub(crate) fn export(
    session: &PresentationSession,
    output: &Path,
    ffmpeg: &Path,
) -> Result<(), String> {
    command(ffmpeg)
        .arg("-version")
        .stdin(Stdio::null())
        .output()
        .ok()
        .filter(|run| run.status.success())
        .ok_or("FFmpeg was not found. Install it or set LOOM_FFMPEG to its path.")?;
    let gif = output
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("gif"));
    let mut reel = Reel {
        dir: TempDir::new("movie")?,
        frames: Vec::new(),
        last: None,
    };
    let (_, voices) = record(session, &mut reel)?;
    let list = reel.dir.0.join("list.txt");
    std::fs::write(&list, reel.list()).map_err(|e| e.to_string())?;
    let mut audio = Audio::default();
    // A GIF has no sound.
    if !gif {
        let file = |id: &String| {
            session
                .document
                .media
                .get(id)
                .map(|media| crate::slide_media::file_in(&reel.dir, media))
                .transpose()
        };
        for (start, id) in &voices {
            audio.voices.extend(file(id)?.map(|path| (*start, path)));
        }
        audio.soundtrack = session
            .document
            .soundtrack
            .as_ref()
            .map(file)
            .transpose()?
            .flatten();
    }
    let encoded = reel.dir.0.join(if gif { "out.gif" } else { "out.mp4" });
    CompiledRender {
        program: ffmpeg.to_path_buf(),
        arguments: encode_args(&list, &audio, reel.seconds(), &encoded),
        output: encoded.clone(),
        backend: GpuBackend::Cpu,
        gpu_stages: Vec::new(),
        cpu_stages: Vec::new(),
    }
    .execute(|_| {})
    .map_err(|e| e.to_string())?;
    let bytes = std::fs::read(&encoded).map_err(|e| e.to_string())?;
    loom_storage::atomic_write(output, &bytes).map_err(|e| e.to_string())
}

/// `--export-movie`: export the deck at `--open` and exit.
pub(crate) fn run_cli(deck: Option<&str>, output: &str) -> Result<(), String> {
    let deck = deck.ok_or("--export-movie needs a .loomdeck to --open")?;
    let bytes = std::fs::read(deck).map_err(|e| format!("could not read {deck}: {e}"))?;
    let session = loom_present_core::load_presentation_session(&bytes)?;
    export(&session, Path::new(output), &ffmpeg_path())
}

fn request(state: &GuiState, gif: bool) -> Result<SaveFileRequest, String> {
    let (title, kind, extension) = if gif {
        ("Export Animated GIF", "Animated GIF", "gif")
    } else {
        ("Export Movie", "MP4 movie", "mp4")
    };
    let path = state.save_path.borrow();
    Ok(SaveFileRequest {
        title: title.into(),
        initial_directory: path
            .as_deref()
            .and_then(Path::parent)
            .map(Path::to_path_buf),
        suggested_name: Some(format!("presentation.{extension}")),
        filters: vec![FileFilter::new(kind, [extension]).map_err(|e| e.to_string())?],
    })
}

/// File menu: ask where, then export in a child process.
pub(crate) fn run_dialog(app: &PresentApp, state: &GuiState, gif: bool) {
    if running().is_some() {
        return set_status(app, "An export is already running");
    }
    let chosen = request(state, gif)
        .and_then(|request| state.dialogs.save_file(&request).map_err(|e| e.to_string()));
    let output = match chosen {
        Ok(Some(path)) => path,
        Ok(None) => return set_status(app, "Export cancelled"),
        Err(error) => return set_failure_status(app, format!("Export dialog failed: {error}")),
    };
    let deck =
        loom_present_core::save_presentation_session(&state.session.borrow()).and_then(|bytes| {
            let dir = TempDir::new("deck")?;
            write_private(&dir.0.join("export.loomdeck"), &bytes)?;
            Ok(dir)
        });
    let deck = match deck {
        Ok(deck) => deck,
        Err(error) => return set_failure_status(app, format!("Export failed: {error}")),
    };
    let omitted = movie_omissions(&state.session.borrow().document, gif);
    let started = std::env::current_exe()
        .map_err(|e| e.to_string())
        .and_then(|exe| {
            let mut child = command(exe);
            child
                .arg("--export-movie")
                .arg(&output)
                .arg("--open")
                .arg(deck.0.join("export.loomdeck"));
            track(child, deck)
        });
    let mut errors = match started {
        Ok(errors) => errors,
        Err(error) => return set_failure_status(app, format!("Export failed: {error}")),
    };
    set_status(app, format!("Exporting movie in the background{omitted}"));
    let weak = app.as_weak();
    std::thread::spawn(move || {
        let mut message = String::new();
        let _ = errors.read_to_string(&mut message);
        // Taken by `cancel` when the app is quitting.
        let Some((mut child, deck)) = running().take() else {
            return;
        };
        let result = match child.wait() {
            Ok(status) if status.success() => Ok(()),
            Ok(_) => Err(message.trim().to_string()),
            Err(error) => Err(error.to_string()),
        };
        drop(deck);
        let _ = weak.upgrade_in_event_loop(move |app| match result {
            Ok(()) => set_status(
                &app,
                format!("Exported {}{omitted}", crate::display_file_name(&output)),
            ),
            Err(error) => set_failure_status(&app, format!("Export failed: {error}")),
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use loom_present_core::animations::add_animation;
    use loom_present_core::{AnimationEffect, AnimationPhase, BuildTrigger};

    #[test]
    fn the_encoder_may_open_only_files_before_it_reads_the_list() {
        let args = encode_args(
            Path::new("list.txt"),
            &Audio::default(),
            1.0,
            Path::new("out.mp4"),
        );
        let whitelist = args
            .iter()
            .position(|a| a == "-protocol_whitelist")
            .unwrap();
        assert_eq!(args[whitelist + 1], PROTOCOL_WHITELIST);
        let concat = args.iter().position(|a| a == "concat").unwrap();
        assert!(whitelist < concat);
    }

    #[cfg(unix)]
    #[test]
    fn an_export_copy_is_private_to_its_owner() {
        use std::os::unix::fs::PermissionsExt;
        let dir = TempDir::new("private-test").unwrap();
        let mode = std::fs::metadata(&dir.0).unwrap().permissions().mode() & 0o777;
        assert_eq!(
            mode, 0o700,
            "the export folder must not be readable by others"
        );
        let file = dir.0.join("export.loomdeck");
        write_private(&file, b"deck").unwrap();
        let mode = std::fs::metadata(&file).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        assert!(
            write_private(&file, b"again").is_err(),
            "an existing copy is never reused"
        );
    }

    #[test]
    fn quitting_mid_export_kills_the_process_tree_and_removes_its_copy() {
        // A shell with a grandchild that holds the error stream open.
        let child = if cfg!(windows) {
            let mut c = command("cmd");
            c.args(["/C", "ping -n 30 127.0.0.1 >NUL"]);
            c
        } else {
            let mut c = command("sh");
            c.args(["-c", "sleep 30; true"]);
            c
        };
        let dir = TempDir::new("cancel-test").unwrap();
        let path = dir.0.clone();
        let mut errors = track(child, dir).unwrap();
        let started = std::time::Instant::now();
        std::thread::sleep(std::time::Duration::from_millis(500));
        cancel();
        errors.read_to_string(&mut String::new()).unwrap();
        assert!(started.elapsed().as_secs() < 20);
        assert!(!path.exists());
    }

    #[test]
    fn exports_say_what_they_leave_out() {
        let mut session = PresentationSession::new(PresentationDocument::new("d", "D"));
        assert_eq!(pptx_omissions(&session.document), "");
        assert_eq!(movie_omissions(&session.document, false), "");
        let tune = loom_present_core::MediaAsset::from_bytes("t.mp3", vec![1]).unwrap();
        session.set_soundtrack(Some(tune));
        assert!(pptx_omissions(&session.document).contains("soundtrack"));
        assert!(movie_omissions(&session.document, true).contains("GIF"));
        assert_eq!(movie_omissions(&session.document, false), "");
        session.document.slides[0].elements[0].rotation_deg = 30.0;
        assert!(movie_omissions(&session.document, false).contains("upright"));
    }

    #[test]
    fn a_build_longer_than_the_narration_does_not_run_past_it() {
        let mut session = PresentationSession::new(loom_present_core::PresentationDocument::new(
            "movie", "Movie",
        ));
        let element = session.document.slides[0].elements[0].id.clone();
        add_animation(
            &mut session.document.slides[0],
            element,
            AnimationEffect::FadeIn,
            AnimationPhase::BuildIn,
            BuildTrigger::OnClick,
            3000,
        );
        let slide = session.document.slides[0].id.clone();
        let voice =
            loom_present_core::MediaAsset::from_bytes("voice.wav", vec![1, 2, 3, 4]).unwrap();
        session.record_narration(&slide, voice, 1000);
        let mut reel = Reel {
            dir: TempDir::new("movie-budget").unwrap(),
            frames: Vec::new(),
            last: None,
        };
        record(&session, &mut reel).unwrap();
        // The narration is one second; the build is cut at it, with one frame of slack.
        assert!(
            reel.seconds() <= 1.0 + 2.0 / f64::from(FPS),
            "{}",
            reel.seconds()
        );
    }

    #[test]
    fn an_animated_background_moves_through_a_hold() {
        let mut session = PresentationSession::new(loom_present_core::PresentationDocument::new(
            "movie", "Movie",
        ));
        session.document.slides[0].dynamic_bg = Some(loom_present_core::DynamicBackground::new(
            loom_present_core::DynamicBgPreset::AuroraVeil,
        ));
        let mut reel = Reel {
            dir: TempDir::new("movie-animated").unwrap(),
            frames: Vec::new(),
            last: None,
        };
        record(&session, &mut reel).unwrap();
        // A 3 s hold sampled through, not one still for the whole hold.
        assert!(reel.frames.len() > 10, "{} frames", reel.frames.len());
        assert!((2.9..3.2).contains(&reel.seconds()), "{}", reel.seconds());
    }

    /// A slide with two click builds: the hold after each click is the case under test.
    fn two_click_slide(animated: bool) -> PresentationSession {
        let mut session = PresentationSession::new(loom_present_core::PresentationDocument::new(
            "movie", "Movie",
        ));
        if animated {
            session.document.slides[0].dynamic_bg =
                Some(loom_present_core::DynamicBackground::new(
                    loom_present_core::DynamicBgPreset::AuroraVeil,
                ));
        }
        let element = session.document.slides[0].elements[0].id.clone();
        for _ in 0..2 {
            add_animation(
                &mut session.document.slides[0],
                element.clone(),
                AnimationEffect::FadeIn,
                AnimationPhase::BuildIn,
                BuildTrigger::OnClick,
                200,
            );
        }
        session
    }

    fn record_reel(session: &PresentationSession) -> Vec<f64> {
        let mut reel = Reel {
            dir: TempDir::new("movie-click").unwrap(),
            frames: Vec::new(),
            last: None,
        };
        record(session, &mut reel).unwrap();
        reel.frames
    }

    #[test]
    fn an_animated_background_is_sampled_through_click_holds_too() {
        let frames = record_reel(&two_click_slide(true));
        // Each click hold is sampled like the final hold: no frame lasts past one sample.
        let longest = frames.iter().copied().fold(0.0_f64, f64::max);
        assert!(
            longest <= BACKGROUND_SAMPLE_SECS + 1e-9,
            "a frame lasts {longest} s, so a click hold froze the background"
        );
    }

    #[test]
    fn a_static_background_keeps_one_frame_for_a_click_hold() {
        let frames = record_reel(&two_click_slide(false));
        assert!(
            frames.iter().any(|s| (s - CLICK_SECS).abs() < 1e-9),
            "{frames:?}"
        );
    }

    #[test]
    fn a_build_and_a_dissolve_are_in_the_movie_and_it_encodes() {
        let mut session = PresentationSession::new(loom_present_core::PresentationDocument::new(
            "movie", "Movie",
        ));
        session.document.add_slide("Second", "content");
        let id = session.document.slides[1].id.clone();
        session.set_transition(&id, TransitionKind::Dissolve);
        let shape = session.document.slides[0].elements[0].clone();
        let element = shape.id.clone();
        session.document.slides[1].elements.push(shape);
        add_animation(
            &mut session.document.slides[1],
            element,
            AnimationEffect::FadeIn,
            AnimationPhase::BuildIn,
            BuildTrigger::OnClick,
            200,
        );
        if Command::new(ffmpeg_path())
            .arg("-version")
            .output()
            .is_err()
        {
            eprintln!("skipping: FFmpeg is not installed");
            return;
        }
        let dir = TempDir::new("movie-test").unwrap();
        for name in ["show.mp4", "show.gif"] {
            let output = dir.0.join(name);
            export(&session, &output, &ffmpeg_path()).expect(name);
            let bytes = std::fs::read(&output).unwrap();
            let magic: &[u8] = if name.ends_with("gif") {
                b"GIF8"
            } else {
                b"ftyp"
            };
            assert!(bytes[..12].windows(4).any(|w| w == magic), "{name}");
        }
        let mut reel = Reel {
            dir: TempDir::new("movie-test-reel").unwrap(),
            frames: Vec::new(),
            last: None,
        };
        record(&session, &mut reel).unwrap();
        // Two holds, a 0.2 s build and a dissolve.
        assert!((6.4..7.2).contains(&reel.seconds()), "{}", reel.seconds());
        assert!(
            reel.frames.len() > 10,
            "{} distinct frames",
            reel.frames.len()
        );

        // A recorded voice-over sets its slide's time and is mixed in.
        let voice = dir.0.join("voice.m4a");
        let made = Command::new(ffmpeg_path())
            .args(["-loglevel", "error", "-f", "lavfi", "-i", "sine=duration=1"])
            .arg(&voice)
            .status()
            .unwrap();
        assert!(made.success());
        let voice = std::fs::read(voice).unwrap();
        let voice = loom_present_core::MediaAsset::from_bytes("v.m4a", voice).unwrap();
        let first = session.document.slides[0].id.clone();
        session.record_narration(&first, voice, 6000);
        let unnarrated = reel.seconds();
        let mut reel = Reel {
            dir: TempDir::new("movie-test-voice").unwrap(),
            frames: Vec::new(),
            last: None,
        };
        let (_, voices) = record(&session, &mut reel).unwrap();
        assert_eq!(voices.len(), 1);
        assert!((reel.seconds() - unnarrated - 3.0).abs() < 0.2);
        export(&session, &dir.0.join("voiced.mp4"), &ffmpeg_path()).expect("voiced");
    }
}
