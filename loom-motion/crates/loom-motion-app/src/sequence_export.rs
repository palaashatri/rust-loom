//! PNG image-sequence export.
//!
//! The stage preview and the single-frame SVG export are both produced from
//! one SVG string per frame (`export_svg_frame`). This module rasterizes that
//! same string with resvg/tiny-skia at the composition size and encodes PNGs,
//! so preview, SVG export, and PNG sequence cannot drift apart. Layer
//! sampling stays in `loom-motion-core` (`CompositionDocument::frame_at`);
//! the projection and SVG emission stay in the app root.
//!
//! Shutter (motion blur) accumulation applies only to this raster path
//! (and therefore to MP4 video, which encodes PNG-sequence frames): when
//! the document shutter is enabled, each output frame is the per-channel
//! mean of the trailing sub-frame samples from
//! `ShutterSettings::sample_times`. The single-frame SVG export stays
//! single-sample at the requested frame time; wiggle and handheld offsets
//! still apply there because they are baked into `frame_at`.

use std::path::{Path, PathBuf};

use loom_motion_core::CompositionDocument;

use crate::export_svg_frame;

/// Outcome of a completed PNG sequence export.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PngSequenceReport {
    pub directory: PathBuf,
    pub frames_written: usize,
    pub total_frames: usize,
}

/// File name for a one-based frame number: `frame_0001.png`, `frame_0002.png`.
pub fn sequence_frame_filename(frame_number: u64) -> String {
    format!("frame_{frame_number:04}.png")
}

/// Rasterizes one frame at `time_secs` to RGBA pixels at composition size.
///
/// The exported SVG paints an opaque full-frame background rect, so every
/// output pixel is opaque and tiny-skia's premultiplied buffer is already
/// straight RGBA.
///
/// When the document shutter is enabled, the result is the rounded
/// per-channel mean of the trailing shutter samples around `time_secs`
/// (see the module docs); otherwise it is the single sample at
/// `time_secs`, exactly as before shutter settings existed.
pub fn render_frame_rgba(
    doc: &CompositionDocument,
    time_secs: f32,
) -> Result<image::RgbaImage, String> {
    let times = doc
        .shutter
        .sample_times(f64::from(time_secs), f64::from(doc.frame_rate));
    if times.len() <= 1 {
        return render_single_frame_rgba(doc, time_secs);
    }
    let mut sums: Option<Vec<u16>> = None;
    for time in &times {
        let frame = render_single_frame_rgba(doc, *time as f32)?;
        let raw = frame.as_raw();
        let sums = sums.get_or_insert_with(|| vec![0u16; raw.len()]);
        if sums.len() != raw.len() {
            return Err("shutter samples disagree on frame size".to_string());
        }
        for (sum, channel) in sums.iter_mut().zip(raw) {
            *sum += u16::from(*channel);
        }
    }
    let sums = sums.ok_or_else(|| "no shutter samples to accumulate".to_string())?;
    let count = times.len() as u32;
    let raw: Vec<u8> = sums
        .iter()
        .map(|sum| ((u32::from(*sum) + count / 2) / count) as u8)
        .collect();
    image::RgbaImage::from_raw(doc.width.max(1), doc.height.max(1), raw)
        .ok_or_else(|| "accumulated shutter frame has unexpected size".to_string())
}

/// Shared rasterizer options with system fonts loaded once per process.
/// `usvg::Options::default()` carries an empty font database, so text
/// layers silently vanish from PNG/MP4 exports; loading system fonts and
/// mapping the generic families to families that are actually present
/// keeps exported text on screen on every platform.
fn raster_options() -> resvg::usvg::Options<'static> {
    use std::sync::{Arc, OnceLock};
    static FONTDB: OnceLock<Arc<resvg::usvg::fontdb::Database>> = OnceLock::new();
    let fontdb = FONTDB
        .get_or_init(|| {
            let mut db = resvg::usvg::fontdb::Database::new();
            load_system_font_files(&mut db);
            let present = |db: &resvg::usvg::fontdb::Database, names: &[&str]| {
                names.iter().find_map(|name| {
                    db.faces().find_map(|face| {
                        face.families
                            .iter()
                            .find(|(family, _)| family.eq_ignore_ascii_case(name))
                            .map(|(family, _)| family.clone())
                    })
                })
            };
            if let Some(sans) = present(
                &db,
                &[
                    "Arial",
                    "Helvetica Neue",
                    "Helvetica",
                    "DejaVu Sans",
                    "Liberation Sans",
                    "Noto Sans",
                ],
            ) {
                db.set_sans_serif_family(sans);
            }
            if let Some(serif) = present(
                &db,
                &[
                    "Times New Roman",
                    "Georgia",
                    "DejaVu Serif",
                    "Liberation Serif",
                ],
            ) {
                db.set_serif_family(serif);
            }
            if let Some(mono) = present(
                &db,
                &[
                    "Courier New",
                    "Menlo",
                    "DejaVu Sans Mono",
                    "Liberation Mono",
                ],
            ) {
                db.set_monospace_family(mono);
            }
            Arc::new(db)
        })
        .clone();
    let mut options = resvg::usvg::Options {
        fontdb,
        ..Default::default()
    };
    // Exported text carries `font-family="sans-serif"`; resolving the
    // generic name through the mapping above finds a loaded face.
    options.font_family = "sans-serif".to_string();
    options
}

/// Loads every font file under the platform's system font directories.
/// Done by hand because this build of resvg is compiled without fontdb's
/// `fs` feature, so `Database::load_system_fonts` is unavailable;
/// `load_font_data` needs no feature. Runs once (the caller caches the
/// database), so the directory walk cost is a one-time export startup.
fn load_system_font_files(db: &mut resvg::usvg::fontdb::Database) {
    let mut dirs: Vec<PathBuf> = Vec::new();
    #[cfg(target_os = "macos")]
    {
        dirs.push(PathBuf::from("/Library/Fonts"));
        dirs.push(PathBuf::from("/System/Library/Fonts"));
        dirs.push(PathBuf::from("/System/Library/AssetsV2"));
        if let Ok(home) = std::env::var("HOME") {
            dirs.push(PathBuf::from(home).join("Library/Fonts"));
        }
    }
    #[cfg(target_os = "windows")]
    {
        let root = std::env::var_os("SYSTEMROOT")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
        dirs.push(root.join("Fonts"));
        if let Ok(local) = std::env::var("LOCALAPPDATA") {
            dirs.push(PathBuf::from(local).join("Microsoft/Windows/Fonts"));
        }
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        dirs.push(PathBuf::from("/usr/share/fonts"));
        dirs.push(PathBuf::from("/usr/local/share/fonts"));
        if let Ok(home) = std::env::var("HOME") {
            dirs.push(PathBuf::from(&home).join(".fonts"));
            dirs.push(PathBuf::from(home).join(".local/share/fonts"));
        }
    }

    let mut stack = dirs;
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else {
                let is_font = path.extension().is_some_and(|ext| {
                    ext.eq_ignore_ascii_case("ttf")
                        || ext.eq_ignore_ascii_case("otf")
                        || ext.eq_ignore_ascii_case("ttc")
                        || ext.eq_ignore_ascii_case("otc")
                });
                if is_font {
                    if let Ok(data) = std::fs::read(&path) {
                        db.load_font_data(data);
                    }
                }
            }
        }
    }
}

fn render_single_frame_rgba(
    doc: &CompositionDocument,
    time_secs: f32,
) -> Result<image::RgbaImage, String> {
    let width = doc.width.max(1);
    let height = doc.height.max(1);
    let svg = export_svg_frame(doc, time_secs);
    let tree = resvg::usvg::Tree::from_data(svg.as_bytes(), &raster_options())
        .map_err(|error| format!("exported SVG frame is not renderable: {error}"))?;
    let mut pixmap = resvg::tiny_skia::Pixmap::new(width, height)
        .ok_or_else(|| format!("composition size {width}x{height} is not renderable"))?;
    resvg::render(
        &tree,
        resvg::tiny_skia::Transform::default(),
        &mut pixmap.as_mut(),
    );
    image::RgbaImage::from_raw(width, height, pixmap.take())
        .ok_or_else(|| format!("rasterized frame has unexpected size {width}x{height}"))
}

/// Writes every composition frame (frame rate and duration taken from the
/// document) as `frame_0001.png`, `frame_0002.png`, ... into `directory`,
/// creating the directory when needed. `progress` is called with
/// `(frames_written, total_frames)` after each frame. A failure at any point
/// returns an error naming the frame reached; no partial run is reported as
/// success.
pub fn write_png_sequence(
    doc: &CompositionDocument,
    directory: &Path,
    progress: &mut dyn FnMut(usize, usize),
) -> Result<PngSequenceReport, String> {
    let total_frames = usize::try_from(doc.duration_frames())
        .map_err(|_| "composition frame count does not fit in memory".to_string())?;
    if total_frames == 0 {
        return Err(
            "composition has no frames to export (zero duration or frame rate)".to_string(),
        );
    }
    std::fs::create_dir_all(directory).map_err(|error| {
        format!(
            "could not create PNG sequence directory '{}': {error}",
            directory.display()
        )
    })?;
    for index in 0..total_frames {
        let frame = render_frame_rgba(doc, doc.frame_time(index as u64))?;
        let path = directory.join(sequence_frame_filename(index as u64 + 1));
        loom_test_support::png::save_png(&path, &frame).map_err(|error| {
            format!(
                "PNG sequence export failed at frame {} of {} ('{}'): {error}",
                index + 1,
                total_frames,
                path.display()
            )
        })?;
        progress(index + 1, total_frames);
    }
    Ok(PngSequenceReport {
        directory: directory.to_path_buf(),
        frames_written: total_frames,
        total_frames,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use loom_motion_core::MotionLayer;

    const BACKGROUND: [u8; 4] = [16, 18, 23, 255];
    const ACCENT: [u8; 4] = [184, 111, 75, 255];

    fn moving_shape_document(frame_rate: f32, duration_secs: f32) -> CompositionDocument {
        let mut doc = CompositionDocument::new("png-seq", "PNG Sequence Test");
        doc.width = 64;
        doc.height = 48;
        doc.frame_rate = frame_rate;
        doc.duration_secs = duration_secs;
        let mut shape = MotionLayer::new("shape", "Badge", "VectorShape");
        shape.add_keyframe("x", 0.0, 16.0);
        shape.add_keyframe("x", duration_secs, 48.0);
        shape.add_keyframe("y", 0.0, 24.0);
        shape.add_keyframe("scale", 0.0, 0.1);
        doc.add_layer(shape);
        doc
    }

    fn pixel(img: &image::RgbaImage, x: u32, y: u32) -> [u8; 4] {
        img.get_pixel(x, y).0
    }

    fn temp_dir(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("loom-motion-png-seq-{}-{name}", std::process::id()))
    }

    #[test]
    fn render_frame_rgba_tracks_keyframed_position_with_solid_colors() {
        let doc = moving_shape_document(10.0, 1.0);

        let first = render_frame_rgba(&doc, 0.0).expect("render first frame");
        assert_eq!(first.dimensions(), (64, 48));
        assert_eq!(pixel(&first, 16, 24), ACCENT);
        assert_eq!(pixel(&first, 48, 24), BACKGROUND);

        let last = render_frame_rgba(&doc, 1.0).expect("render last frame");
        assert_eq!(pixel(&last, 48, 24), ACCENT);
        assert_eq!(pixel(&last, 16, 24), BACKGROUND);
        assert_ne!(first.as_raw(), last.as_raw());
    }

    #[test]
    fn render_frame_rgba_includes_text_layers() {
        // Regression: the rasterizer used an empty font database, so text
        // layers silently disappeared from PNG and MP4 exports.
        let mut doc = moving_shape_document(10.0, 1.0);
        doc.width = 640;
        doc.height = 360;
        doc.layers.clear();
        let mut title = MotionLayer::new("title", "Exact SVG Title", "Text");
        title.add_keyframe("x", 0.0, 320.0);
        title.add_keyframe("y", 0.0, 180.0);
        doc.add_layer(title);

        let frame = render_frame_rgba(&doc, 0.0).expect("render text frame");
        let non_background = frame.pixels().filter(|pixel| pixel.0 != BACKGROUND).count();
        assert!(
            non_background > 100,
            "rendered text must paint pixels, found only {non_background} non-background pixels"
        );
    }

    #[test]
    fn write_png_sequence_writes_numbered_frames_and_reports_progress() {
        let dir = temp_dir("frames");
        let _ = std::fs::remove_dir_all(&dir);
        let doc = moving_shape_document(4.0, 0.75);

        let mut progress = Vec::new();
        let report = write_png_sequence(&doc, &dir, &mut |written, total| {
            progress.push((written, total));
        })
        .expect("export PNG sequence");

        assert_eq!(report.directory, dir);
        assert_eq!(report.frames_written, 3);
        assert_eq!(report.total_frames, 3);
        assert_eq!(progress, [(1, 3), (2, 3), (3, 3)]);
        for name in ["frame_0001.png", "frame_0002.png", "frame_0003.png"] {
            assert!(dir.join(name).is_file(), "missing {name}");
        }
        assert!(!dir.join("frame_0004.png").exists());

        let first = loom_test_support::png::load_png(&dir.join("frame_0001.png"))
            .expect("decode first frame");
        assert_eq!(first.dimensions(), (64, 48));
        assert_eq!(pixel(&first, 16, 24), ACCENT);
        assert_eq!(pixel(&first, 48, 24), BACKGROUND);

        let last = loom_test_support::png::load_png(&dir.join("frame_0003.png"))
            .expect("decode last frame");
        assert_eq!(last.dimensions(), (64, 48));
        assert_eq!(pixel(&last, 48, 24), ACCENT);
        assert_eq!(pixel(&last, 16, 24), BACKGROUND);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_png_sequence_rejects_unwritable_directory() {
        let blocker = temp_dir("blocker");
        let _ = std::fs::remove_file(&blocker);
        std::fs::write(&blocker, b"not a directory").expect("create blocker file");
        let dir = blocker.join("frames");
        let doc = moving_shape_document(4.0, 0.75);

        let error = write_png_sequence(&doc, &dir, &mut |_, _| {})
            .expect_err("sequence into a path under a file must fail");
        assert!(
            error.contains("could not create PNG sequence directory"),
            "unexpected error: {error}"
        );

        let _ = std::fs::remove_file(&blocker);
    }

    #[test]
    fn write_png_sequence_rejects_zero_frame_composition() {
        let mut doc = moving_shape_document(4.0, 0.75);
        doc.duration_secs = 0.0;

        let error = write_png_sequence(&doc, &temp_dir("empty"), &mut |_, _| {})
            .expect_err("zero-duration composition must fail");
        assert!(error.contains("no frames"), "unexpected error: {error}");
    }

    fn linear_moving_shape_document() -> CompositionDocument {
        let mut doc = moving_shape_document(2.0, 1.0);
        doc.layers[0]
            .position_x_keys
            .iter_mut()
            .for_each(|key| key.easing = "linear".to_string());
        doc
    }

    #[test]
    fn shutter_disabled_raster_is_the_single_sample() {
        let mut doc = linear_moving_shape_document();
        let plain = render_frame_rgba(&doc, 1.0).expect("render plain frame");
        doc.shutter.samples = 4;
        assert_eq!(doc.shutter.fraction, 0.0);
        let off = render_frame_rgba(&doc, 1.0).expect("render shutter-off frame");
        assert_eq!(off.as_raw(), plain.as_raw());
    }

    #[test]
    fn shutter_averaging_blends_trailing_samples_in_raster() {
        let mut doc = linear_moving_shape_document();
        doc.shutter.fraction = 1.0;
        doc.shutter.samples = 2;

        // At t=1s the samples are t=1.0 (shape center x=48, spanning
        // 30..66) and t=0.75 (center x=40, spanning 22..58).
        let blurred = render_frame_rgba(&doc, 1.0).expect("render shuttered frame");
        assert_eq!(pixel(&blurred, 55, 24), ACCENT, "covered by both samples");
        assert_eq!(
            pixel(&blurred, 5, 24),
            BACKGROUND,
            "covered by neither sample"
        );
        let blend = [
            (ACCENT[0] as u32 + BACKGROUND[0] as u32).div_ceil(2) as u8,
            (ACCENT[1] as u32 + BACKGROUND[1] as u32).div_ceil(2) as u8,
            (ACCENT[2] as u32 + BACKGROUND[2] as u32).div_ceil(2) as u8,
            255,
        ];
        assert_eq!(pixel(&blurred, 25, 24), blend, "covered only by t=0.75");
        assert_eq!(pixel(&blurred, 62, 24), blend, "covered only by t=1.0");

        doc.shutter.fraction = 0.0;
        let single = render_frame_rgba(&doc, 1.0).expect("render single frame");
        assert_ne!(blurred.as_raw(), single.as_raw());
        assert_eq!(pixel(&single, 25, 24), BACKGROUND);
    }
}
