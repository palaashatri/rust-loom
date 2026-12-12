//! Inspector wiring for wiggle, handheld-camera, and shutter settings.
//!
//! Wiggle is a per-layer behavior applied inside core sampling
//! (`MotionLayer::sample`), handheld is a composition stage offset applied
//! inside `CompositionDocument::frame_at`, and shutter accumulation runs
//! in the PNG-sequence rasterizer. This module only owns the validated
//! edits (clone, mutate, checkpoint, swap) and the inspector
//! synchronization, following the transform-edit pattern in the app root.

use std::rc::Rc;

use loom_motion_core::{
    CompositionDocument, LayerEmitterSettings, LayerTimeRemapSettings, MotionLayer, TimeRemapMode,
    WiggleDimensions, MAX_PARTICLE_COUNT,
};
use slint::ComponentHandle;

use crate::{refresh_motion, report_recovery, set_status, GuiState, MotionApp};

fn finite_clamped(value: f32, minimum: f32, maximum: f32, property: &str) -> Result<f32, String> {
    if !value.is_finite() {
        return Err(format!("{property} must be finite"));
    }
    Ok(value.clamp(minimum, maximum))
}

fn active_layer_mut(doc: &mut CompositionDocument) -> Result<&mut MotionLayer, String> {
    doc.layers
        .get_mut(doc.active_layer_index)
        .ok_or_else(|| "no active layer".to_string())
}

/// Applies one numeric wiggle edit to the active layer.
pub fn apply_wiggle_edit(
    doc: &mut CompositionDocument,
    property: &str,
    value: f32,
) -> Result<(), String> {
    let layer = active_layer_mut(doc)?;
    match property {
        "wiggle-frequency" => {
            layer.wiggle.frequency_hz = finite_clamped(value, 0.0, 10.0, property)?;
        }
        "wiggle-amplitude" => {
            layer.wiggle.amplitude_px = finite_clamped(value, 0.0, 200.0, property)?;
        }
        _ => return Err(format!("unsupported wiggle property: {property}")),
    }
    Ok(())
}

/// Sets the active layer's wiggle dimensionality (`0` = 1D, `1` = 2D).
pub fn set_wiggle_dimensions(doc: &mut CompositionDocument, index: i32) -> Result<(), String> {
    let dimensions = match index {
        0 => WiggleDimensions::OneD,
        1 => WiggleDimensions::TwoD,
        other => return Err(format!("unsupported wiggle dimensions index: {other}")),
    };
    active_layer_mut(doc)?.wiggle.dimensions = dimensions;
    Ok(())
}

/// Applies a text-committed wiggle seed edit to the active layer,
/// mirroring Photo's grain-seed text field: the `u64` seed range is
/// slider-hostile, so the inspector edits it as decimal text and only
/// whole numbers `>= 0` that fit in `u64` are accepted.
pub fn apply_wiggle_seed(doc: &mut CompositionDocument, text: &str) -> Result<(), String> {
    let seed: u64 = text
        .trim()
        .parse()
        .map_err(|_| format!("wiggle seed must be a whole number >= 0, got {text:?}"))?;
    active_layer_mut(doc)?.wiggle.seed = seed;
    Ok(())
}

/// Applies one numeric handheld edit to the composition.
pub fn apply_handheld_edit(
    doc: &mut CompositionDocument,
    property: &str,
    value: f32,
) -> Result<(), String> {
    match property {
        "handheld-amplitude" => {
            doc.handheld.amplitude_px = finite_clamped(value, 0.0, 50.0, property)?;
        }
        "handheld-frequency" => {
            doc.handheld.frequency_hz = finite_clamped(value, 0.0, 3.0, property)?;
        }
        _ => return Err(format!("unsupported handheld property: {property}")),
    }
    Ok(())
}

/// Applies one numeric shutter edit. The fraction arrives as a percent
/// (`0..100`) matching its slider; the sample count is rounded.
pub fn apply_shutter_edit(
    doc: &mut CompositionDocument,
    property: &str,
    value: f32,
) -> Result<(), String> {
    match property {
        "shutter-fraction" => {
            doc.shutter.fraction = finite_clamped(value, 0.0, 100.0, property)? / 100.0;
        }
        "shutter-samples" => {
            let samples = finite_clamped(value, 1.0, 16.0, property)?;
            doc.shutter.samples = samples.round() as u32;
        }
        _ => return Err(format!("unsupported shutter property: {property}")),
    }
    Ok(())
}

/// Applies one numeric emitter edit to the active layer.
pub fn apply_emitter_edit(
    doc: &mut CompositionDocument,
    property: &str,
    value: f32,
) -> Result<(), String> {
    let layer = active_layer_mut(doc)?;
    match property {
        "emitter-birth-rate" => {
            layer.emitter.birth_rate = finite_clamped(value, 0.0, 600.0, property)?;
        }
        "emitter-lifetime" => {
            layer.emitter.lifetime_secs = finite_clamped(value, 0.0, 5.0, property)?;
        }
        "emitter-gravity" => {
            layer.emitter.gravity_px_per_sec2 = finite_clamped(value, 0.0, 600.0, property)?;
        }
        "emitter-size" => {
            layer.emitter.size_px = finite_clamped(value, 0.0, 40.0, property)?;
        }
        "emitter-spread" => {
            layer.emitter.velocity_spread_degrees = finite_clamped(value, 0.0, 180.0, property)?;
        }
        "emitter-speed" => {
            layer.emitter.speed_px_per_sec = finite_clamped(value, 0.0, 600.0, property)?;
        }
        "emitter-direction" => {
            layer.emitter.direction_degrees = finite_clamped(value, -180.0, 180.0, property)?;
        }
        "emitter-max-particles" => {
            let count = finite_clamped(value, 0.0, MAX_PARTICLE_COUNT as f32, property)?;
            layer.emitter.max_particles = count.round() as u32;
        }
        _ => return Err(format!("unsupported emitter property: {property}")),
    }
    Ok(())
}

/// Applies a text-committed emitter color edit to the active layer. Only
/// `#RRGGBB` hex is accepted; valid values are stored lowercased so the
/// persisted form is canonical. Anything else is rejected and the
/// inspector resynchronizes from the untouched document.
pub fn apply_emitter_color(doc: &mut CompositionDocument, text: &str) -> Result<(), String> {
    let color = text.trim().to_lowercase();
    let valid = color.len() == 7
        && color.starts_with('#')
        && color[1..].chars().all(|c| c.is_ascii_hexdigit());
    if !valid {
        return Err(format!(
            "emitter color must be a #RRGGBB hex value, got {text:?}"
        ));
    }
    active_layer_mut(doc)?.emitter.color = color;
    Ok(())
}

/// Applies one numeric time-remap edit to the active layer.
pub fn apply_time_remap_edit(
    doc: &mut CompositionDocument,
    property: &str,
    value: f32,
) -> Result<(), String> {
    let layer = active_layer_mut(doc)?;
    match property {
        "time-remap-speed" => {
            layer.time_remap.speed = finite_clamped(value, 0.1, 4.0, property)?;
        }
        "time-remap-offset" => {
            layer.time_remap.offset_secs = finite_clamped(value, -2.0, 10.0, property)?;
        }
        _ => return Err(format!("unsupported time-remap property: {property}")),
    }
    Ok(())
}

/// Sets the active layer's time-remap mode (`0` = hold, `1` = loop,
/// `2` = ping-pong), mirroring the core `TimeRemapMode` order.
pub fn set_time_remap_mode(doc: &mut CompositionDocument, index: i32) -> Result<(), String> {
    let mode = match index {
        0 => TimeRemapMode::Hold,
        1 => TimeRemapMode::Loop,
        2 => TimeRemapMode::PingPong,
        other => return Err(format!("unsupported time-remap mode index: {other}")),
    };
    active_layer_mut(doc)?.time_remap.mode = mode;
    Ok(())
}

/// Adds an enabled particle-emitter layer at the composition center,
/// mirroring the `add-layer` creation path, and makes it active.
pub fn add_particle_emitter_layer(doc: &mut CompositionDocument) -> String {
    let mut count = doc.len() + 1;
    while doc
        .layers
        .iter()
        .any(|layer| layer.id == format!("layer-{count}-particles"))
    {
        count += 1;
    }
    let id = format!("layer-{count}-particles");
    let mut layer = MotionLayer::new(
        id.clone(),
        format!("Particle Emitter {count}"),
        "ParticleEmitter",
    );
    layer.emitter = LayerEmitterSettings {
        enabled: true,
        ..LayerEmitterSettings::default()
    };
    layer.add_keyframe("x", 0.0, doc.width.max(1) as f32 / 2.0);
    layer.add_keyframe("y", 0.0, doc.height.max(1) as f32 / 2.0);
    layer.add_keyframe("scale", 0.0, 1.0);
    layer.add_keyframe("rotation", 0.0, 0.0);
    layer.add_keyframe("opacity", 0.0, 1.0);
    doc.add_layer(layer);
    doc.active_layer_index = doc.layers.len().saturating_sub(1);
    id
}

fn finite_or(value: f32, fallback: f32) -> f32 {
    if value.is_finite() {
        value
    } else {
        fallback
    }
}

/// Normalizes a persisted emitter direction into the inspector slider's
/// inclusive `[-180, 180]` range, preserving values already in range
/// (notably the `+180` endpoint the slider itself can store); the core
/// engine accepts any finite angle, so hand-edited values such as `270`
/// display as their equivalent `-90`.
fn normalize_degrees(value: f32, fallback: f32) -> f32 {
    if !value.is_finite() {
        fallback
    } else if (-180.0..=180.0).contains(&value) {
        value
    } else {
        (value + 180.0).rem_euclid(360.0) - 180.0
    }
}

/// Pushes the persisted wiggle, handheld, and shutter settings into the
/// inspector properties. Called on every refresh so undo, layer switches,
/// and rejected edits resynchronize the controls.
pub fn sync_to_app(app: &MotionApp, doc: &CompositionDocument) {
    let layer = doc.layers.get(doc.active_layer_index);
    let wiggle = layer.map(|layer| layer.wiggle);
    let defaults = loom_motion_core::LayerWiggleSettings::default();
    let wiggle = wiggle.unwrap_or(defaults);
    app.set_wiggle_enabled(wiggle.enabled);
    app.set_wiggle_frequency(finite_or(wiggle.frequency_hz, defaults.frequency_hz));
    app.set_wiggle_amplitude(finite_or(wiggle.amplitude_px, defaults.amplitude_px));
    app.set_wiggle_dimensions(match wiggle.dimensions {
        WiggleDimensions::OneD => 0,
        WiggleDimensions::TwoD => 1,
    });
    let seed_text = wiggle.seed.to_string();
    app.set_wiggle_seed_text(seed_text.as_str().into());

    let emitter_defaults = LayerEmitterSettings::default();
    let emitter = layer.map(|layer| layer.emitter.clone()).unwrap_or_default();
    app.set_emitter_enabled(emitter.enabled);
    app.set_emitter_birth_rate(finite_or(emitter.birth_rate, emitter_defaults.birth_rate));
    app.set_emitter_lifetime(finite_or(
        emitter.lifetime_secs,
        emitter_defaults.lifetime_secs,
    ));
    app.set_emitter_gravity(finite_or(
        emitter.gravity_px_per_sec2,
        emitter_defaults.gravity_px_per_sec2,
    ));
    app.set_emitter_size(finite_or(emitter.size_px, emitter_defaults.size_px));
    app.set_emitter_velocity_spread(finite_or(
        emitter.velocity_spread_degrees,
        emitter_defaults.velocity_spread_degrees,
    ));
    app.set_emitter_speed(finite_or(
        emitter.speed_px_per_sec,
        emitter_defaults.speed_px_per_sec,
    ));
    app.set_emitter_direction(normalize_degrees(
        emitter.direction_degrees,
        emitter_defaults.direction_degrees,
    ));
    app.set_emitter_max_particles(emitter.max_particles.min(MAX_PARTICLE_COUNT as u32) as f32);
    let color_text = emitter.color_hex();
    app.set_emitter_color_text(color_text.as_str().into());

    let remap_defaults = LayerTimeRemapSettings::default();
    let remap = layer
        .map(|layer| layer.time_remap)
        .unwrap_or(remap_defaults);
    app.set_time_remap_enabled(remap.enabled);
    app.set_time_remap_speed(finite_or(remap.speed, remap_defaults.speed));
    app.set_time_remap_offset(finite_or(remap.offset_secs, remap_defaults.offset_secs));
    app.set_time_remap_mode(match remap.mode {
        TimeRemapMode::Hold => 0,
        TimeRemapMode::Loop => 1,
        TimeRemapMode::PingPong => 2,
    });

    let handheld_defaults = loom_motion_core::HandheldSettings::default();
    app.set_handheld_enabled(doc.handheld.enabled);
    app.set_handheld_amplitude(finite_or(
        doc.handheld.amplitude_px,
        handheld_defaults.amplitude_px,
    ));
    app.set_handheld_frequency(finite_or(
        doc.handheld.frequency_hz,
        handheld_defaults.frequency_hz,
    ));

    let shutter_defaults = loom_motion_core::ShutterSettings::default();
    app.set_shutter_fraction(
        finite_or(doc.shutter.fraction, shutter_defaults.fraction).clamp(0.0, 1.0) * 100.0,
    );
    app.set_shutter_samples(doc.shutter.samples.max(1) as f32);
}

/// Validates an edit on a clone, checkpoints history only after the clone
/// accepts it, then swaps and refreshes. Rejected edits resynchronize the
/// inspector from the untouched document.
fn commit(
    app: &MotionApp,
    state: &GuiState,
    checkpoint_key: String,
    apply: impl FnOnce(&mut CompositionDocument) -> Result<(), String>,
    success: String,
) {
    let mut updated = state.current.borrow().clone();
    match apply(&mut updated) {
        Ok(()) => {
            state.checkpoint(checkpoint_key);
            *state.current.borrow_mut() = updated;
            refresh_motion(app, state);
            report_recovery(app, state, success);
        }
        Err(error) => {
            refresh_motion(app, state);
            set_status(app, format!("Procedural motion edit failed: {error}"));
        }
    }
}

/// Registers the inspector callbacks for wiggle, handheld, and shutter.
pub fn wire_procedural_callbacks(app: &MotionApp, state: &Rc<GuiState>) {
    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.on_wiggle_changed(move |property, value| {
            if let Some(app) = app_ref.upgrade() {
                let property = property.to_string();
                let active = state.current.borrow().active_layer_index;
                commit(
                    &app,
                    &state,
                    format!("wiggle:{active}:{property}"),
                    |doc| apply_wiggle_edit(doc, &property, value),
                    format!("Updated wiggle {property}"),
                );
            }
        });
    }
    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.on_wiggle_toggled(move |enabled| {
            if let Some(app) = app_ref.upgrade() {
                let active = state.current.borrow().active_layer_index;
                commit(
                    &app,
                    &state,
                    format!("wiggle-toggle:{active}"),
                    |doc| {
                        active_layer_mut(doc)?.wiggle.enabled = enabled;
                        Ok(())
                    },
                    format!("Wiggle {}", if enabled { "enabled" } else { "disabled" }),
                );
            }
        });
    }
    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.on_wiggle_dimensions_changed(move |index| {
            if let Some(app) = app_ref.upgrade() {
                let active = state.current.borrow().active_layer_index;
                commit(
                    &app,
                    &state,
                    format!("wiggle-dimensions:{active}"),
                    |doc| set_wiggle_dimensions(doc, index),
                    "Updated wiggle dimensions".to_string(),
                );
            }
        });
    }
    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.on_wiggle_seed_changed(move |text| {
            if let Some(app) = app_ref.upgrade() {
                let text = text.to_string();
                let active = state.current.borrow().active_layer_index;
                commit(
                    &app,
                    &state,
                    format!("wiggle-seed:{active}"),
                    |doc| apply_wiggle_seed(doc, &text),
                    "Updated wiggle seed".to_string(),
                );
            }
        });
    }
    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.on_handheld_changed(move |property, value| {
            if let Some(app) = app_ref.upgrade() {
                let property = property.to_string();
                commit(
                    &app,
                    &state,
                    format!("handheld:{property}"),
                    |doc| apply_handheld_edit(doc, &property, value),
                    format!("Updated handheld {property}"),
                );
            }
        });
    }
    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.on_handheld_toggled(move |enabled| {
            if let Some(app) = app_ref.upgrade() {
                commit(
                    &app,
                    &state,
                    "handheld-toggle".to_string(),
                    |doc| {
                        doc.handheld.enabled = enabled;
                        Ok(())
                    },
                    format!(
                        "Handheld camera {}",
                        if enabled { "enabled" } else { "disabled" }
                    ),
                );
            }
        });
    }
    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.on_shutter_changed(move |property, value| {
            if let Some(app) = app_ref.upgrade() {
                let property = property.to_string();
                commit(
                    &app,
                    &state,
                    format!("shutter:{property}"),
                    |doc| apply_shutter_edit(doc, &property, value),
                    format!("Updated shutter {property}"),
                );
            }
        });
    }
    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.on_emitter_changed(move |property, value| {
            if let Some(app) = app_ref.upgrade() {
                let property = property.to_string();
                let active = state.current.borrow().active_layer_index;
                commit(
                    &app,
                    &state,
                    format!("emitter:{active}:{property}"),
                    |doc| apply_emitter_edit(doc, &property, value),
                    format!("Updated emitter {property}"),
                );
            }
        });
    }
    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.on_emitter_toggled(move |enabled| {
            if let Some(app) = app_ref.upgrade() {
                let active = state.current.borrow().active_layer_index;
                commit(
                    &app,
                    &state,
                    format!("emitter-toggle:{active}"),
                    |doc| {
                        active_layer_mut(doc)?.emitter.enabled = enabled;
                        Ok(())
                    },
                    format!(
                        "Particle emitter {}",
                        if enabled { "enabled" } else { "disabled" }
                    ),
                );
            }
        });
    }
    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.on_emitter_color_changed(move |text| {
            if let Some(app) = app_ref.upgrade() {
                let text = text.to_string();
                let active = state.current.borrow().active_layer_index;
                commit(
                    &app,
                    &state,
                    format!("emitter-color:{active}"),
                    |doc| apply_emitter_color(doc, &text),
                    "Updated emitter color".to_string(),
                );
            }
        });
    }
    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.on_time_remap_changed(move |property, value| {
            if let Some(app) = app_ref.upgrade() {
                let property = property.to_string();
                let active = state.current.borrow().active_layer_index;
                commit(
                    &app,
                    &state,
                    format!("time-remap:{active}:{property}"),
                    |doc| apply_time_remap_edit(doc, &property, value),
                    format!("Updated time remap {property}"),
                );
            }
        });
    }
    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.on_time_remap_toggled(move |enabled| {
            if let Some(app) = app_ref.upgrade() {
                let active = state.current.borrow().active_layer_index;
                commit(
                    &app,
                    &state,
                    format!("time-remap-toggle:{active}"),
                    |doc| {
                        active_layer_mut(doc)?.time_remap.enabled = enabled;
                        Ok(())
                    },
                    format!(
                        "Time remap {}",
                        if enabled { "enabled" } else { "disabled" }
                    ),
                );
            }
        });
    }
    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.on_time_remap_mode_changed(move |index| {
            if let Some(app) = app_ref.upgrade() {
                let active = state.current.borrow().active_layer_index;
                commit(
                    &app,
                    &state,
                    format!("time-remap-mode:{active}"),
                    |doc| set_time_remap_mode(doc, index),
                    "Updated time remap mode".to_string(),
                );
            }
        });
    }
    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.on_add_particle_emitter(move || {
            if let Some(app) = app_ref.upgrade() {
                // Distinct key per creation (layer count grows each add),
                // so consecutive adds are not coalesced into one undo step.
                let next = state.current.borrow().len();
                commit(
                    &app,
                    &state,
                    format!("add-particle-emitter:{next}"),
                    |doc| {
                        add_particle_emitter_layer(doc);
                        Ok(())
                    },
                    "Particle emitter layer added".to_string(),
                );
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{export_svg_frame, project_motion_frame};
    use loom_motion_core::{HandheldSettings, LayerWiggleSettings, ShutterSettings};

    fn document() -> CompositionDocument {
        let mut doc = CompositionDocument::new("procedural-test", "Procedural Test");
        doc.width = 640;
        doc.height = 480;
        doc.duration_secs = 4.0;
        let mut layer = MotionLayer::new("a", "Alpha", "VectorShape");
        layer.add_keyframe("x", 0.0, 100.0);
        layer.add_keyframe("y", 0.0, 80.0);
        doc.add_layer(layer);
        let mut layer = MotionLayer::new("b", "Beta", "VectorShape");
        layer.add_keyframe("x", 0.0, 400.0);
        layer.add_keyframe("y", 0.0, 80.0);
        doc.add_layer(layer);
        doc
    }

    #[test]
    fn wiggle_edits_update_and_clamp_active_layer() {
        let mut doc = document();
        apply_wiggle_edit(&mut doc, "wiggle-frequency", 25.0).expect("apply frequency");
        assert_eq!(doc.layers[0].wiggle.frequency_hz, 10.0);
        apply_wiggle_edit(&mut doc, "wiggle-amplitude", -5.0).expect("apply amplitude");
        assert_eq!(doc.layers[0].wiggle.amplitude_px, 0.0);
        assert_eq!(doc.layers[1].wiggle, LayerWiggleSettings::default());

        set_wiggle_dimensions(&mut doc, 0).expect("set 1D");
        assert_eq!(doc.layers[0].wiggle.dimensions, WiggleDimensions::OneD);
        set_wiggle_dimensions(&mut doc, 1).expect("set 2D");
        assert_eq!(doc.layers[0].wiggle.dimensions, WiggleDimensions::TwoD);
        assert!(set_wiggle_dimensions(&mut doc, 2).is_err());

        let err = apply_wiggle_edit(&mut doc, "wiggle-seed", 1.0).expect_err("unknown property");
        assert!(err.contains("unsupported"), "unexpected error: {err}");
        let err = apply_wiggle_edit(&mut doc, "wiggle-frequency", f32::NAN)
            .expect_err("non-finite must fail");
        assert!(err.contains("finite"), "unexpected error: {err}");

        let mut empty = CompositionDocument::new("empty", "Empty");
        assert!(apply_wiggle_edit(&mut empty, "wiggle-frequency", 1.0).is_err());
    }

    #[test]
    fn handheld_and_shutter_edits_clamp_and_convert() {
        let mut doc = document();
        apply_handheld_edit(&mut doc, "handheld-amplitude", 999.0).expect("apply amplitude");
        assert_eq!(doc.handheld.amplitude_px, 50.0);
        apply_handheld_edit(&mut doc, "handheld-frequency", -1.0).expect("apply frequency");
        assert_eq!(doc.handheld.frequency_hz, 0.0);
        assert!(apply_handheld_edit(&mut doc, "handheld-seed", 1.0).is_err());

        apply_shutter_edit(&mut doc, "shutter-fraction", 50.0).expect("apply fraction");
        assert_eq!(doc.shutter.fraction, 0.5);
        apply_shutter_edit(&mut doc, "shutter-samples", 3.6).expect("apply samples");
        assert_eq!(doc.shutter.samples, 4);
        apply_shutter_edit(&mut doc, "shutter-samples", 100.0).expect("clamp samples");
        assert_eq!(doc.shutter.samples, 16);
        assert!(apply_shutter_edit(&mut doc, "shutter-angle", 1.0).is_err());
    }

    #[test]
    fn wiggled_layer_moves_svg_between_times_matching_core_sample() {
        let mut doc = document();
        doc.layers[0].wiggle = LayerWiggleSettings {
            enabled: true,
            frequency_hz: 3.0,
            amplitude_px: 60.0,
            dimensions: WiggleDimensions::TwoD,
            seed: 11,
            octaves: 2,
        };
        let at_zero = export_svg_frame(&doc, 0.0);
        let later = export_svg_frame(&doc, 0.41);
        assert_ne!(at_zero, later);
        assert_eq!(export_svg_frame(&doc, 0.41), later, "deterministic");

        let projected = project_motion_frame(&doc, 0.41);
        let core = doc.frame_at(0.41);
        assert_eq!(projected.layers[0].x, core.layers[0].x);
        assert_eq!(projected.layers[0].y, core.layers[0].y);
        // The unwiggled sibling stays on its keyframed position.
        assert_eq!(projected.layers[1].x, 400.0);

        doc.layers[0].wiggle.enabled = false;
        assert_eq!(project_motion_frame(&doc, 0.41).layers[0].x, 100.0);
    }

    #[test]
    fn handheld_shifts_all_layers_together_in_projection_and_svg() {
        let mut doc = document();
        let plain = project_motion_frame(&doc, 0.73);
        doc.handheld = HandheldSettings {
            enabled: true,
            amplitude_px: 25.0,
            frequency_hz: 1.4,
            seed: 3,
        };
        let shifted = project_motion_frame(&doc, 0.73);
        let (dx, dy) = doc.handheld.offset_at(0.73);
        assert_ne!((dx, dy), (0.0, 0.0));
        for (before, after) in plain.layers.iter().zip(&shifted.layers) {
            assert!((after.x - before.x - dx).abs() < 1e-3);
            assert!((after.y - before.y - dy).abs() < 1e-3);
        }
        assert_ne!(
            export_svg_frame(&doc, 0.73),
            export_svg_frame(&plain_doc(), 0.73)
        );

        doc.handheld.enabled = false;
        let restored = project_motion_frame(&doc, 0.73);
        assert_eq!(restored.layers, plain.layers);
    }

    fn plain_doc() -> CompositionDocument {
        document()
    }

    #[test]
    fn sync_pushes_persisted_settings_to_inspector_properties() {
        loom_test_support::capture::set_platform();
        let app = MotionApp::new().expect("create app");
        let mut doc = document();
        doc.layers[0].wiggle = LayerWiggleSettings {
            enabled: true,
            frequency_hz: 3.25,
            amplitude_px: 45.0,
            dimensions: WiggleDimensions::OneD,
            seed: 9,
            octaves: 3,
        };
        doc.handheld = HandheldSettings {
            enabled: true,
            amplitude_px: 18.0,
            frequency_hz: 2.0,
            seed: 4,
        };
        doc.shutter = ShutterSettings {
            fraction: 0.5,
            samples: 6,
        };
        doc.layers[0].emitter = LayerEmitterSettings {
            enabled: true,
            birth_rate: 240.0,
            lifetime_secs: 2.5,
            velocity_spread_degrees: 55.0,
            speed_px_per_sec: 150.0,
            direction_degrees: 270.0,
            gravity_px_per_sec2: 300.0,
            size_px: 11.0,
            color: "#12abef".to_string(),
            seed: 777,
            max_particles: 250,
        };
        doc.layers[0].time_remap = LayerTimeRemapSettings {
            enabled: true,
            speed: 1.5,
            offset_secs: 0.75,
            mode: TimeRemapMode::PingPong,
        };
        sync_to_app(&app, &doc);
        assert!(app.get_wiggle_enabled());
        assert_eq!(app.get_wiggle_frequency(), 3.25);
        assert_eq!(app.get_wiggle_amplitude(), 45.0);
        assert_eq!(app.get_wiggle_dimensions(), 0);
        assert_eq!(app.get_wiggle_seed_text().as_str(), "9");
        assert!(app.get_handheld_enabled());
        assert_eq!(app.get_handheld_amplitude(), 18.0);
        assert_eq!(app.get_handheld_frequency(), 2.0);
        assert_eq!(app.get_shutter_fraction(), 50.0);
        assert_eq!(app.get_shutter_samples(), 6.0);
        assert!(app.get_emitter_enabled());
        assert_eq!(app.get_emitter_birth_rate(), 240.0);
        assert_eq!(app.get_emitter_lifetime(), 2.5);
        assert_eq!(app.get_emitter_gravity(), 300.0);
        assert_eq!(app.get_emitter_size(), 11.0);
        assert_eq!(app.get_emitter_velocity_spread(), 55.0);
        assert_eq!(app.get_emitter_speed(), 150.0);
        // 270 degrees displays at its equivalent -90 on the slider.
        assert_eq!(app.get_emitter_direction(), -90.0);
        assert_eq!(app.get_emitter_max_particles(), 250.0);
        assert_eq!(app.get_emitter_color_text().as_str(), "#12abef");
        assert!(app.get_time_remap_enabled());
        assert_eq!(app.get_time_remap_speed(), 1.5);
        assert_eq!(app.get_time_remap_offset(), 0.75);
        assert_eq!(app.get_time_remap_mode(), 2);

        // Switching the active layer resynchronizes its (default) wiggle.
        doc.active_layer_index = 1;
        sync_to_app(&app, &doc);
        assert!(!app.get_wiggle_enabled());
        assert_eq!(app.get_wiggle_dimensions(), 1);
        assert_eq!(app.get_wiggle_seed_text().as_str(), "42");
        assert!(!app.get_emitter_enabled());
        assert_eq!(app.get_emitter_velocity_spread(), 25.0);
        assert_eq!(app.get_emitter_speed(), 120.0);
        assert_eq!(app.get_emitter_direction(), 90.0);
        assert_eq!(app.get_emitter_max_particles(), 500.0);
        assert_eq!(app.get_emitter_color_text().as_str(), "#b86f4b");
        assert!(!app.get_time_remap_enabled());
        assert_eq!(app.get_time_remap_mode(), 0);
    }

    #[test]
    fn normalize_degrees_preserves_slider_endpoints() {
        assert_eq!(normalize_degrees(180.0, 90.0), 180.0);
        assert_eq!(normalize_degrees(-180.0, 90.0), -180.0);
        assert_eq!(normalize_degrees(90.0, 0.0), 90.0);
        // Out-of-range persisted angles still wrap to their equivalent.
        assert_eq!(normalize_degrees(270.0, 90.0), -90.0);
        assert_eq!(normalize_degrees(-270.0, 90.0), 90.0);
        assert_eq!(normalize_degrees(f32::NAN, 90.0), 90.0);
        assert_eq!(normalize_degrees(f32::INFINITY, 90.0), 90.0);
    }

    #[test]
    fn emitter_and_time_remap_edits_clamp_active_layer_only() {
        let mut doc = document();
        apply_emitter_edit(&mut doc, "emitter-birth-rate", 9999.0).expect("apply rate");
        assert_eq!(doc.layers[0].emitter.birth_rate, 600.0);
        apply_emitter_edit(&mut doc, "emitter-lifetime", -1.0).expect("apply lifetime");
        assert_eq!(doc.layers[0].emitter.lifetime_secs, 0.0);
        apply_emitter_edit(&mut doc, "emitter-gravity", 9999.0).expect("apply gravity");
        assert_eq!(doc.layers[0].emitter.gravity_px_per_sec2, 600.0);
        apply_emitter_edit(&mut doc, "emitter-size", 9999.0).expect("apply size");
        assert_eq!(doc.layers[0].emitter.size_px, 40.0);
        apply_emitter_edit(&mut doc, "emitter-spread", 999.0).expect("apply spread");
        assert_eq!(doc.layers[0].emitter.velocity_spread_degrees, 180.0);
        apply_emitter_edit(&mut doc, "emitter-speed", -50.0).expect("apply speed");
        assert_eq!(doc.layers[0].emitter.speed_px_per_sec, 0.0);
        apply_emitter_edit(&mut doc, "emitter-direction", 999.0).expect("apply direction");
        assert_eq!(doc.layers[0].emitter.direction_degrees, 180.0);
        apply_emitter_edit(&mut doc, "emitter-max-particles", 250.6).expect("apply max");
        assert_eq!(doc.layers[0].emitter.max_particles, 251);
        apply_emitter_edit(&mut doc, "emitter-max-particles", 99999.0).expect("clamp max");
        assert_eq!(doc.layers[0].emitter.max_particles, 2000);
        assert_eq!(doc.layers[1].emitter, LayerEmitterSettings::default());
        assert!(apply_emitter_edit(&mut doc, "emitter-color", 1.0).is_err());
        assert!(apply_emitter_edit(&mut doc, "emitter-size", f32::NAN).is_err());

        apply_time_remap_edit(&mut doc, "time-remap-speed", 99.0).expect("apply speed");
        assert_eq!(doc.layers[0].time_remap.speed, 4.0);
        apply_time_remap_edit(&mut doc, "time-remap-offset", -99.0).expect("apply offset");
        assert_eq!(doc.layers[0].time_remap.offset_secs, -2.0);
        assert_eq!(doc.layers[1].time_remap, LayerTimeRemapSettings::default());
        assert!(apply_time_remap_edit(&mut doc, "time-remap-curve", 1.0).is_err());
        set_time_remap_mode(&mut doc, 1).expect("set loop");
        assert_eq!(doc.layers[0].time_remap.mode, TimeRemapMode::Loop);
        set_time_remap_mode(&mut doc, 2).expect("set pingpong");
        assert_eq!(doc.layers[0].time_remap.mode, TimeRemapMode::PingPong);
        assert!(set_time_remap_mode(&mut doc, 3).is_err());

        let mut empty = CompositionDocument::new("empty", "Empty");
        assert!(apply_emitter_edit(&mut empty, "emitter-size", 1.0).is_err());
        assert!(apply_time_remap_edit(&mut empty, "time-remap-speed", 1.0).is_err());
    }

    #[test]
    fn added_particle_emitter_layer_emits_svg_circles() {
        let mut doc = document();
        let id = add_particle_emitter_layer(&mut doc);
        assert_eq!(doc.len(), 3);
        assert_eq!(doc.active_layer_index, 2);
        let layer = &doc.layers[2];
        assert_eq!(layer.id, id);
        assert_eq!(layer.layer_type, "ParticleEmitter");
        assert!(layer.emitter.enabled);

        // Centered on the 640x480 test composition.
        let sample = layer.sample(0.25);
        assert_eq!((sample.x, sample.y), (320.0, 240.0));
        assert!(!sample.particles.is_empty(), "emitter should be live");

        let svg = export_svg_frame(&doc, 0.25);
        assert_eq!(
            svg.matches("<circle").count(),
            sample.particles.len(),
            "one SVG circle per live particle"
        );
        // Deterministic at the same time, empty before any step elapses
        // and once the emitter is switched off.
        assert_eq!(export_svg_frame(&doc, 0.25), svg);
        assert_eq!(export_svg_frame(&doc, 0.0).matches("<circle").count(), 0);
        // Raster export rasterizes the same SVG, so it inherits circles.
        let raster_on =
            crate::sequence_export::render_frame_rgba(&doc, 0.25).expect("rasterize emitter frame");
        doc.layers[2].emitter.enabled = false;
        assert_eq!(export_svg_frame(&doc, 0.25).matches("<circle").count(), 0);
        let raster_off = crate::sequence_export::render_frame_rgba(&doc, 0.25)
            .expect("rasterize emitter-off frame");
        assert_ne!(raster_on.as_raw(), raster_off.as_raw());
    }

    #[test]
    fn time_remapped_svg_matches_direct_time_and_disabled_is_identical() {
        fn animated_document() -> CompositionDocument {
            let mut doc = document();
            doc.layers[0].add_keyframe("x", 2.0, 300.0);
            doc.layers[0].add_keyframe("x", 4.0, 500.0);
            doc
        }
        let plain = animated_document();
        // Disabled remap (even with junk values) is byte-identical.
        let mut disabled = plain.clone();
        disabled.layers[0].time_remap = LayerTimeRemapSettings {
            enabled: false,
            speed: 3.0,
            offset_secs: 1.0,
            mode: TimeRemapMode::Loop,
        };
        assert_eq!(
            export_svg_frame(&disabled, 1.37),
            export_svg_frame(&plain, 1.37)
        );

        // Hold at 2x from comp t=1.0 samples source t=2.0 everywhere:
        // SVG frame export and the shared core frame agree.
        let mut remapped = plain.clone();
        remapped.layers[0].time_remap = LayerTimeRemapSettings {
            enabled: true,
            speed: 2.0,
            offset_secs: 0.0,
            mode: TimeRemapMode::Hold,
        };
        assert_eq!(
            export_svg_frame(&remapped, 1.0),
            export_svg_frame(&plain, 2.0)
        );
        assert_eq!(
            remapped.frame_at(1.0).layers[0],
            plain.frame_at(2.0).layers[0]
        );
        assert_ne!(
            export_svg_frame(&remapped, 1.0),
            export_svg_frame(&plain, 1.0)
        );
    }

    #[test]
    fn wiggle_seed_text_edit_preserves_other_fields_and_rejects_invalid() {
        let mut doc = document();
        doc.layers[0].wiggle = LayerWiggleSettings {
            enabled: true,
            frequency_hz: 3.25,
            amplitude_px: 45.0,
            dimensions: WiggleDimensions::OneD,
            seed: 9,
            octaves: 3,
        };
        apply_wiggle_seed(&mut doc, " 777 ").expect("apply seed");
        let wiggle = doc.layers[0].wiggle;
        assert_eq!(wiggle.seed, 777);
        assert_eq!(wiggle.frequency_hz, 3.25);
        assert_eq!(wiggle.amplitude_px, 45.0);
        assert_eq!(wiggle.dimensions, WiggleDimensions::OneD);
        assert_eq!(wiggle.octaves, 3);
        assert_eq!(doc.layers[1].wiggle, LayerWiggleSettings::default());

        // The full u64 range round-trips through the text field.
        apply_wiggle_seed(&mut doc, "18446744073709551615").expect("apply max seed");
        assert_eq!(doc.layers[0].wiggle.seed, u64::MAX);

        for invalid in ["", "nope", "-1", "1.5", "18446744073709551616"] {
            assert!(
                apply_wiggle_seed(&mut doc, invalid).is_err(),
                "seed {invalid:?} must be rejected"
            );
            assert_eq!(doc.layers[0].wiggle.seed, u64::MAX);
        }

        let mut empty = CompositionDocument::new("empty", "Empty");
        assert!(apply_wiggle_seed(&mut empty, "1").is_err());
    }

    #[test]
    fn emitter_color_edit_validates_hex_and_preserves_other_fields() {
        let mut doc = document();
        doc.layers[0].emitter = LayerEmitterSettings {
            enabled: true,
            birth_rate: 240.0,
            velocity_spread_degrees: 55.0,
            speed_px_per_sec: 150.0,
            direction_degrees: 45.0,
            max_particles: 250,
            color: "#b86f4b".to_string(),
            ..LayerEmitterSettings::default()
        };
        apply_emitter_color(&mut doc, "#12ABEF").expect("apply color");
        let emitter = &doc.layers[0].emitter;
        assert_eq!(emitter.color, "#12abef");
        assert_eq!(emitter.birth_rate, 240.0);
        assert_eq!(emitter.velocity_spread_degrees, 55.0);
        assert_eq!(emitter.speed_px_per_sec, 150.0);
        assert_eq!(emitter.direction_degrees, 45.0);
        assert_eq!(emitter.max_particles, 250);

        for invalid in ["", "red", "12abef", "#12345", "#1234567", "#gggggg"] {
            assert!(
                apply_emitter_color(&mut doc, invalid).is_err(),
                "color {invalid:?} must be rejected"
            );
            assert_eq!(doc.layers[0].emitter.color, "#12abef");
        }
        assert_eq!(doc.layers[1].emitter, LayerEmitterSettings::default());

        let mut empty = CompositionDocument::new("empty", "Empty");
        assert!(apply_emitter_color(&mut empty, "#12abef").is_err());
    }

    fn wired_state(document: CompositionDocument) -> Rc<GuiState> {
        use crate::{clock_for_document, FileFilter, MotionHistory};
        use loom_desktop::{FileDialogService, ScriptedFileDialogs};
        use std::cell::RefCell;
        use std::path::PathBuf;
        let dialogs: Rc<dyn FileDialogService> = Rc::new(ScriptedFileDialogs::default());
        Rc::new(GuiState {
            saved: RefCell::new(document.clone()),
            current: RefCell::new(document.clone()),
            clock: RefCell::new(clock_for_document(&document)),
            history: RefCell::new(MotionHistory::default()),
            selected_keyframe: RefCell::new(None),
            transform_gesture_active: RefCell::new(false),
            transform_gesture_checkpointed: RefCell::new(false),
            save_path: RefCell::new(Some(PathBuf::from("projects/demo.loommotion"))),
            dialogs,
            composition_filter: FileFilter::new("Loom Motion composition", ["loommotion"])
                .expect("composition filter"),
            svg_filter: FileFilter::new("SVG image", ["svg"]).expect("svg filter"),
            png_filter: FileFilter::new("PNG image", ["png"]).expect("png filter"),
            mp4_filter: FileFilter::new("MP4 video", ["mp4"]).expect("mp4 filter"),
            wav_filter: FileFilter::new("WAV audio", ["wav"]).expect("wav filter"),
        })
    }

    #[test]
    fn wired_seed_and_color_edits_commit_undo_and_revert_invalid_text() {
        loom_test_support::capture::set_platform();
        let app = MotionApp::new().expect("create app");
        let mut doc = document();
        doc.layers[0].wiggle.seed = 42;
        doc.layers[0].emitter.color = "#b86f4b".to_string();
        let state = wired_state(doc);
        wire_procedural_callbacks(&app, &state);
        sync_to_app(&app, &state.current.borrow());
        assert_eq!(app.get_wiggle_seed_text().as_str(), "42");

        app.invoke_wiggle_seed_changed("777".into());
        assert_eq!(state.current.borrow().layers[0].wiggle.seed, 777);
        assert_eq!(app.get_wiggle_seed_text().as_str(), "777");
        assert!(app.get_can_undo(), "valid seed edit must checkpoint");

        {
            let mut current = state.current.borrow_mut();
            assert!(state.history.borrow_mut().undo(&mut current));
        }
        assert_eq!(state.current.borrow().layers[0].wiggle.seed, 42);
        sync_to_app(&app, &state.current.borrow());
        assert_eq!(app.get_wiggle_seed_text().as_str(), "42");

        app.invoke_wiggle_seed_changed("nope".into());
        assert_eq!(state.current.borrow().layers[0].wiggle.seed, 42);
        assert_eq!(app.get_wiggle_seed_text().as_str(), "42");
        assert!(
            !app.get_can_undo(),
            "rejected seed edit must not checkpoint"
        );

        app.invoke_emitter_color_changed("#12ABEF".into());
        assert_eq!(state.current.borrow().layers[0].emitter.color, "#12abef");
        assert_eq!(app.get_emitter_color_text().as_str(), "#12abef");
        assert!(app.get_can_undo(), "valid color edit must checkpoint");

        app.invoke_emitter_color_changed("red".into());
        assert_eq!(state.current.borrow().layers[0].emitter.color, "#12abef");
        assert_eq!(
            app.get_emitter_color_text().as_str(),
            "#12abef",
            "invalid color text reverts on resync"
        );
    }

    #[test]
    fn consecutive_emitter_adds_each_get_their_own_undo_step() {
        loom_test_support::capture::set_platform();
        let app = MotionApp::new().expect("create app");
        let doc = document();
        let base = doc.layers.len();
        let state = wired_state(doc);
        wire_procedural_callbacks(&app, &state);

        app.invoke_add_particle_emitter();
        app.invoke_add_particle_emitter();
        assert_eq!(state.current.borrow().layers.len(), base + 2);

        {
            let mut current = state.current.borrow_mut();
            assert!(state.history.borrow_mut().undo(&mut current));
            assert_eq!(
                current.layers.len(),
                base + 1,
                "one undo removes one emitter"
            );
            assert!(state.history.borrow_mut().undo(&mut current));
            assert_eq!(current.layers.len(), base, "second undo removes the other");
        }
    }
}
