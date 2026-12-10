//! Procedural motion behaviors and composition motion settings.
//!
//! This module hosts the wiggle, shutter, and handheld engines that used
//! to live in the crate root, together with the persisted settings that
//! wire them into layer sampling (`MotionLayer::sample`) and composition
//! frame sampling (`CompositionDocument::frame_at`). Keeping the code
//! here lets the legacy-capped crate root stay at its byte ceiling.

use serde::{Deserialize, Serialize};

/// Procedural motion turbulence and organic wiggle generator parameters.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WiggleConfig {
    /// Jitter oscillation rate in hertz (cycles per second).
    pub frequency_hz: f32,
    /// Maximum displacement magnitude.
    pub amplitude: f32,
    /// Detail harmonic octaves (1 to 4).
    pub octaves: u32,
    /// Seed phase offset.
    pub seed: u64,
}

impl Default for WiggleConfig {
    fn default() -> Self {
        Self {
            frequency_hz: 2.0,
            amplitude: 50.0,
            octaves: 2,
            seed: 42,
        }
    }
}

/// Generates 1D procedural harmonic organic jitter displacement for keyframed parameters.
pub fn wiggle_1d(time_seconds: f64, config: &WiggleConfig) -> f32 {
    let mut total = 0.0f32;
    let mut freq = config.frequency_hz;
    let mut amp = config.amplitude;
    let seed_phase = (config.seed as f32 * 1.6180339) % (2.0 * std::f32::consts::PI);

    let octaves = config.octaves.clamp(1, 4);
    for octave in 0..octaves {
        let t = time_seconds as f32 * freq * 2.0 * std::f32::consts::PI
            + seed_phase
            + (octave as f32 * 1.7);
        total += t.sin() * amp;
        freq *= 2.0;
        amp *= 0.5;
    }
    total
}

/// Generates 2D procedural organic position jitter displacement (dx, dy).
pub fn wiggle_2d(
    time_seconds: f64,
    config_x: &WiggleConfig,
    config_y: &WiggleConfig,
) -> (f32, f32) {
    (
        wiggle_1d(time_seconds, config_x),
        wiggle_1d(time_seconds, config_y),
    )
}

/// Produces the sub-frame sample times (seconds relative to the current frame time, all < 0,
/// i.e. trailing the frame) used to accumulate one motion-blurred frame, given shutter angle
/// in degrees (360 = full frame exposure), fps, and samples-per-frame count (>=1).
/// Sample i = -(i / samples) * (angle/360)/fps seconds for i in 0..samples.
///
/// Returns an empty vector when `fps <= 0` or non-finite, when `angle_degrees` is outside
/// `(0, 360]` (including non-finite), or when `samples == 0`.
pub fn shutter_sample_offsets(angle_degrees: f64, fps: f64, samples: usize) -> Vec<f64> {
    let angle_ok = angle_degrees > 0.0 && angle_degrees <= 360.0;
    let fps_ok = fps.is_finite() && fps > 0.0;
    if !angle_ok || !fps_ok || samples == 0 {
        return Vec::new();
    }
    (0..samples)
        .map(|i| -(i as f64 / samples as f64) * (angle_degrees / 360.0) / fps)
        .collect()
}

/// Averages N sampled transform positions into one accumulated blur position (simple mean).
/// An empty input yields `(0.0, 0.0)`.
pub fn accumulate_motion_samples(positions: &[(f32, f32)]) -> (f32, f32) {
    if positions.is_empty() {
        return (0.0, 0.0);
    }
    let count = positions.len() as f32;
    let sum_x: f32 = positions.iter().map(|position| position.0).sum();
    let sum_y: f32 = positions.iter().map(|position| position.1).sum();
    (sum_x / count, sum_y / count)
}

/// Handheld camera simulation parameters.
#[derive(Debug, Clone, PartialEq)]
pub struct HandheldConfig {
    /// Maximum positional offset magnitude in pixels at amplitude 1.
    pub amplitude_px: f32,
    /// Low-frequency sway rate Hz.
    pub sway_hz: f32,
    /// Higher-frequency jitter rate Hz.
    pub jitter_hz: f32,
    /// Fraction of jitter vs sway in [0, 1].
    pub jitter_mix: f32,
}

impl Default for HandheldConfig {
    fn default() -> Self {
        Self {
            amplitude_px: 12.0,
            sway_hz: 0.8,
            jitter_hz: 4.5,
            jitter_mix: 0.35,
        }
    }
}

/// Per-seed phase offset in radians `[0, 2*pi)` for one handheld shake channel, derived by
/// integer hashing (SplitMix64-style finalizer) so identical seeds always produce identical
/// motion without an RNG crate.
fn handheld_channel_phase(seed: u64, channel: u64) -> f32 {
    let mut hash = seed ^ channel.wrapping_mul(0x9E37_79B9_7F4A_7C15);
    hash ^= hash >> 30;
    hash = hash.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    hash ^= hash >> 27;
    hash = hash.wrapping_mul(0x94D0_49BB_1331_11EB);
    hash ^= hash >> 31;
    (hash >> 40) as f32 / (1u64 << 24) as f32 * 2.0 * std::f32::consts::PI
}

/// Computes the layered handheld offset at time `t` seconds for `seed`: two phase-shifted
/// sines per axis (sway + jitter) with per-seed phase offsets derived from integer hashing;
/// deterministic. Returns `(dx, dy)` each bounded by `+-amplitude_px`.
///
/// Non-finite times and non-positive amplitudes yield `(0.0, 0.0)`; negative rates are
/// treated as zero and `jitter_mix` is clamped to `[0, 1]`.
pub fn calculate_handheld_offset(t: f64, seed: u64, config: &HandheldConfig) -> (f32, f32) {
    let amplitude = config.amplitude_px.max(0.0);
    if !t.is_finite() || amplitude == 0.0 {
        return (0.0, 0.0);
    }
    let sway_hz = config.sway_hz.max(0.0);
    let jitter_hz = config.jitter_hz.max(0.0);
    let jitter_mix = config.jitter_mix.clamp(0.0, 1.0);
    let sway_weight = 1.0 - jitter_mix;

    let time = t as f32;
    let two_pi = 2.0 * std::f32::consts::PI;
    let sway_angle = two_pi * sway_hz * time;
    let jitter_angle = two_pi * jitter_hz * time;

    let dx_raw = sway_weight * (sway_angle + handheld_channel_phase(seed, 0)).sin()
        + jitter_mix * (jitter_angle + handheld_channel_phase(seed, 1)).sin();
    let dy_raw = sway_weight * (sway_angle + handheld_channel_phase(seed, 2)).sin()
        + jitter_mix * (jitter_angle + handheld_channel_phase(seed, 3)).sin();

    (
        (dx_raw * amplitude).clamp(-amplitude, amplitude),
        (dy_raw * amplitude).clamp(-amplitude, amplitude),
    )
}

/// Convenience: samples offsets across `[start, end]` at uniform `dt` producing a `Vec` of
/// `(t, dx, dy)` with sample times `t_i = start + i * dt`. The end time is included only
/// when `(end - start)` lands exactly on a `dt` multiple; otherwise sampling stops at the
/// last interior sample. Returns an empty vector unless `dt > 0` and `end >= start`
/// (both finite).
pub fn handheld_offset_track(
    start: f64,
    end: f64,
    dt: f64,
    seed: u64,
    config: &HandheldConfig,
) -> Vec<(f64, f32, f32)> {
    if !dt.is_finite() || dt <= 0.0 || !start.is_finite() || !end.is_finite() || end < start {
        return Vec::new();
    }
    let steps = ((end - start) / dt).floor().max(0.0) as u64;
    let mut track = Vec::new();
    for i in 0..=steps {
        let t = start + i as f64 * dt;
        if t > end {
            break;
        }
        let (dx, dy) = calculate_handheld_offset(t, seed, config);
        track.push((t, dx, dy));
    }
    track
}

/// Number of axes a layer wiggle displaces.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WiggleDimensions {
    /// Displaces X only; Y stays on its keyframed track.
    OneD,
    /// Displaces X and Y with independent seeded wiggle channels.
    #[default]
    TwoD,
}

fn finite_or(value: f32, fallback: f32) -> f32 {
    if value.is_finite() {
        value
    } else {
        fallback
    }
}

/// Persisted per-layer wiggle behavior. The default is disabled, so
/// projects saved before this field existed sample identically.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct LayerWiggleSettings {
    /// Master switch; disabled settings never offset the layer.
    #[serde(default)]
    pub enabled: bool,
    /// Oscillation rate in hertz.
    #[serde(default = "default_wiggle_frequency_hz")]
    pub frequency_hz: f32,
    /// Maximum displacement magnitude in composition pixels.
    #[serde(default = "default_wiggle_amplitude_px")]
    pub amplitude_px: f32,
    /// Whether the offset applies to X only or to X and Y.
    #[serde(default)]
    pub dimensions: WiggleDimensions,
    /// Deterministic seed; identical seeds reproduce identical offsets.
    #[serde(default = "default_wiggle_seed")]
    pub seed: u64,
    /// Harmonic detail octaves forwarded to [`WiggleConfig`] (clamped 1..=4).
    #[serde(default = "default_wiggle_octaves")]
    pub octaves: u32,
}

fn default_wiggle_frequency_hz() -> f32 {
    2.0
}

fn default_wiggle_amplitude_px() -> f32 {
    20.0
}

fn default_wiggle_seed() -> u64 {
    42
}

fn default_wiggle_octaves() -> u32 {
    2
}

impl Default for LayerWiggleSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            frequency_hz: default_wiggle_frequency_hz(),
            amplitude_px: default_wiggle_amplitude_px(),
            dimensions: WiggleDimensions::default(),
            seed: default_wiggle_seed(),
            octaves: default_wiggle_octaves(),
        }
    }
}

impl LayerWiggleSettings {
    fn config_x(&self) -> WiggleConfig {
        WiggleConfig {
            frequency_hz: finite_or(self.frequency_hz, 0.0).max(0.0),
            amplitude: finite_or(self.amplitude_px, 0.0).max(0.0),
            octaves: self.octaves.clamp(1, 4),
            seed: self.seed,
        }
    }

    fn config_y(&self) -> WiggleConfig {
        WiggleConfig {
            seed: self.seed.wrapping_add(1),
            ..self.config_x()
        }
    }

    /// Positional offset in pixels at composition time `time_seconds`.
    /// Disabled settings, non-finite times, and non-finite or non-positive
    /// frequency/amplitude values all yield the identity offset `(0, 0)`.
    /// One-dimensional wiggle drives X only, matching the scalar
    /// [`wiggle_1d`] engine; two-dimensional wiggle drives both axes via
    /// [`wiggle_2d`] with a derived second seed.
    pub fn offset_at(&self, time_seconds: f64) -> (f32, f32) {
        if !self.enabled
            || !time_seconds.is_finite()
            || !self.frequency_hz.is_finite()
            || self.frequency_hz <= 0.0
            || !self.amplitude_px.is_finite()
            || self.amplitude_px <= 0.0
        {
            return (0.0, 0.0);
        }
        match self.dimensions {
            WiggleDimensions::OneD => (wiggle_1d(time_seconds, &self.config_x()), 0.0),
            WiggleDimensions::TwoD => wiggle_2d(time_seconds, &self.config_x(), &self.config_y()),
        }
    }
}

/// Maximum shutter samples accumulated per raster frame. The persisted
/// count is clamped to this bound so a hand-edited project cannot request
/// unbounded export work.
pub const MAX_SHUTTER_SAMPLES: u32 = 16;

/// Persisted composition shutter (motion-blur) settings for raster export.
/// The default fraction of `0` disables accumulation, preserving the
/// historical single-sample output.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ShutterSettings {
    /// Shutter angle as a fraction of one frame interval, in `[0, 1]`;
    /// `0` is off and `1` is a full 360-degree shutter.
    #[serde(default)]
    pub fraction: f32,
    /// Sub-frame samples averaged per output frame when enabled.
    #[serde(default = "default_shutter_samples")]
    pub samples: u32,
}

fn default_shutter_samples() -> u32 {
    4
}

impl Default for ShutterSettings {
    fn default() -> Self {
        Self {
            fraction: 0.0,
            samples: default_shutter_samples(),
        }
    }
}

impl ShutterSettings {
    /// Whether shutter accumulation applies: a finite fraction in `(0, 1]`
    /// with at least one sample.
    pub fn is_enabled(&self) -> bool {
        self.fraction.is_finite() && self.fraction > 0.0 && self.fraction <= 1.0 && self.samples > 0
    }

    /// Absolute composition times to sample for one output frame at
    /// `time_secs`: the frame time plus the trailing
    /// [`shutter_sample_offsets`] for the fraction-derived shutter angle.
    /// Disabled settings (or an unusable frame rate) yield the frame time
    /// alone, i.e. single-sample rendering.
    pub fn sample_times(&self, time_secs: f64, fps: f64) -> Vec<f64> {
        if !self.is_enabled() || !time_secs.is_finite() {
            return vec![time_secs];
        }
        let samples = usize::try_from(self.samples.min(MAX_SHUTTER_SAMPLES)).unwrap_or(1);
        let offsets = shutter_sample_offsets(
            f64::from(self.fraction.clamp(0.0, 1.0)) * 360.0,
            fps,
            samples,
        );
        if offsets.is_empty() {
            return vec![time_secs];
        }
        offsets
            .into_iter()
            .map(|offset| time_secs + offset)
            .collect()
    }
}

/// Jitter-to-sway rate ratio derived from the [`HandheldConfig`] defaults
/// (4.5 Hz jitter at 0.8 Hz sway).
const HANDHELD_JITTER_RATIO: f32 = 5.625;
/// Jitter mix from the [`HandheldConfig`] defaults.
const HANDHELD_JITTER_MIX: f32 = 0.35;

/// Persisted handheld-camera settings. The default is disabled, so
/// projects saved before this field existed render identically.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct HandheldSettings {
    /// Master switch; disabled settings never offset the stage.
    #[serde(default)]
    pub enabled: bool,
    /// Maximum positional offset magnitude in pixels.
    #[serde(default = "default_handheld_amplitude_px")]
    pub amplitude_px: f32,
    /// Low-frequency sway rate in hertz.
    #[serde(default = "default_handheld_frequency_hz")]
    pub frequency_hz: f32,
    /// Deterministic seed for the per-channel phase derivation.
    #[serde(default = "default_handheld_seed")]
    pub seed: u64,
}

fn default_handheld_amplitude_px() -> f32 {
    12.0
}

fn default_handheld_frequency_hz() -> f32 {
    0.8
}

fn default_handheld_seed() -> u64 {
    42
}

impl Default for HandheldSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            amplitude_px: default_handheld_amplitude_px(),
            frequency_hz: default_handheld_frequency_hz(),
            seed: default_handheld_seed(),
        }
    }
}

impl HandheldSettings {
    /// Engine configuration derived from the persisted fields: the sway
    /// rate is `frequency_hz` and the jitter rate and mix follow the
    /// [`HandheldConfig`] defaults.
    pub fn config(&self) -> HandheldConfig {
        let sway_hz = finite_or(self.frequency_hz, 0.0).max(0.0);
        HandheldConfig {
            amplitude_px: finite_or(self.amplitude_px, 0.0).max(0.0),
            sway_hz,
            jitter_hz: sway_hz * HANDHELD_JITTER_RATIO,
            jitter_mix: HANDHELD_JITTER_MIX,
        }
    }

    /// Stage offset in pixels at time `t` seconds, applied to every layer
    /// together. Disabled settings yield `(0, 0)`.
    pub fn offset_at(&self, t: f64) -> (f32, f32) {
        if !self.enabled {
            return (0.0, 0.0);
        }
        calculate_handheld_offset(t, self.seed, &self.config())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{load_motion, save_motion, CompositionDocument, MotionLayer};

    fn wiggled_layer(dimensions: WiggleDimensions, seed: u64) -> MotionLayer {
        let mut layer = MotionLayer::new("layer", "Layer", "VectorShape");
        layer.add_keyframe("x", 0.0, 100.0);
        layer.add_keyframe("y", 0.0, 50.0);
        layer.wiggle = LayerWiggleSettings {
            enabled: true,
            frequency_hz: 2.0,
            amplitude_px: 20.0,
            dimensions,
            seed,
            octaves: 2,
        };
        layer
    }

    #[test]
    fn disabled_wiggle_is_identity_at_every_time() {
        let mut layer = wiggled_layer(WiggleDimensions::TwoD, 42);
        layer.wiggle.enabled = false;
        for t in [0.0, 0.25, 1.5, 9.75] {
            assert_eq!(layer.wiggle.offset_at(t), (0.0, 0.0));
            let sample = layer.sample(t as f32);
            assert_eq!((sample.x, sample.y), (100.0, 50.0));
        }
        // The historical default is disabled.
        assert!(!LayerWiggleSettings::default().enabled);
        assert!(!MotionLayer::new("a", "A", "Text").wiggle.enabled);
    }

    #[test]
    fn wiggle_offset_at_zero_is_deterministic_and_seed_reproducible() {
        let settings = LayerWiggleSettings {
            enabled: true,
            dimensions: WiggleDimensions::OneD,
            ..LayerWiggleSettings::default()
        };
        let first = settings.offset_at(0.0);
        let second = settings.offset_at(0.0);
        assert_eq!(first, second);
        // 1D drives X only and matches the scalar engine exactly.
        assert_eq!(first.1, 0.0);
        assert_eq!(first.0, wiggle_1d(0.0, &settings.config_x()));
        assert_ne!(first.0, 0.0);

        let other_seed = LayerWiggleSettings {
            seed: settings.seed + 7,
            ..settings
        };
        assert_ne!(other_seed.offset_at(0.0), first);
        // Time variation: a later sample differs from t=0.
        let layer = wiggled_layer(WiggleDimensions::OneD, 42);
        assert_ne!(layer.sample(0.0).x, layer.sample(0.37).x);
        assert_eq!(layer.sample(0.37).y, 50.0);
    }

    #[test]
    fn wiggle_2d_offsets_both_axes_and_layer_sample_embeds_them() {
        let layer = wiggled_layer(WiggleDimensions::TwoD, 12345);
        let (dx, dy) = layer.wiggle.offset_at(0.5);
        let sample = layer.sample(0.5);
        assert!((sample.x - (100.0 + dx)).abs() < 1e-6);
        assert!((sample.y - (50.0 + dy)).abs() < 1e-6);
        assert_ne!((dx, dy), (0.0, 0.0));
        assert!(dx.abs() <= 30.0 && dy.abs() <= 30.0);
        // Same settings on a fresh layer reproduce the same sample.
        assert_eq!(
            wiggled_layer(WiggleDimensions::TwoD, 12345).sample(0.5),
            sample
        );
    }

    #[test]
    fn wiggle_rejects_non_finite_and_non_positive_rates() {
        for (frequency_hz, amplitude_px) in [(f32::NAN, 20.0), (2.0, f32::INFINITY), (0.0, 20.0)] {
            let settings = LayerWiggleSettings {
                enabled: true,
                frequency_hz,
                amplitude_px,
                ..LayerWiggleSettings::default()
            };
            assert_eq!(settings.offset_at(0.3), (0.0, 0.0));
        }
        let enabled = LayerWiggleSettings {
            enabled: true,
            ..LayerWiggleSettings::default()
        };
        assert_eq!(enabled.offset_at(f64::NAN), (0.0, 0.0));
    }

    fn two_layer_document() -> CompositionDocument {
        let mut doc = CompositionDocument::new("comp", "Comp");
        for (id, x) in [("a", 100.0), ("b", 300.0)] {
            let mut layer = MotionLayer::new(id, id, "VectorShape");
            layer.add_keyframe("x", 0.0, x);
            layer.add_keyframe("y", 0.0, 40.0);
            doc.add_layer(layer);
        }
        doc
    }

    #[test]
    fn disabled_handheld_leaves_frame_samples_unchanged() {
        let mut doc = two_layer_document();
        let plain = doc.frame_at(0.6);
        assert_eq!(doc.handheld, HandheldSettings::default());
        assert!(!doc.handheld.enabled);
        assert_eq!(doc.handheld.offset_at(0.6), (0.0, 0.0));
        doc.handheld.enabled = true;
        doc.handheld.amplitude_px = 0.0;
        assert_eq!(doc.frame_at(0.6).layers, plain.layers);
    }

    #[test]
    fn handheld_shifts_every_layer_together_and_is_deterministic() {
        let mut doc = two_layer_document();
        let base = doc.frame_at(0.6);
        doc.handheld = HandheldSettings {
            enabled: true,
            amplitude_px: 30.0,
            frequency_hz: 1.25,
            seed: 99,
        };
        let shifted = doc.frame_at(0.6);
        let (dx, dy) = doc.handheld.offset_at(0.6);
        assert_ne!((dx, dy), (0.0, 0.0));
        assert_eq!(shifted.layers.len(), base.layers.len());
        for (before, after) in base.layers.iter().zip(&shifted.layers) {
            assert!((after.x - before.x - dx).abs() < 1e-6);
            assert!((after.y - before.y - dy).abs() < 1e-6);
        }
        // Deterministic: re-sampling and a different seed both behave.
        assert_eq!(doc.frame_at(0.6).layers, shifted.layers);
        assert_eq!(
            (dx, dy),
            calculate_handheld_offset(0.6, 99, &doc.handheld.config())
        );
        let mut other = two_layer_document();
        other.handheld = HandheldSettings {
            seed: 7,
            ..doc.handheld
        };
        assert_ne!(other.frame_at(0.6).layers, shifted.layers);
        // Amplitude zero is identity even when enabled.
        assert_eq!(
            HandheldSettings {
                amplitude_px: 0.0,
                ..doc.handheld
            }
            .offset_at(0.6),
            (0.0, 0.0)
        );
    }

    #[test]
    fn shutter_settings_off_by_default_and_trailing_when_enabled() {
        let off = ShutterSettings::default();
        assert_eq!(off.fraction, 0.0);
        assert!(!off.is_enabled());
        assert_eq!(off.sample_times(1.0, 24.0), vec![1.0]);

        let on = ShutterSettings {
            fraction: 0.5,
            samples: 2,
        };
        assert!(on.is_enabled());
        let times = on.sample_times(1.0, 24.0);
        assert_eq!(times.len(), 2);
        assert!((times[0] - 1.0).abs() < 1e-12);
        assert!((times[1] - (1.0 - 0.5 * 0.5 / 24.0)).abs() < 1e-12);
        assert!(times.iter().all(|t| *t <= 1.0));

        // Invalid inputs fall back to single-sample.
        for bad in [
            ShutterSettings {
                fraction: f32::NAN,
                samples: 4,
            },
            ShutterSettings {
                fraction: 1.5,
                samples: 4,
            },
            ShutterSettings {
                fraction: 0.5,
                samples: 0,
            },
        ] {
            assert!(!bad.is_enabled());
            assert_eq!(bad.sample_times(1.0, 24.0), vec![1.0]);
        }
        assert_eq!(on.sample_times(1.0, 0.0), vec![1.0]);
        // Sample counts are clamped to the documented maximum.
        let greedy = ShutterSettings {
            fraction: 1.0,
            samples: u32::MAX,
        };
        assert_eq!(
            greedy.sample_times(1.0, 24.0).len(),
            MAX_SHUTTER_SAMPLES as usize
        );
    }

    #[test]
    fn procedural_settings_persistence_roundtrip_and_legacy_defaults() {
        let mut doc = two_layer_document();
        doc.layers[0].wiggle = LayerWiggleSettings {
            enabled: true,
            frequency_hz: 3.5,
            amplitude_px: 44.0,
            dimensions: WiggleDimensions::OneD,
            seed: 777,
            octaves: 3,
        };
        doc.shutter = ShutterSettings {
            fraction: 0.75,
            samples: 6,
        };
        doc.handheld = HandheldSettings {
            enabled: true,
            amplitude_px: 9.0,
            frequency_hz: 1.1,
            seed: 5,
        };
        let bytes = save_motion(&doc).expect("save motion");
        let loaded = load_motion(&bytes).expect("load motion");
        assert_eq!(loaded, doc);

        // Legacy payloads without the new fields load with defaults.
        let mut legacy = serde_json::to_value(&doc).expect("serialize doc");
        let object = legacy.as_object_mut().expect("doc object");
        object.remove("shutter");
        object.remove("handheld");
        object
            .get_mut("layers")
            .and_then(|layers| layers.as_array_mut())
            .expect("layers array")
            .iter_mut()
            .for_each(|layer| {
                layer
                    .as_object_mut()
                    .expect("layer object")
                    .remove("wiggle");
            });
        let loaded_legacy: CompositionDocument =
            serde_json::from_value(legacy).expect("decode legacy doc");
        assert_eq!(loaded_legacy.shutter, ShutterSettings::default());
        assert_eq!(loaded_legacy.handheld, HandheldSettings::default());
        assert!(loaded_legacy
            .layers
            .iter()
            .all(|layer| layer.wiggle == LayerWiggleSettings::default()));
        // And legacy-default documents render like the plain keyframed doc.
        assert_eq!(
            loaded_legacy.frame_at(0.25).layers,
            two_layer_document().frame_at(0.25).layers
        );
    }
}
