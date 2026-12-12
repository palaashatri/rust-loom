//! MP4 video export: PNG sequence frames encoded with FFmpeg.
//!
//! Frames are rendered by the same PNG-sequence pipeline used for image
//! export (`sequence_export::write_png_sequence`), so the video cannot drift
//! from the PNG sequence or the stage preview. FFmpeg discovery mirrors the
//! established loom-encode pattern: resolve an executable, probe it with
//! `-version` before doing any rendering work, run it without a shell, and
//! surface its exit status/stderr instead of claiming success. The encoder
//! writes to a temporary sibling file that is only renamed onto the user's
//! chosen path after a successful, non-empty encode; temporary frames are
//! removed on both success and failure.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

use loom_desktop::SaveFileRequest;
use loom_motion_core::CompositionDocument;
use slint::ComponentHandle;

use crate::{initial_directory, set_status, GuiState, MotionApp};

/// Environment variable that overrides the FFmpeg executable used for video
/// export. Empty values are ignored and the PATH lookup applies.
pub const FFMPEG_ENV_VAR: &str = "LOOM_FFMPEG";

const VIDEO_FILENAME: &str = "composition.mp4";

static NEXT_EXPORT_ID: AtomicU64 = AtomicU64::new(0);

/// Outcome of a completed MP4 video export.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VideoExportReport {
    pub output: PathBuf,
    pub frames_written: usize,
    pub total_frames: usize,
}

/// Resolves the FFmpeg executable: the `LOOM_FFMPEG` override when set and
/// non-empty, otherwise `ffmpeg` (`ffmpeg.exe` on Windows) found via PATH.
pub fn ffmpeg_path() -> PathBuf {
    ffmpeg_path_from(std::env::var_os(FFMPEG_ENV_VAR))
}

fn ffmpeg_path_from(override_value: Option<OsString>) -> PathBuf {
    match override_value {
        Some(value) if !value.is_empty() => PathBuf::from(value),
        _ if cfg!(windows) => PathBuf::from("ffmpeg.exe"),
        _ => PathBuf::from("ffmpeg"),
    }
}

/// Probes an FFmpeg executable with `-version`, returning its first output
/// line. A missing or unrunnable executable is a clean error naming ffmpeg,
/// mirroring loom-encode's `discover_ffmpeg` readiness check.
pub fn probe_ffmpeg(executable: &Path) -> Result<String, String> {
    let output = Command::new(executable)
        .arg("-version")
        .stdin(Stdio::null())
        .output()
        .map_err(|error| {
            format!(
                "ffmpeg is not available at '{}' (install ffmpeg or set {FFMPEG_ENV_VAR} to its path): {error}",
                executable.display()
            )
        })?;
    if !output.status.success() {
        return Err(format!(
            "ffmpeg at '{}' failed its -version check (exit {:?}): {}",
            executable.display(),
            output.status.code(),
            stderr_tail(&String::from_utf8_lossy(&output.stderr), 300)
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout)
        .lines()
        .next()
        .unwrap_or("ffmpeg")
        .trim()
        .to_string())
}

fn format_frame_rate(frame_rate: f32) -> Result<String, String> {
    if !frame_rate.is_finite() || frame_rate <= 0.0 {
        return Err(format!(
            "composition frame rate must be finite and positive to export video (got {frame_rate})"
        ));
    }
    if (frame_rate - frame_rate.round()).abs() < 0.0005 {
        return Ok(format!("{}", frame_rate.round() as u64));
    }
    let fixed = format!("{frame_rate:.3}");
    Ok(fixed
        .trim_end_matches('0')
        .trim_end_matches('.')
        .to_string())
}

/// Builds the deterministic FFmpeg argument vector (excluding the executable)
/// that encodes `frame_%04d.png` frames in `frames_dir` at `frame_rate` into
/// `output` as H.264 MP4. Paths are single arguments, so spaces in directory
/// or file names need no quoting. Odd dimensions get a scale filter because
/// libx264 with yuv420p requires even width and height.
pub fn ffmpeg_encode_args(
    frames_dir: &Path,
    frame_rate: f32,
    width: u32,
    height: u32,
    frame_count: usize,
    output: &Path,
) -> Result<Vec<String>, String> {
    if frame_count == 0 {
        return Err("cannot encode a video with zero frames".to_string());
    }
    let fps = format_frame_rate(frame_rate)?;
    let pattern = frames_dir.join("frame_%04d.png");
    let mut arguments = vec![
        "-hide_banner".to_string(),
        "-nostdin".to_string(),
        "-y".to_string(),
        "-framerate".to_string(),
        fps,
        "-i".to_string(),
        pattern.to_string_lossy().into_owned(),
        "-c:v".to_string(),
        "libx264".to_string(),
        "-pix_fmt".to_string(),
        "yuv420p".to_string(),
        "-crf".to_string(),
        "18".to_string(),
        // Bound encoding to this export's frame count so the image2
        // demuxer can never read past `frame_NNNNNN.png` into stale files.
        "-frames:v".to_string(),
        frame_count.to_string(),
    ];
    if width % 2 == 1 || height % 2 == 1 {
        arguments.push("-vf".to_string());
        arguments.push("scale=trunc(iw/2)*2:trunc(ih/2)*2".to_string());
    }
    arguments.extend([
        "-movflags".to_string(),
        "+faststart".to_string(),
        output.to_string_lossy().into_owned(),
    ]);
    Ok(arguments)
}

/// Temporary PNG frames directory, removed on drop (success or failure).
struct TemporaryFramesDir {
    path: PathBuf,
}

impl TemporaryFramesDir {
    /// Creates a fresh directory atomically (`create_dir`, never
    /// `create_dir_all`): a same-PID leftover from a killed process must
    /// never be reused, or its stale `frame_*.png` files would be encoded
    /// as extra frames. Name collisions retry with the next nonce.
    fn new() -> Result<Self, String> {
        for _ in 0..100 {
            let nonce = NEXT_EXPORT_ID.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir()
                .join(format!("loom-motion-video-{}-{nonce}", std::process::id()));
            match std::fs::create_dir(&path) {
                Ok(()) => return Ok(Self { path }),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => {
                    return Err(format!(
                        "could not create temporary frames directory '{}': {error}",
                        path.display()
                    ));
                }
            }
        }
        Err("could not create a unique temporary frames directory after 100 attempts".to_string())
    }
}

impl Drop for TemporaryFramesDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

fn temporary_output_path(output: &Path) -> PathBuf {
    let parent = output
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let stem = output
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("composition");
    let nonce = NEXT_EXPORT_ID.fetch_add(1, Ordering::Relaxed);
    parent.join(format!(
        ".{stem}.loom-motion-{}-{nonce}.tmp.mp4",
        std::process::id()
    ))
}

fn stderr_tail(text: &str, max_chars: usize) -> String {
    let total = text.chars().count();
    if total <= max_chars {
        return text.trim().to_string();
    }
    text.chars()
        .skip(total - max_chars)
        .collect::<String>()
        .trim()
        .to_string()
}

/// Exports the composition as MP4 using the FFmpeg executable resolved by
/// [`ffmpeg_path`]. `progress` is called with `(frames_written, total_frames)`
/// while the PNG frames render.
pub fn export_video(
    doc: &CompositionDocument,
    output: &Path,
    progress: &mut dyn FnMut(usize, usize),
) -> Result<VideoExportReport, String> {
    export_video_with_ffmpeg(doc, output, &ffmpeg_path(), progress)
}

/// Exports the composition as MP4 using an explicitly chosen FFmpeg
/// executable. FFmpeg is probed before any frames render, so a missing or
/// unrunnable encoder fails fast with an error naming ffmpeg and leaves no
/// output file behind.
pub fn export_video_with_ffmpeg(
    doc: &CompositionDocument,
    output: &Path,
    ffmpeg_executable: &Path,
    progress: &mut dyn FnMut(usize, usize),
) -> Result<VideoExportReport, String> {
    probe_ffmpeg(ffmpeg_executable)?;
    // Validate the frame rate before rendering any frames.
    format_frame_rate(doc.frame_rate)?;

    let frames_dir = TemporaryFramesDir::new()?;
    let sequence = crate::sequence_export::write_png_sequence(doc, &frames_dir.path, progress)?;

    let temporary_output = temporary_output_path(output);
    let arguments = ffmpeg_encode_args(
        &frames_dir.path,
        doc.frame_rate,
        doc.width.max(1),
        doc.height.max(1),
        sequence.frames_written,
        &temporary_output,
    )?;
    let encoded = Command::new(ffmpeg_executable)
        .args(&arguments)
        .stdin(Stdio::null())
        .output();
    let encoded = match encoded {
        Ok(output_run) if output_run.status.success() => output_run,
        Ok(output_run) => {
            let _ = std::fs::remove_file(&temporary_output);
            return Err(format!(
                "ffmpeg failed to encode video to '{}' (exit {:?}): {}",
                output.display(),
                output_run.status.code(),
                stderr_tail(&String::from_utf8_lossy(&output_run.stderr), 600)
            ));
        }
        Err(error) => {
            let _ = std::fs::remove_file(&temporary_output);
            return Err(format!(
                "could not run ffmpeg at '{}': {error}",
                ffmpeg_executable.display()
            ));
        }
    };
    let _ = encoded;
    match std::fs::metadata(&temporary_output) {
        Ok(metadata) if metadata.len() > 0 => {}
        Ok(_) => {
            let _ = std::fs::remove_file(&temporary_output);
            return Err(format!(
                "ffmpeg completed but produced an empty video file for '{}'",
                output.display()
            ));
        }
        Err(error) => {
            let _ = std::fs::remove_file(&temporary_output);
            return Err(format!(
                "ffmpeg completed but its output for '{}' could not be read: {error}",
                output.display()
            ));
        }
    }
    std::fs::rename(&temporary_output, output).map_err(|error| {
        let _ = std::fs::remove_file(&temporary_output);
        format!(
            "ffmpeg encoded the video but it could not be moved into place at '{}': {error}",
            output.display()
        )
    })?;
    Ok(VideoExportReport {
        output: output.to_path_buf(),
        frames_written: sequence.frames_written,
        total_frames: sequence.total_frames,
    })
}

fn video_request(state: &GuiState) -> SaveFileRequest {
    SaveFileRequest {
        title: "Export Loom Motion Video (MP4)".into(),
        initial_directory: initial_directory(state.save_path.borrow().as_deref()),
        suggested_name: Some(VIDEO_FILENAME.to_string()),
        filters: vec![state.mp4_filter.clone()],
    }
}

/// Runs the File-menu/palette "Export Video (MP4)..." action: ask for the
/// destination, then render PNG frames and encode with FFmpeg on a worker
/// thread (this callback runs on the event-loop path, and a synchronous
/// export would freeze redraws, transport, and close requests until it
/// returned). Progress and completion are posted back to the event loop;
/// temporary-frame cleanup stays inside the worker's export call.
pub(crate) fn run_export_video_dialog(app: &MotionApp, state: &GuiState) {
    match state.dialogs.save_file(&video_request(state)) {
        Ok(Some(path)) => {
            let doc = state.current.borrow().clone();
            let weak = app.as_weak();
            set_status(app, "Exporting video: rendering frames...");
            std::thread::spawn(move || {
                let progress_weak = weak.clone();
                let mut progress = |written: usize, total: usize| {
                    let _ = progress_weak.upgrade_in_event_loop(move |app| {
                        set_status(
                            &app,
                            format!("Exporting video: rendering frame {written}/{total}"),
                        );
                    });
                };
                let result = export_video(&doc, &path, &mut progress);
                let _ = weak.upgrade_in_event_loop(move |app| match result {
                    Ok(report) => set_status(
                        &app,
                        format!(
                            "Exported {} frames as MP4 video to {}",
                            report.frames_written,
                            report.output.display()
                        ),
                    ),
                    Err(error) => set_status(&app, format!("Video export failed: {error}")),
                });
            });
        }
        Ok(None) => set_status(app, "Video export cancelled"),
        Err(error) => set_status(app, format!("Export dialog failed: {error}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use loom_motion_core::MotionLayer;

    fn three_frame_document() -> CompositionDocument {
        let mut doc = CompositionDocument::new("video-test", "Video Test");
        doc.width = 64;
        doc.height = 48;
        doc.frame_rate = 4.0;
        doc.duration_secs = 0.75;
        let mut shape = MotionLayer::new("shape", "Badge", "VectorShape");
        shape.add_keyframe("x", 0.0, 16.0);
        shape.add_keyframe("x", 0.75, 48.0);
        shape.add_keyframe("y", 0.0, 24.0);
        shape.add_keyframe("scale", 0.0, 0.1);
        doc.add_layer(shape);
        doc
    }

    fn temp_output_path(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "loom-motion-video-test-{}-{name}",
            std::process::id()
        ))
    }

    #[test]
    fn ffmpeg_encode_args_include_framerate_codecs_and_faststart() {
        let frames_dir = Path::new("/tmp/loom motion frames with spaces");
        let output = Path::new("/Users/tester/My Videos/composition final.mp4");
        let args = ffmpeg_encode_args(frames_dir, 24.0, 64, 48, 3, output).expect("build args");

        assert_eq!(
            args,
            vec![
                "-hide_banner",
                "-nostdin",
                "-y",
                "-framerate",
                "24",
                "-i",
                "/tmp/loom motion frames with spaces/frame_%04d.png",
                "-c:v",
                "libx264",
                "-pix_fmt",
                "yuv420p",
                "-crf",
                "18",
                "-frames:v",
                "3",
                "-movflags",
                "+faststart",
                "/Users/tester/My Videos/composition final.mp4",
            ]
        );
    }

    #[test]
    fn ffmpeg_encode_args_scale_odd_dimensions_and_format_fractional_fps() {
        let args = ffmpeg_encode_args(
            Path::new("/tmp/frames"),
            23.976,
            1919,
            1080,
            24,
            Path::new("/tmp/out.mp4"),
        )
        .expect("build args");

        assert!(args.windows(2).any(|pair| pair == ["-framerate", "23.976"]));
        assert!(args
            .windows(2)
            .any(|pair| { pair == ["-vf", "scale=trunc(iw/2)*2:trunc(ih/2)*2"] }));
    }

    #[test]
    fn ffmpeg_encode_args_reject_invalid_frame_rates() {
        for frame_rate in [0.0, -24.0, f32::NAN, f32::INFINITY] {
            let error = ffmpeg_encode_args(
                Path::new("/tmp/frames"),
                frame_rate,
                64,
                48,
                3,
                Path::new("/tmp/out.mp4"),
            )
            .expect_err("invalid frame rate must fail");
            assert!(
                error.contains("frame rate"),
                "frame rate {frame_rate}: unexpected error: {error}"
            );
        }
    }

    #[test]
    fn ffmpeg_encode_args_reject_zero_frames_and_temp_dirs_are_fresh() {
        let error = ffmpeg_encode_args(
            Path::new("/tmp/frames"),
            24.0,
            64,
            48,
            0,
            Path::new("/tmp/out.mp4"),
        )
        .expect_err("zero-frame encode must fail");
        assert!(error.contains("zero frames"), "unexpected error: {error}");

        // Each export gets its own freshly created directory: a sentinel
        // left in the first export's directory is invisible to the next.
        let first = TemporaryFramesDir::new().expect("first temp dir");
        std::fs::write(first.path.join("frame_0004.png"), b"stale").expect("write sentinel");
        let second = TemporaryFramesDir::new().expect("second temp dir");
        assert_ne!(first.path, second.path);
        assert!(second.path.is_dir());
        assert!(
            !second.path.join("frame_0004.png").exists(),
            "a fresh export directory must never inherit stale frames"
        );
    }

    #[test]
    fn ffmpeg_path_honors_nonempty_env_override_only() {
        assert_eq!(
            ffmpeg_path_from(Some(OsString::from("/opt/my ffmpeg/bin/ffmpeg"))),
            PathBuf::from("/opt/my ffmpeg/bin/ffmpeg")
        );
        let default = if cfg!(windows) {
            PathBuf::from("ffmpeg.exe")
        } else {
            PathBuf::from("ffmpeg")
        };
        assert_eq!(ffmpeg_path_from(None), default);
        assert_eq!(ffmpeg_path_from(Some(OsString::new())), default);
    }

    #[test]
    fn missing_ffmpeg_is_a_clean_named_error_without_output() {
        let doc = three_frame_document();
        let output = temp_output_path("dir with spaces/missing-ffmpeg.mp4");
        let _ = std::fs::remove_file(&output);
        let missing = Path::new("/nonexistent/loom-motion-test-ffmpeg");

        let error = export_video_with_ffmpeg(&doc, &output, missing, &mut |_, _| {})
            .expect_err("missing ffmpeg must fail");
        assert!(error.contains("ffmpeg"), "error must name ffmpeg: {error}");
        assert!(
            error.contains("/nonexistent/loom-motion-test-ffmpeg"),
            "error must name the executable: {error}"
        );
        assert!(!output.exists(), "no output may be claimed on failure");
    }

    #[test]
    fn export_video_encodes_three_frame_sequence_when_ffmpeg_present() {
        let executable = ffmpeg_path();
        if let Err(error) = probe_ffmpeg(&executable) {
            eprintln!("skipping MP4 encode integration test: {error}");
            return;
        }
        let doc = three_frame_document();
        let output = temp_output_path("dir with spaces/encoded.mp4");
        if let Some(parent) = output.parent() {
            std::fs::create_dir_all(parent).expect("create output directory");
        }
        let _ = std::fs::remove_file(&output);

        let mut progress = Vec::new();
        let report = export_video_with_ffmpeg(&doc, &output, &executable, &mut |written, total| {
            progress.push((written, total));
        })
        .expect("encode three-frame sequence");

        assert_eq!(report.output, output);
        assert_eq!(report.frames_written, 3);
        assert_eq!(report.total_frames, 3);
        assert_eq!(progress, [(1, 3), (2, 3), (3, 3)]);

        let bytes = std::fs::read(&output).expect("read encoded MP4");
        assert!(!bytes.is_empty(), "encoded MP4 must not be empty");
        assert_eq!(&bytes[4..8], b"ftyp", "MP4 must start with an ftyp box");

        let _ = std::fs::remove_file(&output);
        if let Some(parent) = output.parent() {
            let _ = std::fs::remove_dir(parent);
        }
    }
}
