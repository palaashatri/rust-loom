//! Loom Motion desktop application.
#![cfg_attr(
    all(windows, not(test), not(debug_assertions)),
    windows_subsystem = "windows"
)]

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Instant;

#[cfg(test)]
use loom_desktop::{build_standard_menu_bar, Menu, MenuItem, MenuShortcut};
use loom_desktop::{
    CommandAction, DesktopError, FileDialogService, FileFilter, MenuActionSink, MenuBarService,
    NativeFileDialogs, NativeMenuBar, OpenFileRequest, SaveFileRequest,
};
use loom_motion_core::{
    load_motion, save_motion, CompositionClock, CompositionDocument, MotionLayer,
};
use loom_test_support::capture::{set_platform, snapshot_component};
use slint::{ComponentHandle, Image, Model, ModelRc, PhysicalSize, SharedString, VecModel};

slint::include_modules!();

mod audio_keyframes;
mod journey;
mod menus;
mod palette;
mod procedural_controls;
mod sequence_export;
mod video_export;
mod window_chrome;
use journey::run_journey;
use palette::{master_palette, PaletteAction};

const DEFAULT_SIZE: (u32, u32) = (1280, 800);
const SAVE_FILENAME: &str = "comp.loommotion";
const EXPORT_FILENAME: &str = "composition-frame.svg";
const HISTORY_LIMIT: usize = 128;
const FRAME_BACKGROUND: &str = "#101217";
const FRAME_FOREGROUND: &str = "#f5f2eb";
const FRAME_ACCENT: &str = "#b86f4b";
const FRAME_SURFACE: &str = "#303744";

loom_production::define_snapshot_recovery!(MOTION_RECOVERY, "org.loom.motion", "loom.motion/1");

struct Args {
    screenshot: Option<String>,
    smoke: bool,
    palette: bool,
    journey: Option<String>,
    size: (u32, u32),
    theme: String,
    rtl: bool,
    open: Option<String>,
}

fn parse_args() -> Result<Args, String> {
    let mut args = Args {
        screenshot: None,
        smoke: false,
        palette: false,
        journey: None,
        size: DEFAULT_SIZE,
        theme: "dark".to_string(),
        rtl: false,
        open: None,
    };
    let mut it = std::env::args().skip(1);
    while let Some(a) = it.next() {
        match a.as_str() {
            "--screenshot" => {
                args.screenshot = Some(it.next().ok_or("--screenshot needs a path")?);
            }
            "--smoke" => {
                args.smoke = true;
            }
            "--palette" => args.palette = true,
            "--journey" => {
                args.journey = Some(it.next().ok_or("--journey needs an output directory")?);
            }
            "--size" => {
                let v = it.next().ok_or("--size needs WxH")?;
                let (w, h) = v.split_once('x').ok_or("--size must be WxH")?;
                args.size = (
                    w.parse().map_err(|_| "bad width")?,
                    h.parse().map_err(|_| "bad height")?,
                );
            }
            "--theme" => {
                args.theme = it.next().ok_or("--theme needs a name")?;
            }
            "--rtl" => args.rtl = true,
            "--open" => {
                args.open = Some(it.next().ok_or("--open needs a path")?);
            }
            other if !other.starts_with('-') && args.open.is_none() => {
                args.open = Some(other.to_string());
            }

            other => return Err(format!("unknown argument: {other}")),
        }
    }
    Ok(args)
}

fn sample_motion() -> CompositionDocument {
    let mut doc = CompositionDocument::new("comp-sample", "Kinetic Typography Intro");
    let mut title = MotionLayer::new("layer-title", "Animated Title", "Text");
    title.add_keyframe("opacity", 0.0, 1.0);
    title.add_keyframe("opacity", 2.5, 1.0);
    title.add_keyframe("opacity", 4.0, 0.35);
    doc.add_layer(title);
    doc.add_layer(MotionLayer::new("l-sub", "Subtitle Motion", "Text"));
    for (i, layer) in doc.layers.iter_mut().enumerate() {
        layer.add_keyframe("x", 0.0, 960.0);
        layer.add_keyframe("y", 0.0, if i == 0 { 460.0 } else { 600.0 });
        layer.add_keyframe("scale", 0.0, 1.0);
        layer.add_keyframe("rotation", 0.0, 0.0);
        if layer.opacity_keys.is_empty() {
            layer.add_keyframe("opacity", 0.0, 1.0);
        }
    }
    doc
}

fn empty_motion() -> CompositionDocument {
    CompositionDocument::new("untitled-composition", "Untitled Composition")
}

fn load_motion_path(path: &Path) -> Result<CompositionDocument, String> {
    let bytes = std::fs::read(path).map_err(|error| {
        format!(
            "failed to read motion composition '{}': {error}",
            path.display()
        )
    })?;
    load_motion(&bytes).map_err(|error| {
        format!(
            "failed to load motion composition '{}': {error}",
            path.display()
        )
    })
}

fn initial_motion(args: &Args) -> Result<CompositionDocument, String> {
    match args.open.as_deref() {
        Some(path) => load_motion_path(Path::new(path)),
        None => Ok(sample_motion()),
    }
}

#[derive(Debug, Clone, PartialEq)]
struct ProjectedMotionLayer {
    name: String,
    layer_type: String,
    x: f32,
    y: f32,
    scale: f32,
    rotation: f32,
    opacity: f32,
    visible: bool,
    particles: Vec<loom_motion_core::SampledParticle>,
    particle_fill: String,
}

#[derive(Debug, Clone, PartialEq)]
struct MotionFrameProjection {
    width: u32,
    height: u32,
    time_secs: f32,
    layers: Vec<ProjectedMotionLayer>,
}

/// Sample the composition once. The stage image and SVG export are both made
/// from this projection so their text, visibility, transforms, and dimensions
/// cannot drift apart.
fn project_motion_frame(doc: &CompositionDocument, time_secs: f32) -> MotionFrameProjection {
    let frame = doc.frame_at(time_secs);
    let layers = doc
        .layers
        .iter()
        .zip(frame.layers)
        .map(|(layer, sample)| ProjectedMotionLayer {
            name: layer.name.clone(),
            layer_type: layer.layer_type.clone(),
            x: if sample.x.is_finite() { sample.x } else { 0.0 },
            y: if sample.y.is_finite() { sample.y } else { 0.0 },
            scale: if sample.scale.is_finite() {
                sample.scale.max(0.001)
            } else {
                1.0
            },
            rotation: if sample.rotation.is_finite() {
                sample.rotation
            } else {
                0.0
            },
            opacity: if sample.opacity.is_finite() {
                sample.opacity.clamp(0.0, 1.0)
            } else {
                1.0
            },
            visible: sample.visible,
            particles: sample.particles.clone(),
            particle_fill: layer.emitter.color_hex(),
        })
        .collect();
    MotionFrameProjection {
        width: doc.width.max(1),
        height: doc.height.max(1),
        time_secs: frame.time_secs,
        layers,
    }
}

fn xml_escape(value: &str) -> String {
    value
        .chars()
        .filter(|character| {
            matches!(*character, '\t' | '\n' | '\r')
                || ('\u{20}'..='\u{D7FF}').contains(character)
                || ('\u{E000}'..='\u{FFFD}').contains(character)
                || ('\u{10000}'..='\u{10FFFF}').contains(character)
        })
        .collect::<String>()
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

fn render_projected_frame_svg(frame: &MotionFrameProjection) -> String {
    let mut svg = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{}\" height=\"{}\" viewBox=\"0 0 {} {}\">\n  <rect width=\"{}\" height=\"{}\" fill=\"{}\"/>\n",
        frame.width, frame.height, frame.width, frame.height, frame.width, frame.height, FRAME_BACKGROUND
    );
    for layer in &frame.layers {
        if !layer.visible {
            continue;
        }
        let name = xml_escape(&layer.name);
        let transform = format!(
            "translate({:.3} {:.3}) rotate({:.3}) scale({:.5})",
            layer.x, layer.y, layer.rotation, layer.scale
        );
        match layer.layer_type.as_str() {
            "Text" => svg.push_str(&format!(
                "  <text transform=\"{transform}\" opacity=\"{:.5}\" text-anchor=\"middle\" fill=\"{FRAME_FOREGROUND}\" font-family=\"sans-serif\" font-size=\"72\">{name}</text>\n",
                layer.opacity
            )),
            "VectorShape" => svg.push_str(&format!(
                "  <rect transform=\"{transform}\" opacity=\"{:.5}\" x=\"-180\" y=\"-100\" width=\"360\" height=\"200\" rx=\"24\" fill=\"{FRAME_ACCENT}\"/>\n",
                layer.opacity
            )),
            "ParticleEmitter" => {}
            _ => svg.push_str(&format!(
                "  <g transform=\"{transform}\" opacity=\"{:.5}\"><rect x=\"-160\" y=\"-90\" width=\"320\" height=\"180\" rx=\"16\" fill=\"{FRAME_SURFACE}\" stroke=\"{FRAME_ACCENT}\"/><text y=\"8\" text-anchor=\"middle\" fill=\"{FRAME_FOREGROUND}\" font-family=\"sans-serif\" font-size=\"28\">{name}</text></g>\n",
                layer.opacity
            )),
        }
        if !layer.particles.is_empty() {
            svg.push_str(&format!(
                "  <g transform=\"{transform}\" opacity=\"{:.5}\">",
                layer.opacity
            ));
            for particle in &layer.particles {
                svg.push_str(&format!(
                    "<circle cx=\"{:.3}\" cy=\"{:.3}\" r=\"{:.3}\" fill=\"{}\" opacity=\"{:.5}\"/>",
                    particle.x,
                    particle.y,
                    particle.radius_px,
                    layer.particle_fill,
                    particle.opacity
                ));
            }
            svg.push_str("</g>\n");
        }
    }
    svg.push_str("</svg>\n");
    svg
}

fn export_svg_frame(doc: &CompositionDocument, time_secs: f32) -> String {
    render_projected_frame_svg(&project_motion_frame(doc, time_secs))
}

fn stage_frame_image(frame: &MotionFrameProjection) -> Result<Image, String> {
    Image::load_from_svg_data(render_projected_frame_svg(frame).as_bytes())
        .map_err(|error| format!("could not build Motion stage preview: {error}"))
}

fn write_svg_frame(
    doc: &CompositionDocument,
    path: impl AsRef<Path>,
    time_secs: f32,
) -> Result<(), String> {
    let svg = export_svg_frame(doc, time_secs);
    loom_storage::atomic_write(path.as_ref(), svg.as_bytes()).map_err(|error| error.to_string())
}

fn format_timecode(frame: u64, fps: f64) -> String {
    let frames_per_second = if fps.is_finite() && fps > 0.0 {
        fps.round().max(1.0) as u64
    } else {
        60
    };
    let total_seconds = frame / frames_per_second;
    let frame_in_second = frame % frames_per_second;
    let seconds = total_seconds % 60;
    let minutes = (total_seconds / 60) % 60;
    let hours = total_seconds / 3_600;
    format!("{hours:02}:{minutes:02}:{seconds:02}:{frame_in_second:02}")
}

#[allow(dead_code)]
fn clock_for_document(doc: &CompositionDocument) -> CompositionClock {
    CompositionClock::new(doc.frame_rate as f64, doc.duration_frames())
}

fn document_duration_secs(doc: &CompositionDocument) -> f32 {
    if doc.duration_secs.is_finite() {
        doc.duration_secs.max(0.0)
    } else {
        0.0
    }
}

fn quantized_frame_time(doc: &CompositionDocument, frame: u64) -> f32 {
    let fps = doc.frame_rate;
    if !fps.is_finite() || fps <= 0.0 {
        return 0.0;
    }
    let last_frame = doc.duration_frames().saturating_sub(1);
    frame.min(last_frame) as f32 / fps
}

/// Inserts or replaces one transform key at a document frame. MotionLayer
/// tracks use layer-local time, so the composition frame is rebased by the
/// layer's start time before storage.
fn edit_transform_at_frame(
    doc: &mut CompositionDocument,
    frame: u64,
    property: &str,
    value: f32,
) -> bool {
    if !value.is_finite() || !matches!(property, "x" | "y" | "scale" | "rotation" | "opacity") {
        return false;
    }
    let active = doc.active_layer_index;
    let frame_time = quantized_frame_time(doc, frame);
    let Some(layer) = doc.layers.get_mut(active) else {
        return false;
    };
    let start_time = layer.start_time;
    let layer_duration = layer.duration;
    if !start_time.is_finite()
        || start_time < 0.0
        || !layer_duration.is_finite()
        || layer_duration < 0.0
    {
        return false;
    }
    let local_time = frame_time - layer.start_time;
    if !local_time.is_finite() || local_time < 0.0 || local_time > layer_duration {
        return false;
    }
    // Sampling reads keys at the remapped time, so the edit is written there.
    let source_time = layer.time_remap.source_time(local_time, layer_duration);
    layer.add_keyframe(property, source_time, value);
    true
}

fn selected_layer_keyframe_markers(doc: &CompositionDocument) -> Vec<(f32, String)> {
    let Some(layer) = doc.layers.get(doc.active_layer_index) else {
        return Vec::new();
    };
    let duration = document_duration_secs(doc);
    let start = layer.start_time;
    let layer_duration = layer.duration;
    if !start.is_finite() || start < 0.0 || !layer_duration.is_finite() || layer_duration < 0.0 {
        return Vec::new();
    }
    let mut markers = Vec::new();
    for (property, keys) in [
        ("x", &layer.position_x_keys),
        ("y", &layer.position_y_keys),
        ("scale", &layer.scale_keys),
        ("rotation", &layer.rotation_keys),
        ("opacity", &layer.opacity_keys),
    ] {
        for key in keys {
            let Some(local) = layer.time_remap.local_time(key.time_secs, layer_duration) else {
                continue;
            };
            let time = start + local;
            if key.time_secs.is_finite()
                && key.time_secs >= 0.0
                && key.time_secs <= layer_duration
                && local <= layer_duration
                && time.is_finite()
                && time >= 0.0
                && time <= duration
            {
                markers.push((time, property.to_string()));
            }
        }
    }
    markers.sort_by(|left, right| {
        left.0
            .total_cmp(&right.0)
            .then_with(|| left.1.cmp(&right.1))
    });
    markers
}

#[allow(dead_code)]
fn selected_layer_keyframes(doc: &CompositionDocument) -> Vec<f32> {
    let mut times = selected_layer_keyframe_markers(doc)
        .into_iter()
        .map(|(time, _)| time)
        .collect::<Vec<_>>();
    times.dedup_by(|left, right| (*left - *right).abs() <= f32::EPSILON);
    times
}

fn property_keys<'a>(
    layer: &'a MotionLayer,
    property: &str,
) -> Option<&'a Vec<loom_motion_core::Keyframe>> {
    match property {
        "x" => Some(&layer.position_x_keys),
        "y" => Some(&layer.position_y_keys),
        "scale" => Some(&layer.scale_keys),
        "rotation" => Some(&layer.rotation_keys),
        "opacity" => Some(&layer.opacity_keys),
        _ => None,
    }
}

/// Absolute marker time of the stored key at `source_secs`, if it is sampled.
fn keyframe_display_time(layer: &MotionLayer, source_secs: f32) -> Option<f32> {
    let local = layer.time_remap.local_time(source_secs, layer.duration)?;
    let time = layer.start_time + local;
    (local.is_finite() && local <= layer.duration && time.is_finite() && time >= 0.0)
        .then_some(time)
}

/// Source time of the stored key whose marker sits at `time_secs`.
fn source_key_at_marker(doc: &CompositionDocument, property: &str, time_secs: f32) -> Option<f32> {
    let layer = doc.layers.get(doc.active_layer_index)?;
    property_keys(layer, property)?
        .iter()
        .map(|key| key.time_secs)
        .find(|&source| {
            keyframe_display_time(layer, source)
                .is_some_and(|time| (time - time_secs).abs() <= f32::EPSILON)
        })
}

/// Re-resolves a selection to the same stored key at its current marker time;
/// `None` when that key is gone or no longer has a marker.
fn refresh_selected_keyframe(
    doc: &CompositionDocument,
    selected: &SelectedKeyframe,
) -> Option<SelectedKeyframe> {
    let layer = doc.layers.get(doc.active_layer_index)?;
    let keys = property_keys(layer, &selected.property)?;
    if !keys
        .iter()
        .any(|key| (key.time_secs - selected.source_secs).abs() <= f32::EPSILON)
    {
        return None;
    }
    let time_secs = keyframe_display_time(layer, selected.source_secs)?;
    (time_secs <= document_duration_secs(doc)).then(|| SelectedKeyframe {
        property: selected.property.clone(),
        source_secs: selected.source_secs,
        time_secs,
    })
}

/// Moves the key whose marker sits at `from_absolute` so it lands at
/// `to_absolute`; false when no key or no representable destination exists.
fn move_keyframe_at_time(
    doc: &mut CompositionDocument,
    property: &str,
    from_absolute: f32,
    to_absolute: f32,
) -> bool {
    let Some(from_source) = source_key_at_marker(doc, property, from_absolute) else {
        return false;
    };
    move_stored_keyframe(doc, property, from_source, to_absolute).is_ok()
}

/// Moves the stored key at `from_source` so its marker lands at
/// `to_absolute`. The destination must be a time that the key's marker
/// actually displays at; otherwise nothing changes and the edit is rejected.
fn move_stored_keyframe(
    doc: &mut CompositionDocument,
    property: &str,
    from_source: f32,
    to_absolute: f32,
) -> Result<SelectedKeyframe, String> {
    const INTERVAL_ERROR: &str = "Keyframe time must stay inside the layer interval";
    if !from_source.is_finite() || !to_absolute.is_finite() {
        return Err("Keyframe timing edit is invalid".into());
    }
    if !(0.0..=document_duration_secs(doc)).contains(&to_absolute) {
        return Err(INTERVAL_ERROR.into());
    }
    let Some(layer) = doc.layers.get_mut(doc.active_layer_index) else {
        return Err("Selected keyframe is no longer available".into());
    };
    if !layer.start_time.is_finite()
        || layer.start_time < 0.0
        || !layer.duration.is_finite()
        || layer.duration < 0.0
    {
        return Err(INTERVAL_ERROR.into());
    }
    let target_local = to_absolute - layer.start_time;
    if !(0.0..=layer.duration).contains(&target_local) {
        return Err(INTERVAL_ERROR.into());
    }
    let has_key = property_keys(layer, property).is_some_and(|keys| {
        keys.iter()
            .any(|key| (key.time_secs - from_source).abs() <= f32::EPSILON)
    });
    if !has_key {
        return Err("Selected keyframe is no longer available".into());
    }
    let to_source = layer.time_remap.source_time(target_local, layer.duration);
    let shown = keyframe_display_time(layer, to_source)
        .filter(|shown| (shown - to_absolute).abs() <= KEYFRAME_TIME_TOLERANCE_SECS)
        .ok_or_else(|| {
            format!("Keyframe cannot be shown at {to_absolute:.3}s; choose another time")
        })?;
    if !layer.move_keyframe(property, from_source, to_source) {
        return Err("Keyframe could not be moved".into());
    }
    Ok(SelectedKeyframe {
        property: property.to_string(),
        source_secs: to_source,
        time_secs: shown,
    })
}

fn layer_timing(doc: &CompositionDocument) -> (Vec<f32>, Vec<f32>) {
    doc.layers
        .iter()
        .map(|layer| {
            let start = if layer.start_time.is_finite() {
                layer.start_time.max(0.0)
            } else {
                0.0
            };
            let duration = if layer.duration.is_finite() {
                layer.duration.max(0.0)
            } else {
                0.0
            };
            (start, duration)
        })
        .unzip()
}

fn apply_motion_at(
    app: &MotionApp,
    doc: &CompositionDocument,
    time_secs: f32,
    frame: u64,
) -> Result<(), String> {
    let duration = document_duration_secs(doc);
    let time_secs = if time_secs.is_finite() {
        time_secs.clamp(0.0, duration)
    } else {
        0.0
    };
    let projection = project_motion_frame(doc, time_secs);
    let frame_image = stage_frame_image(&projection)?;
    let (layer_starts, layer_durations) = layer_timing(doc);
    let layer_visible: Vec<bool> = projection
        .layers
        .iter()
        .map(|layer| layer.visible)
        .collect();
    let fps = if doc.frame_rate.is_finite() && doc.frame_rate > 0.0 {
        doc.frame_rate
    } else {
        60.0
    };
    app.set_comp_name(doc.name.as_str().into());
    app.set_frame_image(frame_image);
    app.set_composition_width(projection.width as f32);
    app.set_composition_height(projection.height as f32);
    app.set_timecode_text(SharedString::from(format!(
        "{} fps • {:.0}s",
        fps, duration
    )));
    app.set_timecode_display(format_timecode(frame, fps as f64).into());
    app.set_layer_start_secs(ModelRc::new(VecModel::from(layer_starts)));
    app.set_layer_duration_secs(ModelRc::new(VecModel::from(layer_durations)));
    app.set_layer_visible(ModelRc::new(VecModel::from(layer_visible)));
    app.set_frame_rate(fps);
    let layer_labels: Vec<SharedString> = projection
        .layers
        .iter()
        .map(|layer| SharedString::from(layer.name.clone()))
        .collect();
    let layer_types: Vec<SharedString> = projection
        .layers
        .iter()
        .map(|layer| SharedString::from(layer.layer_type.clone()))
        .collect();
    app.set_layer_labels(ModelRc::new(VecModel::from(layer_labels)));
    app.set_layer_types(ModelRc::new(VecModel::from(layer_types)));
    let selected = projection
        .layers
        .get(doc.active_layer_index)
        .map(|layer| layer.name.as_str())
        .unwrap_or("No layer selected");
    app.set_active_layer_index(doc.active_layer_index as i32);
    app.set_active_layer_context(active_layer_context(doc).into());
    if let Some(layer) = projection.layers.get(doc.active_layer_index) {
        app.set_pos_x(layer.x);
        app.set_pos_y(layer.y);
        app.set_scale_val(layer.scale * 100.0);
        app.set_rotation_val(layer.rotation);
        app.set_opacity_val(layer.opacity * 100.0);
    } else {
        app.set_pos_x(projection.width as f32 / 2.0);
        app.set_pos_y(projection.height as f32 / 2.0);
        app.set_scale_val(100.0);
        app.set_rotation_val(0.0);
        app.set_opacity_val(100.0);
    }
    procedural_controls::sync_to_app(app, doc);
    let markers = selected_layer_keyframe_markers(doc);
    app.set_active_layer_keyframes(ModelRc::new(VecModel::from(
        markers.iter().map(|(time, _)| *time).collect::<Vec<_>>(),
    )));
    app.set_active_keyframe_properties(ModelRc::new(VecModel::from(
        markers
            .iter()
            .map(|(_, property)| SharedString::from(property.as_str()))
            .collect::<Vec<_>>(),
    )));
    app.set_duration_secs(duration);
    app.set_current_time_secs(projection.time_secs);
    app.set_status_left(SharedString::from(format!(
        "{} motion layers • Selected: {selected}",
        doc.len()
    )));
    app.set_status_right("Offline".into());
    Ok(())
}

fn apply_motion(app: &MotionApp, doc: &CompositionDocument) -> Result<(), String> {
    apply_motion_at(app, doc, 0.0, 0)
}

fn apply_theme(app: &MotionApp, theme: &str) {
    Theme::get(app).set_active_theme(SharedString::from(theme));
}

fn rebuild_palette(app: &MotionApp, query: &str) {
    let query_lower = query.trim().to_lowercase();
    let items: Vec<CommandPaletteItem> = master_palette(app)
        .into_iter()
        .filter(|c| {
            query_lower.is_empty()
                || c.label.to_lowercase().contains(&query_lower)
                || c.id.to_lowercase().contains(&query_lower)
        })
        .map(|c| CommandPaletteItem {
            id: c.id.into(),
            label: c.label.into(),
            shortcut: c.shortcut.into(),
            enabled: true,
        })
        .collect();
    app.set_palette_commands(Rc::new(VecModel::from(items)).into());
    let count = app.get_palette_commands().row_count() as i32;
    let selected = app.get_palette_selected();
    if selected >= count && count > 0 {
        app.set_palette_selected(count - 1);
    } else if count == 0 {
        app.set_palette_selected(0);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ResponsiveToolbarState {
    icon_only: bool,
    overflow: bool,
    labeled: bool,
    inspector_action_labeled: bool,
}

fn responsive_toolbar_state(app: &MotionApp, width: u32) -> ResponsiveToolbarState {
    let policy = ResponsivePolicy::get(app);
    let width = width as f32;
    ResponsiveToolbarState {
        icon_only: width < policy.get_priority_1_icon_only_below(),
        // Low-priority commands move to overflow on the separate priority-2 contract value.
        overflow: width < policy.get_priority_2_overflow_below(),
        labeled: width >= policy.get_priority_1_icon_only_below(),
        inspector_action_labeled: width < policy.get_priority_1_icon_only_below(),
    }
}

#[cfg(test)]
fn compact_layout_for_width(app: &MotionApp, width: u32) -> bool {
    responsive_toolbar_state(app, width).icon_only
}

fn configure_responsive_layout(app: &MotionApp, width: u32) {
    let state = responsive_toolbar_state(app, width);
    app.set_compact_layout(state.icon_only);
    app.set_icon_only_toolbar(state.icon_only);
    app.set_overflow_toolbar(state.overflow);
    app.set_labeled_toolbar(state.labeled);
    app.set_inspector_action_labeled(state.inspector_action_labeled);
}

fn configure_direction(app: &MotionApp, rtl: bool) {
    app.set_rtl(rtl);
}

fn wire_responsive_layout(app: &MotionApp) {
    let app_ref = app.as_weak();
    app.on_window_resized(move |width| {
        if let Some(app) = app_ref.upgrade() {
            configure_responsive_layout(&app, width.max(0.0) as u32);
        }
    });
}

fn render_headless(args: &Args, out: &str) -> Result<(), String> {
    set_platform();
    let app = MotionApp::new().map_err(|e| e.to_string())?;
    configure_direction(&app, args.rtl);
    configure_responsive_layout(&app, args.size.0);
    apply_theme(&app, &args.theme);
    let doc = initial_motion(args)?;
    apply_motion(&app, &doc)?;
    if args.palette {
        app.set_palette_query(SharedString::from("ex"));
        rebuild_palette(&app, "ex");
        app.set_palette_selected(1);
        app.set_palette_open(true);
    }
    let (w, h) = args.size;
    let img = snapshot_component(&app, w as f32, h as f32, 1.0).map_err(|e| e.to_string())?;
    loom_test_support::png::save_png(Path::new(out), &img).map_err(|e| e.to_string())?;
    Ok(())
}

#[derive(Default)]
struct MotionHistory {
    undo: Vec<CompositionDocument>,
    redo: Vec<CompositionDocument>,
    coalescing_key: Option<String>,
}

impl MotionHistory {
    fn checkpoint(&mut self, current: &CompositionDocument, key: impl Into<String>) {
        let key = key.into();
        if self.coalescing_key.as_deref() != Some(key.as_str()) {
            self.undo.push(current.clone());
            if self.undo.len() > HISTORY_LIMIT {
                self.undo.remove(0);
            }
        }
        self.redo.clear();
        self.coalescing_key = Some(key);
    }

    fn break_coalescing(&mut self) {
        self.coalescing_key = None;
    }

    fn undo(&mut self, current: &mut CompositionDocument) -> bool {
        let Some(previous) = self.undo.pop() else {
            return false;
        };
        self.redo.push(current.clone());
        *current = previous;
        self.break_coalescing();
        true
    }

    fn redo(&mut self, current: &mut CompositionDocument) -> bool {
        let Some(next) = self.redo.pop() else {
            return false;
        };
        self.undo.push(current.clone());
        *current = next;
        self.break_coalescing();
        true
    }
}

struct GuiState {
    current: RefCell<CompositionDocument>,
    /// Last loaded/saved document; the composition is dirty when it differs.
    saved: RefCell<CompositionDocument>,
    clock: RefCell<CompositionClock>,
    history: RefCell<MotionHistory>,
    selected_keyframe: RefCell<Option<SelectedKeyframe>>,
    transform_gesture_active: RefCell<bool>,
    transform_gesture_checkpointed: RefCell<bool>,
    save_path: RefCell<Option<PathBuf>>,
    dialogs: Rc<dyn FileDialogService>,
    composition_filter: FileFilter,
    svg_filter: FileFilter,
    png_filter: FileFilter,
    mp4_filter: FileFilter,
    wav_filter: FileFilter,
}

/// A stored key, identified by its source time rather than its remapped
/// marker time, which can move, be shared, or be absent after remap edits.
/// `time_secs` is the marker time it currently displays at.
#[derive(Debug, Clone, PartialEq)]
struct SelectedKeyframe {
    property: String,
    source_secs: f32,
    time_secs: f32,
}

/// Tolerance for a marker time matching a requested keyframe time.
const KEYFRAME_TIME_TOLERANCE_SECS: f32 = 1e-4;

impl GuiState {
    fn is_dirty(&self) -> bool {
        *self.current.borrow() != *self.saved.borrow()
    }

    fn checkpoint(&self, key: impl Into<String>) {
        let current = self.current.borrow();
        self.history.borrow_mut().checkpoint(&current, key);
    }

    fn record_recovery(&self) -> Result<(), String> {
        let current = self.current.borrow();
        let bytes = save_motion(&current)?;
        record_snapshot_recovery("motion state", bytes)
    }

    fn replace(&self, document: CompositionDocument) -> Result<(), String> {
        *self.saved.borrow_mut() = document.clone();
        *self.current.borrow_mut() = document;
        *self.clock.borrow_mut() = clock_for_document(&self.current.borrow());
        *self.history.borrow_mut() = MotionHistory::default();
        *self.selected_keyframe.borrow_mut() = None;
        *self.transform_gesture_active.borrow_mut() = false;
        *self.transform_gesture_checkpointed.borrow_mut() = false;
        self.record_recovery()
    }
}

/// Applies a timing edit only after a cloned document proves the move is
/// valid. The history checkpoint is recorded against the untouched current
/// document, after validation/mutation on the clone, so rejected edits cannot
/// leave an undo entry behind.
fn apply_keyframe_time_edit(
    state: &GuiState,
    selected: &SelectedKeyframe,
    property: &str,
    new_time: f32,
) -> Result<SelectedKeyframe, String> {
    if selected.property != property || !new_time.is_finite() {
        return Err("Keyframe timing edit is invalid".into());
    }
    let (updated, moved) = {
        let current = state.current.borrow();
        let target = new_time.clamp(0.0, document_duration_secs(&current));
        if refresh_selected_keyframe(&current, selected).is_none() {
            return Err("Selected keyframe is no longer available".into());
        }
        let mut updated = current.clone();
        let moved = move_stored_keyframe(
            &mut updated,
            selected.property.as_str(),
            selected.source_secs,
            target,
        )?;
        (updated, moved)
    };

    state.checkpoint(format!(
        "keyframe-time:{}:{}",
        state.current.borrow().active_layer_index,
        selected.property
    ));
    *state.current.borrow_mut() = updated;
    Ok(moved)
}

/// Applies a transform edit through a validated document clone. History is
/// checkpointed only after the clone accepts the edit, which keeps rejected
/// layer-interval edits out of undo while still coalescing one pointer drag.
fn apply_transform_edit(
    state: &GuiState,
    frame: u64,
    property: &str,
    value: f32,
) -> Result<String, String> {
    if !value.is_finite() || !matches!(property, "x" | "y" | "scale" | "rotation" | "opacity") {
        return Err("Transform value must be finite".into());
    }
    let active = state.current.borrow().active_layer_index;
    let (updated, layer_name) = {
        let current = state.current.borrow();
        let mut updated = current.clone();
        if !edit_transform_at_frame(&mut updated, frame, property, value) {
            return Err("Transform edit must fall inside the selected layer interval".into());
        }
        let layer_name = updated
            .layers
            .get(active)
            .map(|layer| layer.name.clone())
            .unwrap_or_else(|| "Layer".to_string());
        (updated, layer_name)
    };

    let gesture_active = *state.transform_gesture_active.borrow();
    let needs_checkpoint = !gesture_active || !*state.transform_gesture_checkpointed.borrow();
    if needs_checkpoint {
        let history_key = if gesture_active {
            format!("transform-gesture:{active}")
        } else {
            format!("transform:{active}:{property}")
        };
        state.checkpoint(history_key);
        if gesture_active {
            *state.transform_gesture_checkpointed.borrow_mut() = true;
        }
    }
    *state.current.borrow_mut() = updated;
    Ok(layer_name)
}

fn report_recovery(app: &MotionApp, state: &GuiState, success: impl Into<String>) {
    let success = success.into();
    match state.record_recovery() {
        Ok(()) => set_status(app, success),
        Err(error) => set_status(app, format!("{success}; recovery snapshot failed: {error}")),
    }
}

/// "name - Loom Motion", with a leading dot while there are unsaved edits.
fn sync_title(app: &MotionApp, state: &GuiState) {
    let name = state.save_path.borrow().as_deref().map_or_else(
        || "Untitled".to_string(),
        |path| {
            path.file_stem()
                .unwrap_or_default()
                .to_string_lossy()
                .into()
        },
    );
    let unsaved = if *state.current.borrow() != *state.saved.borrow() {
        "\u{2022} "
    } else {
        ""
    };
    app.set_window_title(format!("{unsaved}{name} - Loom Motion").into());
}

fn refresh_motion(app: &MotionApp, state: &GuiState) {
    sync_title(app, state);
    let doc = state.current.borrow();
    let clock = state.clock.borrow();
    let time_secs = clock.frame_to_seconds(clock.current_frame) as f32;
    if let Err(error) = apply_motion_at(app, &doc, time_secs, clock.current_frame) {
        set_status(app, format!("Motion stage preview failed: {error}"));
        return;
    }
    let refreshed = state
        .selected_keyframe
        .borrow()
        .as_ref()
        .and_then(|selected| refresh_selected_keyframe(&doc, selected));
    *state.selected_keyframe.borrow_mut() = refreshed;
    let selected = state.selected_keyframe.borrow();
    if let Some(selected) = selected.as_ref() {
        app.set_selected_keyframe_property(selected.property.clone().into());
        app.set_selected_keyframe_time(selected.time_secs);
    } else {
        app.set_selected_keyframe_property("".into());
        app.set_selected_keyframe_time(0.0);
    }
    let history = state.history.borrow();
    app.set_can_undo(!history.undo.is_empty());
    app.set_can_redo(!history.redo.is_empty());
    app.set_is_playing(clock.is_playing);
    app.set_is_looping(clock.loop_playback);
    app.set_duration_secs(document_duration_secs(&doc));
    app.set_current_time_secs(time_secs);
}

fn set_status(app: &MotionApp, value: impl Into<SharedString>) {
    app.set_status_left(value.into());
}

/// Puts the shared keyframe time back to the authoritative value after a
/// rejected edit. The inspector and timeline write their draft into that
/// two-way property before the document is checked.
fn restore_rejected_keyframe_time(app: &MotionApp, selected: &SelectedKeyframe, error: &str) {
    app.set_selected_keyframe_time(selected.time_secs);
    set_status(app, error);
}

/// Identifies the active layer for inspector drafts. Same-named layers differ
/// by index and document id, so a draft never follows a different layer.
fn active_layer_context(doc: &CompositionDocument) -> String {
    doc.layers
        .get(doc.active_layer_index)
        .map(|layer| format!("{}:{}", doc.active_layer_index, layer.id))
        .unwrap_or_default()
}

fn initial_directory(path: Option<&Path>) -> Option<PathBuf> {
    path.and_then(Path::parent)
        .filter(|parent| !parent.as_os_str().is_empty())
        .map(Path::to_path_buf)
}

fn open_request(state: &GuiState) -> OpenFileRequest {
    OpenFileRequest {
        title: "Open Loom Motion Composition".into(),
        initial_directory: initial_directory(state.save_path.borrow().as_deref()),
        suggested_name: None,
        filters: vec![state.composition_filter.clone()],
    }
}

fn save_request(state: &GuiState) -> SaveFileRequest {
    let path = state.save_path.borrow().clone();
    let suggested_name = path
        .as_deref()
        .and_then(Path::file_name)
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| SAVE_FILENAME.to_string());
    SaveFileRequest {
        title: "Save Loom Motion Composition".into(),
        initial_directory: initial_directory(path.as_deref()),
        suggested_name: Some(suggested_name),
        filters: vec![state.composition_filter.clone()],
    }
}

fn export_request(state: &GuiState) -> SaveFileRequest {
    SaveFileRequest {
        title: "Export Loom Motion SVG Frame".into(),
        initial_directory: initial_directory(state.save_path.borrow().as_deref()),
        suggested_name: Some(EXPORT_FILENAME.to_string()),
        filters: vec![state.svg_filter.clone()],
    }
}

/// The sequence dialog picks the first frame's path; its parent directory is
/// the sequence output directory (`frame_0001.png`, `frame_0002.png`, ...).
fn png_sequence_request(state: &GuiState) -> SaveFileRequest {
    SaveFileRequest {
        title: "Export Loom Motion PNG Sequence".into(),
        initial_directory: initial_directory(state.save_path.borrow().as_deref()),
        suggested_name: Some(sequence_export::sequence_frame_filename(1)),
        filters: vec![state.png_filter.clone()],
    }
}

fn selected_motion_to_open(
    state: &GuiState,
) -> Result<Option<(PathBuf, CompositionDocument)>, String> {
    let path = state
        .dialogs
        .open_file(&open_request(state))
        .map_err(|error| error.to_string())?;
    let Some(path) = path else {
        return Ok(None);
    };
    let document = load_motion_path(&path)?;
    Ok(Some((path, document)))
}

fn persist_current_motion(
    state: &GuiState,
    force_picker: bool,
) -> Result<Option<(PathBuf, Vec<u8>)>, String> {
    let current_path = (!force_picker)
        .then(|| state.save_path.borrow().clone())
        .flatten();
    let path = match current_path {
        Some(path) => Some(path),
        None => state
            .dialogs
            .save_file(&save_request(state))
            .map_err(|error| error.to_string())?,
    };
    let Some(path) = path else {
        return Ok(None);
    };

    let bytes = save_motion(&state.current.borrow())?;
    // Durably capture the exact bytes before touching the user-selected file.
    // A later file-system failure can therefore be recovered without losing
    // the edit, while a checkpoint failure never reports a successful save.
    checkpoint_snapshot_recovery(bytes.clone())
        .map_err(|error| format!("recovery checkpoint failed before save: {error}"))?;
    loom_storage::atomic_write(&path, &bytes)
        .map_err(|error| format!("failed to atomic write '{}': {error}", path.display()))?;
    *state.save_path.borrow_mut() = Some(path.clone());
    *state.saved.borrow_mut() = state.current.borrow().clone();
    Ok(Some((path, bytes)))
}

fn save_current_motion(
    app: &MotionApp,
    state: &GuiState,
    force_picker: bool,
) -> Result<bool, String> {
    let Some((path, _bytes)) = persist_current_motion(state, force_picker)? else {
        set_status(app, "Save cancelled");
        return Ok(false);
    };

    sync_title(app, state);
    set_status(app, format!("Saved {}", path.display()));
    Ok(true)
}

fn main() -> Result<(), String> {
    let args = parse_args()?;
    if let Some(out) = &args.screenshot {
        return render_headless(&args, out);
    }
    if args.smoke {
        let out =
            std::env::temp_dir().join(format!("loom-motion-smoke-{}.png", std::process::id()));
        let out = out.to_string_lossy().into_owned();
        return render_headless(&args, &out);
    }
    if let Some(out_dir) = &args.journey {
        return run_journey(&args, out_dir);
    }

    loom_desktop::macos_menu::init_backend_without_default_menu()?;
    let app = MotionApp::new().map_err(|e| e.to_string())?;
    #[cfg(target_os = "windows")]
    window_chrome::apply(&app, loom_desktop::window_frame::WindowFrame::Loom);
    configure_direction(&app, args.rtl);
    configure_responsive_layout(&app, args.size.0);
    apply_theme(&app, &args.theme);
    app.window()
        .set_size(PhysicalSize::new(args.size.0, args.size.1));
    wire_responsive_layout(&app);

    let recovered = initialize_snapshot_recovery()?;
    let initial = if args.open.is_some() {
        initial_motion(&args)?
    } else if let Some(bytes) = recovered.as_deref() {
        load_motion(bytes).map_err(|error| {
            format!(
                "startup recovery is present but could not be opened; save or remove the recovery data and retry: {error}"
            )
        })?
    } else {
        initial_motion(&args)?
    };
    let initial_clock = clock_for_document(&initial);
    let state = Rc::new(GuiState {
        saved: RefCell::new(initial.clone()),
        current: RefCell::new(initial),
        clock: RefCell::new(initial_clock),
        history: RefCell::new(MotionHistory::default()),
        selected_keyframe: RefCell::new(None),
        transform_gesture_active: RefCell::new(false),
        transform_gesture_checkpointed: RefCell::new(false),
        save_path: RefCell::new(args.open.as_ref().map(PathBuf::from)),
        dialogs: Rc::new(NativeFileDialogs),
        composition_filter: FileFilter::new("Loom Motion composition", ["loommotion"])
            .map_err(|error| error.to_string())?,
        svg_filter: FileFilter::new("SVG image", ["svg"]).map_err(|error| error.to_string())?,
        png_filter: FileFilter::new("PNG image", ["png"]).map_err(|error| error.to_string())?,
        mp4_filter: FileFilter::new("MP4 video", ["mp4"]).map_err(|error| error.to_string())?,
        wav_filter: FileFilter::new("WAV audio", ["wav"]).map_err(|error| error.to_string())?,
    });

    let startup_recovery_error = state.record_recovery().err();

    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.on_new_comp(move || {
            if let Some(app) = app_ref.upgrade() {
                let recovery_error = state.replace(empty_motion()).err();
                *state.save_path.borrow_mut() = None;
                refresh_motion(&app, &state);
                if let Some(error) = recovery_error {
                    set_status(
                        &app,
                        format!("New composition created, but recovery failed: {error}"),
                    );
                } else {
                    set_status(&app, "Created a new untitled composition");
                }
            }
        });
    }

    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.on_open_comp(move || {
            if let Some(app) = app_ref.upgrade() {
                match selected_motion_to_open(&state) {
                    Ok(Some((path, document))) => {
                        let recovery_error = state.replace(document).err();
                        *state.save_path.borrow_mut() = Some(path.clone());
                        refresh_motion(&app, &state);
                        if let Some(error) = recovery_error {
                            set_status(
                                &app,
                                format!(
                                    "Opened {}, but recovery snapshot failed: {error}",
                                    path.display()
                                ),
                            );
                        } else {
                            set_status(&app, format!("Opened {}", path.display()));
                        }
                    }
                    Ok(None) => set_status(&app, "Open cancelled"),
                    Err(error) => set_status(&app, format!("Open failed: {error}")),
                }
            }
        });
    }

    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.on_add_layer(move || {
            if let Some(app) = app_ref.upgrade() {
                state.checkpoint("add-layer");
                let mut current = state.current.borrow_mut();
                let count = current.len() + 1;
                let mut layer = MotionLayer::new(
                    format!("layer-{count}"),
                    format!("Motion Layer {count}"),
                    "VectorShape",
                );
                layer.add_keyframe("x", 0.0, 960.0);
                layer.add_keyframe("y", 0.0, 540.0);
                layer.add_keyframe("scale", 0.0, 1.0);
                layer.add_keyframe("rotation", 0.0, 0.0);
                layer.add_keyframe("opacity", 0.0, 1.0);
                current.add_layer(layer);
                current.active_layer_index = current.layers.len().saturating_sub(1);
                drop(current);
                refresh_motion(&app, &state);
                report_recovery(&app, &state, "Layer added");
            }
        });
    }

    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.on_select_layer(move |index| {
            if let Some(app) = app_ref.upgrade() {
                if index < 0 {
                    return;
                }
                let mut current = state.current.borrow_mut();
                if current.select_layer(index as usize) {
                    state.history.borrow_mut().break_coalescing();
                    *state.selected_keyframe.borrow_mut() = None;
                    drop(current);
                    refresh_motion(&app, &state);
                }
            }
        });
    }

    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.on_play_pause(move || {
            if let Some(app) = app_ref.upgrade() {
                let playing = state.clock.borrow_mut().toggle_playing();
                let msg = if playing {
                    "Playing motion preview..."
                } else {
                    "Paused playback"
                };
                refresh_motion(&app, &state);
                app.set_status_left(SharedString::from(msg));
            }
        });
    }

    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.on_step_back(move || {
            if let Some(app) = app_ref.upgrade() {
                state.clock.borrow_mut().step_backward();
                refresh_motion(&app, &state);
                app.set_status_left(SharedString::from("Stepped back 1 frame"));
            }
        });
    }

    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.on_step_forward(move || {
            if let Some(app) = app_ref.upgrade() {
                state.clock.borrow_mut().step_forward();
                refresh_motion(&app, &state);
                app.set_status_left(SharedString::from("Stepped forward 1 frame"));
            }
        });
    }

    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.on_toggle_loop(move || {
            if let Some(app) = app_ref.upgrade() {
                let looping = state.clock.borrow_mut().toggle_loop_playback();
                refresh_motion(&app, &state);
                app.set_status_left(SharedString::from(format!("Loop mode: {looping}")));
            }
        });
    }

    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.on_scrub_time(move |time_secs| {
            if let Some(app) = app_ref.upgrade() {
                // Scrubbing changes transport only; it must not merge with or
                // create an editing history entry.
                state.history.borrow_mut().break_coalescing();
                state.clock.borrow_mut().seek_seconds(time_secs as f64);
                refresh_motion(&app, &state);
            }
        });
    }

    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.on_select_keyframe(move |time_secs, property| {
            if let Some(app) = app_ref.upgrade() {
                let property = property.to_string();
                let source = source_key_at_marker(&state.current.borrow(), &property, time_secs);
                let Some(source_secs) = source else {
                    set_status(&app, "Keyframe is no longer available at that time");
                    return;
                };
                *state.selected_keyframe.borrow_mut() = Some(SelectedKeyframe {
                    property,
                    source_secs,
                    time_secs,
                });
                state.history.borrow_mut().break_coalescing();
                state.clock.borrow_mut().seek_seconds(time_secs as f64);
                refresh_motion(&app, &state);
                set_status(&app, format!("Selected keyframe at {time_secs:.3}s"));
            }
        });
    }

    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.on_edit_keyframe_time(move |property, new_time| {
            if let Some(app) = app_ref.upgrade() {
                let Some(selected) = state.selected_keyframe.borrow().clone() else {
                    set_status(&app, "Select a keyframe before editing its time");
                    return;
                };
                match apply_keyframe_time_edit(&state, &selected, property.as_str(), new_time) {
                    Ok(moved) => {
                        let target = moved.time_secs;
                        *state.selected_keyframe.borrow_mut() = Some(moved);
                        state.clock.borrow_mut().seek_seconds(target as f64);
                        refresh_motion(&app, &state);
                        report_recovery(&app, &state, format!("Moved keyframe to {target:.3}s"));
                    }
                    Err(error) => restore_rejected_keyframe_time(&app, &selected, &error),
                }
            }
        });
    }

    {
        let state = state.clone();
        app.on_transform_begin(move || {
            *state.transform_gesture_active.borrow_mut() = true;
            *state.transform_gesture_checkpointed.borrow_mut() = false;
            state.history.borrow_mut().break_coalescing();
        });
    }

    {
        let state = state.clone();
        app.on_transform_end(move || {
            *state.transform_gesture_active.borrow_mut() = false;
            *state.transform_gesture_checkpointed.borrow_mut() = false;
            state.history.borrow_mut().break_coalescing();
        });
    }

    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.on_transform_changed(move |prop, val| {
            if let Some(app) = app_ref.upgrade() {
                let property = match prop.as_str() {
                    "pos-x" => "x",
                    "pos-y" => "y",
                    "scale" => "scale",
                    "rotation" => "rotation",
                    "opacity" => "opacity",
                    _ => {
                        app.set_status_left(SharedString::from(format!(
                            "Unsupported transform property: {prop}"
                        )));
                        return;
                    }
                };
                let stored_value = match property {
                    "scale" | "opacity" => val / 100.0,
                    _ => val,
                };
                let frame = state.clock.borrow().current_frame;
                match apply_transform_edit(&state, frame, property, stored_value) {
                    Ok(layer_name) => {
                        refresh_motion(&app, &state);
                        report_recovery(
                            &app,
                            &state,
                            format!("Updated {layer_name} {property} to {val:.1}"),
                        );
                    }
                    Err(error) => set_status(&app, error),
                }
            }
        });
    }

    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.on_undo(move || {
            if let Some(app) = app_ref.upgrade() {
                let changed = {
                    let mut current = state.current.borrow_mut();
                    state.history.borrow_mut().undo(&mut current)
                };
                if changed {
                    *state.selected_keyframe.borrow_mut() = None;
                    refresh_motion(&app, &state);
                    report_recovery(&app, &state, "Undid composition edit");
                }
            }
        });
    }

    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.on_redo(move || {
            if let Some(app) = app_ref.upgrade() {
                let changed = {
                    let mut current = state.current.borrow_mut();
                    state.history.borrow_mut().redo(&mut current)
                };
                if changed {
                    *state.selected_keyframe.borrow_mut() = None;
                    refresh_motion(&app, &state);
                    report_recovery(&app, &state, "Redid composition edit");
                }
            }
        });
    }

    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.on_export_frame(move || {
            if let Some(app) = app_ref.upgrade() {
                match state.dialogs.save_file(&export_request(&state)) {
                    Ok(Some(path)) => {
                        let clock_time = state.clock.borrow().current_time_seconds() as f32;
                        match write_svg_frame(&state.current.borrow(), &path, clock_time) {
                            Ok(()) => set_status(&app, format!("Exported {}", path.display())),
                            Err(error) => {
                                set_status(&app, format!("SVG frame export failed: {error}"))
                            }
                        }
                    }
                    Ok(None) => set_status(&app, "Export cancelled"),
                    Err(error) => set_status(&app, format!("Export dialog failed: {error}")),
                }
            }
        });
    }

    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.on_export_png_sequence(move || {
            if let Some(app) = app_ref.upgrade() {
                match state.dialogs.save_file(&png_sequence_request(&state)) {
                    Ok(Some(path)) => {
                        let directory = path
                            .parent()
                            .filter(|parent| !parent.as_os_str().is_empty())
                            .map(Path::to_path_buf)
                            .unwrap_or_else(|| PathBuf::from("."));
                        let doc = state.current.borrow().clone();
                        let weak = app.as_weak();
                        let mut progress = |written: usize, total: usize| {
                            if let Some(app) = weak.upgrade() {
                                set_status(
                                    &app,
                                    format!("Exporting PNG sequence: {written}/{total} frames"),
                                );
                            }
                        };
                        match sequence_export::write_png_sequence(&doc, &directory, &mut progress) {
                            Ok(report) => set_status(
                                &app,
                                format!(
                                    "Exported {} PNG frames to {}",
                                    report.frames_written,
                                    report.directory.display()
                                ),
                            ),
                            Err(error) => {
                                set_status(&app, format!("PNG sequence export failed: {error}"))
                            }
                        }
                    }
                    Ok(None) => set_status(&app, "PNG sequence export cancelled"),
                    Err(error) => set_status(&app, format!("Export dialog failed: {error}")),
                }
            }
        });
    }

    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.on_export_video(move || {
            if let Some(app) = app_ref.upgrade() {
                video_export::run_export_video_dialog(&app, &state);
            }
        });
    }

    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.on_generate_audio_keyframes(move || {
            if let Some(app) = app_ref.upgrade() {
                audio_keyframes::run_generate_audio_keyframes_dialog(&app, &state);
            }
        });
    }

    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.on_save_comp(move || {
            if let Some(app) = app_ref.upgrade() {
                if let Err(error) = save_current_motion(&app, &state, false) {
                    set_status(&app, format!("Save failed: {error}"));
                }
            }
        });
    }

    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.on_save_as_comp(move || {
            if let Some(app) = app_ref.upgrade() {
                if let Err(error) = save_current_motion(&app, &state, true) {
                    set_status(&app, format!("Save As failed: {error}"));
                }
            }
        });
    }

    let mut menu_bar = menus::standard_menu_bar();
    // Duplicate/Delete Layer have no wired callback yet, so they stay
    // disabled instead of appearing as working commands.
    menu_bar.disable_items_except(menus::SUPPORTED_COMMANDS.iter().copied());
    let menu_service = std::sync::Arc::new(NativeMenuBar::new());
    let _ = menu_service.install_menu_bar(&menu_bar);
    app.set_local_menu_visible(!cfg!(target_os = "macos"));
    {
        let weak = app.as_weak();
        let service = menu_service.clone();
        let sink: MenuActionSink = std::sync::Arc::new(move |action: CommandAction| {
            let id = action.id;
            let service = service.clone();
            weak.upgrade_in_event_loop(move |app| {
                if !menus::dispatch_motion_command(&app, &id) {
                    set_status(&app, format!("Unsupported menu command: {id}"));
                }
                menus::sync_motion_menu_state(&app, &service);
            })
            .map_err(|error| {
                DesktopError::InvalidRequest(format!(
                    "failed to schedule Motion menu command: {error}"
                ))
            })
        });
        let _ = menu_service.register_action_sink(sink);
    }
    crate::menus::wire_action(&app, menu_service.clone());
    menus::sync_motion_menu_state(&app, &menu_service);
    menus::wire_close_guard(&app, &state);

    wire_palette(&app);
    procedural_controls::wire_procedural_callbacks(&app, &state);

    let timer = slint::Timer::default();
    {
        let app_ref = app.as_weak();
        let state = state.clone();
        let mut last_tick = Instant::now();
        timer.start(
            slint::TimerMode::Repeated,
            std::time::Duration::from_millis(16),
            move || {
                let now = Instant::now();
                let dt = now.duration_since(last_tick).as_secs_f64();
                last_tick = now;
                if let Some(app) = app_ref.upgrade() {
                    let mut clock = state.clock.borrow_mut();
                    if clock.is_playing {
                        clock.advance_seconds(dt);
                        drop(clock);
                        refresh_motion(&app, &state);
                    }
                }
            },
        );
    }

    refresh_motion(&app, &state);
    if let Some(error) = startup_recovery_error {
        set_status(
            &app,
            format!("Startup recovery snapshot failed; edits may not survive a crash: {error}"),
        );
    }
    if args.palette {
        app.set_palette_query(SharedString::from("ex"));
        rebuild_palette(&app, "ex");
        app.set_palette_selected(1);
        app.set_palette_open(true);
    }
    app.show().map_err(|e| e.to_string())?;
    slint::run_event_loop().map_err(|e| e.to_string())?;
    Ok(())
}

/// Connect the command-palette callbacks. Invocation dispatches through the
/// same application callbacks as the toolbar, so palette and toolbar behave
/// identically, and the query model stays in Rust for testability.
fn wire_palette(app: &MotionApp) {
    {
        let app_ref = app.as_weak();
        app.on_palette_query_changed(move |query| {
            if let Some(app) = app_ref.upgrade() {
                rebuild_palette(&app, query.as_str());
                app.set_palette_selected(0);
            }
        });
    }
    {
        let app_ref = app.as_weak();
        app.on_palette_move(move |delta| {
            if let Some(app) = app_ref.upgrade() {
                let count = app.get_palette_commands().row_count() as i32;
                if count == 0 {
                    return;
                }
                let next = (app.get_palette_selected() + delta).clamp(0, count - 1);
                app.set_palette_selected(next);
            }
        });
    }
    {
        let app_ref = app.as_weak();
        app.on_palette_key_text(move |text| {
            if let Some(app) = app_ref.upgrade() {
                let mut query = app.get_palette_query().to_string();
                query.push_str(text.as_str());
                let query = SharedString::from(query.as_str());
                app.set_palette_query(query.clone());
                rebuild_palette(&app, query.as_str());
                app.set_palette_selected(0);
            }
        });
    }
    {
        let app_ref = app.as_weak();
        app.on_palette_backspace(move || {
            if let Some(app) = app_ref.upgrade() {
                let mut query = app.get_palette_query().to_string();
                query.pop();
                let query = SharedString::from(query.as_str());
                app.set_palette_query(query.clone());
                rebuild_palette(&app, query.as_str());
                app.set_palette_selected(0);
            }
        });
    }
    {
        let app_ref = app.as_weak();
        app.on_palette_close(move || {
            if let Some(app) = app_ref.upgrade() {
                app.set_palette_open(false);
            }
        });
    }
    {
        let app_ref = app.as_weak();
        app.on_palette_invoked(move |index| {
            if let Some(app) = app_ref.upgrade() {
                let command = master_palette(&app)
                    .into_iter()
                    .filter(|c| match c.action {
                        PaletteAction::Undo => app.get_can_undo(),
                        PaletteAction::Redo => app.get_can_redo(),
                        _ => true,
                    })
                    .filter(|c| {
                        let q = app.get_palette_query().trim().to_lowercase();
                        q.is_empty()
                            || c.label.to_lowercase().contains(&q)
                            || c.id.to_lowercase().contains(&q)
                    })
                    .nth(index as usize);
                if let Some(command) = command {
                    app.set_palette_open(false);
                    match command.action {
                        PaletteAction::NewComp => app.invoke_new_comp(),
                        PaletteAction::OpenComp => app.invoke_open_comp(),
                        PaletteAction::SaveComp => app.invoke_save_comp(),
                        PaletteAction::SaveAsComp => app.invoke_save_as_comp(),
                        PaletteAction::Undo => app.invoke_undo(),
                        PaletteAction::Redo => app.invoke_redo(),
                        PaletteAction::ExportFrame => app.invoke_export_frame(),
                        PaletteAction::ExportPngSequence => app.invoke_export_png_sequence(),
                        PaletteAction::ExportVideo => app.invoke_export_video(),
                        PaletteAction::GenerateAudioKeyframes => {
                            app.invoke_generate_audio_keyframes()
                        }
                        PaletteAction::AddLayer => app.invoke_add_layer(),
                        PaletteAction::AddParticleEmitter => app.invoke_add_particle_emitter(),
                        PaletteAction::PlayPause => app.invoke_play_pause(),
                        PaletteAction::StepBack => app.invoke_step_back(),
                        PaletteAction::StepForward => app.invoke_step_forward(),
                        PaletteAction::ToggleLoop => app.invoke_toggle_loop(),
                        PaletteAction::Zoom => {
                            let zoom = app.get_zoom_value();
                            app.set_zoom_value(if zoom >= 150.0 { 100.0 } else { zoom + 25.0 });
                        }
                    }
                }
            }
        });
    }
}

#[cfg(test)]
mod desktop_tests;

#[cfg(test)]
mod audit_tests;
#[cfg(test)]
mod canvas_field_tests;
