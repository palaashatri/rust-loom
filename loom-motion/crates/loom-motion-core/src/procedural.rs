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

/// Persisted per-layer time remap. The default is disabled, so projects
/// saved before this field existed sample identically. When enabled,
/// layer-local time is shifted by `offset_secs`, multiplied by `speed`,
/// and resolved into `[0, layer duration]` by `mode` via
/// [`crate::remap_source_time`]; every animated property (keyframed
/// channels and wiggle) then samples at that source time. Layer
/// visibility still follows composition-local time.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct LayerTimeRemapSettings {
    /// Master switch; disabled settings are the identity mapping.
    #[serde(default)]
    pub enabled: bool,
    /// Source-time multiplier forwarded to `remap_source_time`.
    #[serde(default = "default_time_remap_speed")]
    pub speed: f32,
    /// Seconds added to composition-local time before speed and mode
    /// resolution; negative results clamp to zero.
    #[serde(default)]
    pub offset_secs: f32,
    /// How scaled source time resolves past the source duration.
    #[serde(default)]
    pub mode: crate::TimeRemapMode,
}

fn default_time_remap_speed() -> f32 {
    1.0
}

impl Default for LayerTimeRemapSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            speed: default_time_remap_speed(),
            offset_secs: 0.0,
            mode: crate::TimeRemapMode::default(),
        }
    }
}

impl LayerTimeRemapSettings {
    /// The first composition-local time that samples `source_secs`, the
    /// inverse of [`Self::source_time`]; `None` when it is never sampled.
    pub fn local_time(&self, source_secs: f32, source_duration_secs: f32) -> Option<f32> {
        // The same settings `source_time` ignores are the identity here too.
        if !self.enabled
            || !source_duration_secs.is_finite()
            || source_duration_secs <= 0.0
            || !self.speed.is_finite()
            || self.speed <= 0.0
            || !self.offset_secs.is_finite()
        {
            return Some(source_secs);
        }
        if !source_secs.is_finite() || !(0.0..=source_duration_secs).contains(&source_secs) {
            return None;
        }
        // The pre-roll (`local + offset < 0`) clamps to source zero, so
        // only sample times at or after `lower` reach non-zero source.
        let lower = if source_secs > 0.0 {
            (-self.offset_secs).max(0.0)
        } else {
            0.0
        };
        if source_secs == 0.0 && self.offset_secs <= 0.0 {
            // The clamped pre-roll starts at local zero and holds source zero.
            return Some(0.0);
        }
        let at = |scaled: f32| scaled / self.speed - self.offset_secs;
        let period = source_duration_secs / self.speed;
        // Smallest candidate in `class` that is at or after `lower`.
        let first_from_lower = |class: f32, cycle: f32| lower + (class - lower).rem_euclid(cycle);
        let time = match self.mode {
            crate::TimeRemapMode::Hold => {
                // Upper plateau: held from local zero once already past the end.
                if source_secs >= source_duration_secs {
                    at(source_secs).max(0.0)
                } else {
                    at(source_secs)
                }
            }
            // The sampler wraps to `[0, duration)`, so the exact end is never sampled.
            crate::TimeRemapMode::Loop if source_secs >= source_duration_secs => return None,
            crate::TimeRemapMode::Loop => first_from_lower(at(source_secs), period),
            crate::TimeRemapMode::PingPong => {
                let bounce = 2.0 * period;
                let out = first_from_lower(at(source_secs), bounce);
                let back = first_from_lower(at(2.0 * source_duration_secs - source_secs), bounce);
                out.min(back)
            }
        };
        (time >= 0.0).then_some(time)
    }

    /// Source-local time for composition-local time
    /// `comp_local_secs` within a source of `source_duration_secs`.
    /// Disabled settings and unusable speed/offset/duration values
    /// return `comp_local_secs` unchanged (identity fallback).
    pub fn source_time(&self, comp_local_secs: f32, source_duration_secs: f32) -> f32 {
        if !self.enabled {
            return comp_local_secs;
        }
        if !comp_local_secs.is_finite()
            || !source_duration_secs.is_finite()
            || source_duration_secs <= 0.0
            || !self.speed.is_finite()
            || self.speed <= 0.0
            || !self.offset_secs.is_finite()
        {
            return comp_local_secs;
        }
        let input = (comp_local_secs + self.offset_secs).max(0.0);
        crate::remap_source_time(
            f64::from(input),
            f64::from(source_duration_secs),
            f64::from(self.speed),
            self.mode,
        )
        .map(|time| time as f32)
        .unwrap_or(comp_local_secs)
    }
}

/// Time remapping modes for looping source content.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TimeRemapMode {
    /// Play once then hold last frame past duration.
    #[default]
    Hold,
    /// Wrap modulo duration.
    Loop,
    /// Bounce back and forth across [0, duration].
    PingPong,
}

/// Maps composition time to source time under a remap mode with speed multiplier.
///
/// Source time is `comp_time_seconds * speed`, then resolved by `mode` into
/// `[0, source_duration_seconds]`. Returns an error unless `comp_time_seconds` is finite and
/// non-negative and both `source_duration_seconds` and `speed` are finite and positive.
pub fn remap_source_time(
    comp_time_seconds: f64,
    source_duration_seconds: f64,
    speed: f64,
    mode: TimeRemapMode,
) -> Result<f64, String> {
    if !source_duration_seconds.is_finite() || source_duration_seconds <= 0.0 {
        return Err("source duration must be finite and greater than zero".into());
    }
    if !speed.is_finite() || speed <= 0.0 {
        return Err("speed must be finite and greater than zero".into());
    }
    if !comp_time_seconds.is_finite() || comp_time_seconds < 0.0 {
        return Err("composition time must be finite and non-negative".into());
    }

    let t_src = comp_time_seconds * speed;
    Ok(match mode {
        TimeRemapMode::Hold => t_src.clamp(0.0, source_duration_seconds),
        TimeRemapMode::Loop => t_src % source_duration_seconds,
        TimeRemapMode::PingPong => {
            // Triangle wave over period 2*duration mapping into [0, duration].
            let period = 2.0 * source_duration_seconds;
            let phase = t_src % period;
            if phase <= source_duration_seconds {
                phase
            } else {
                period - phase
            }
        }
    })
}

/// Maximum live particles one emitter layer may emit per frame. Sampled
/// particles and SVG export both stop at this count.
pub const MAX_PARTICLE_COUNT: usize = 2000;

/// Fixed simulation step for emitter sampling. Sampling always advances
/// in whole steps of this size, so a given local time yields a given
/// step count and identical particles on every call.
pub const PARTICLE_STEP_SECS: f32 = 1.0 / 60.0;

/// One live particle at a sampled time, positioned relative to its
/// layer's sampled origin (the layer sample `x`/`y`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SampledParticle {
    /// X offset from the layer origin in composition pixels.
    pub x: f32,
    /// Y offset from the layer origin in composition pixels.
    pub y: f32,
    /// Render radius in pixels.
    pub radius_px: f32,
    /// Remaining-life fraction in `[0, 1]`; fresh particles are opaque.
    pub opacity: f32,
}

/// Persisted per-layer particle-emitter behavior. The default is
/// disabled, so projects saved before this field existed emit nothing.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LayerEmitterSettings {
    /// Master switch; disabled settings emit no particles.
    #[serde(default)]
    pub enabled: bool,
    /// Particles born per second.
    #[serde(default = "default_emitter_birth_rate")]
    pub birth_rate: f32,
    /// Particle lifetime in seconds (clamped to 60s in simulation).
    #[serde(default = "default_emitter_lifetime_secs")]
    pub lifetime_secs: f32,
    /// Half-angle emission cone spread in degrees.
    #[serde(default = "default_emitter_velocity_spread_degrees")]
    pub velocity_spread_degrees: f32,
    /// Initial speed in px/s.
    #[serde(default = "default_emitter_speed_px_per_sec")]
    pub speed_px_per_sec: f32,
    /// Emission direction in degrees (0 = +x, 90 = up).
    #[serde(default = "default_emitter_direction_degrees")]
    pub direction_degrees: f32,
    /// Downward acceleration in px/s^2 (screen space, +y down).
    #[serde(default = "default_emitter_gravity")]
    pub gravity_px_per_sec2: f32,
    /// Particle radius in pixels.
    #[serde(default = "default_emitter_size_px")]
    pub size_px: f32,
    /// Fill color as `#RRGGBB`; invalid values render as the accent.
    #[serde(default = "default_emitter_color")]
    pub color: String,
    /// Deterministic seed folded into each simulation step index.
    #[serde(default = "default_emitter_seed")]
    pub seed: u64,
    /// Live-particle cap (additionally clamped to
    /// [`MAX_PARTICLE_COUNT`]); excess newborn particles are dropped.
    #[serde(default = "default_emitter_max_particles")]
    pub max_particles: u32,
}

fn default_emitter_birth_rate() -> f32 {
    60.0
}

fn default_emitter_lifetime_secs() -> f32 {
    1.5
}

fn default_emitter_velocity_spread_degrees() -> f32 {
    25.0
}

fn default_emitter_speed_px_per_sec() -> f32 {
    120.0
}

fn default_emitter_direction_degrees() -> f32 {
    90.0
}

fn default_emitter_gravity() -> f32 {
    200.0
}

fn default_emitter_size_px() -> f32 {
    6.0
}

fn default_emitter_color() -> String {
    "#b86f4b".to_string()
}

fn default_emitter_seed() -> u64 {
    42
}

fn default_emitter_max_particles() -> u32 {
    500
}

impl Default for LayerEmitterSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            birth_rate: default_emitter_birth_rate(),
            lifetime_secs: default_emitter_lifetime_secs(),
            velocity_spread_degrees: default_emitter_velocity_spread_degrees(),
            speed_px_per_sec: default_emitter_speed_px_per_sec(),
            direction_degrees: default_emitter_direction_degrees(),
            gravity_px_per_sec2: default_emitter_gravity(),
            size_px: default_emitter_size_px(),
            color: default_emitter_color(),
            seed: default_emitter_seed(),
            max_particles: default_emitter_max_particles(),
        }
    }
}

impl LayerEmitterSettings {
    /// Validated `#RRGGBB` fill; malformed colors fall back to the
    /// frame accent so hand-edited projects cannot inject SVG markup.
    pub fn color_hex(&self) -> String {
        let valid = self.color.len() == 7
            && self.color.starts_with('#')
            && self.color[1..].chars().all(|c| c.is_ascii_hexdigit());
        if valid {
            self.color.clone()
        } else {
            default_emitter_color()
        }
    }

    /// Sanitized engine configuration forwarded to
    /// [`crate::step_particles`]. Non-finite values fall back to neutral
    /// ones, lifetime clamps to 60s, spread to `[0, 180]` degrees, and
    /// the birth rate to at most [`MAX_PARTICLE_COUNT`] spawns per step
    /// so a hand-edited project cannot force unbounded simulation.
    pub fn engine_config(&self) -> crate::ParticleEmitterConfig {
        crate::ParticleEmitterConfig {
            emission_rate: finite_or(self.birth_rate, 0.0)
                .clamp(0.0, MAX_PARTICLE_COUNT as f32 / PARTICLE_STEP_SECS),
            direction_degrees: finite_or(self.direction_degrees, 90.0),
            spread_degrees: finite_or(self.velocity_spread_degrees, 0.0).clamp(0.0, 180.0),
            speed: finite_or(self.speed_px_per_sec, 0.0).max(0.0),
            gravity: finite_or(self.gravity_px_per_sec2, 0.0),
            life: finite_or(self.lifetime_secs, 0.0).clamp(0.0, 60.0),
        }
    }

    /// Live particles at layer-local time `local_time_secs`, relative to
    /// the layer origin. Deterministic: advances the fixed
    /// [`PARTICLE_STEP_SECS`] simulation with absolute step indices and
    /// cumulative births, folding `seed` into each step index. The
    /// replay may restart at the live window only while the particle
    /// cap cannot bind; a binding cap replays from step 0 because
    /// admission history before the window decides which newborns were
    /// dropped. Disabled settings, non-positive birth
    /// rate/lifetime, and times before the first step yield no
    /// particles. The result never exceeds `max_particles` (clamped to
    /// [`MAX_PARTICLE_COUNT`]); newborn excess is dropped after each
    /// step, keeping the earliest live particles.
    pub fn particles_at(&self, local_time_secs: f32) -> Vec<SampledParticle> {
        if !self.enabled
            || !local_time_secs.is_finite()
            || local_time_secs < 0.0
            || !self.birth_rate.is_finite()
            || self.birth_rate <= 0.0
            || !self.lifetime_secs.is_finite()
            || self.lifetime_secs <= 0.0
        {
            return Vec::new();
        }
        let max_particles = usize::try_from(self.max_particles)
            .unwrap_or(0)
            .min(MAX_PARTICLE_COUNT);
        if max_particles == 0 {
            return Vec::new();
        }
        let config = self.engine_config();
        if config.life <= 0.0 || config.emission_rate <= 0.0 {
            return Vec::new();
        }
        // One consistent 60 Hz clock: multiply by exact 60 instead of
        // dividing by the f32-rounded step, plus a small boundary
        // tolerance for f32 timestamp representation error, so frame
        // boundaries land on the correct step count.
        let steps_total = (f64::from(local_time_secs) * 60.0 + 1e-3).floor().max(0.0) as u64;
        if steps_total == 0 {
            return Vec::new();
        }
        let live_steps = (f64::from(config.life) * 60.0).ceil() as u64 + 2;
        // Replaying only the live window from empty is exact only while
        // the particle cap cannot bind: once it can, which newborns were
        // dropped depends on the population before the window, so replay
        // from step 0. The no-cap population bound is births over the
        // live window, i.e. about rate * (life + a few steps).
        let cap_can_bind = f64::from(config.emission_rate)
            * (f64::from(config.life) + 3.0 * f64::from(PARTICLE_STEP_SECS))
            + 1.0
            > max_particles as f64;
        let start_step = if cap_can_bind {
            0
        } else {
            steps_total.saturating_sub(live_steps)
        };
        let mut particles: Vec<crate::Particle> = Vec::new();
        for step in start_step..steps_total {
            // Births from cumulative emission at this absolute step, so
            // fractional rates (15/s, 90/s at 60 Hz) emit at their rate
            // instead of rounding per step; seeding stays absolute.
            let rate = f64::from(config.emission_rate);
            let step_secs = f64::from(PARTICLE_STEP_SECS);
            let births = (rate * (step + 1) as f64 * step_secs).round()
                - (rate * step as f64 * step_secs).round();
            crate::step_particles_with_births(
                &mut particles,
                &config,
                PARTICLE_STEP_SECS,
                self.seed.wrapping_add(step),
                births.max(0.0) as usize,
            );
            if particles.len() > max_particles {
                particles.truncate(max_particles);
            }
        }
        let radius = finite_or(self.size_px, 0.0).clamp(0.0, 128.0);
        particles
            .into_iter()
            .filter_map(|particle| {
                if !particle.x.is_finite() || !particle.y.is_finite() {
                    return None;
                }
                let opacity = if particle.max_life > 0.0 {
                    (particle.life / particle.max_life).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                Some(SampledParticle {
                    x: particle.x,
                    y: particle.y,
                    radius_px: radius,
                    opacity,
                })
            })
            .take(MAX_PARTICLE_COUNT)
            .collect()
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

    fn emitter_layer(seed: u64) -> MotionLayer {
        let mut layer = MotionLayer::new("emitter", "Emitter", "ParticleEmitter");
        layer.start_time = 1.0;
        layer.duration = 10.0;
        layer.add_keyframe("x", 0.0, 960.0);
        layer.add_keyframe("y", 0.0, 540.0);
        layer.emitter = LayerEmitterSettings {
            enabled: true,
            birth_rate: 120.0,
            lifetime_secs: 0.5,
            velocity_spread_degrees: 40.0,
            speed_px_per_sec: 120.0,
            direction_degrees: 90.0,
            gravity_px_per_sec2: 200.0,
            size_px: 6.0,
            color: "#b86f4b".to_string(),
            seed,
            max_particles: 500,
        };
        layer
    }

    #[test]
    fn particle_emitter_deterministic_seed_and_birth_death_windows() {
        let settings = emitter_layer(42).emitter;
        // Before the first fixed step no particle has been born.
        assert!(settings.particles_at(0.0).is_empty());
        let early = settings.particles_at(0.25);
        assert!(
            !early.is_empty() && early.len() <= 30,
            "count {}",
            early.len()
        );
        // Same local time reproduces identical particles.
        assert_eq!(early, settings.particles_at(0.25));
        // Direction 90 launches upward, so some particles sit above origin.
        assert!(early.iter().any(|particle| particle.y < 0.0));
        assert!(early
            .iter()
            .all(|particle| particle.radius_px == 6.0 && (0.0..=1.0).contains(&particle.opacity)));
        // A different seed keeps the count but changes trajectories.
        let mut other_settings = settings.clone();
        other_settings.seed = 43;
        let other_seed = other_settings.particles_at(0.25);
        assert_eq!(early.len(), other_seed.len());
        assert_ne!(early, other_seed);

        let layer = emitter_layer(42);
        // Before the layer starts the sample is invisible with no particles.
        let before = layer.sample(0.5);
        assert!(!before.visible && before.particles.is_empty());
        // Inside the window the sample embeds the simulated particles.
        assert_eq!(layer.sample(1.25).particles, early);
        // Emitter off means empty at every time.
        let mut off = emitter_layer(42);
        off.emitter.enabled = false;
        assert!(off.sample(1.25).particles.is_empty());
        assert!(!LayerEmitterSettings::default().enabled);
        // Death caps the steady-state population near birth_rate*lifetime.
        let steady = settings.particles_at(2.0);
        assert!(
            !steady.is_empty() && steady.len() <= 62,
            "steady count {}",
            steady.len()
        );
        // The per-layer cap and the global emitted cap both hold.
        let mut capped = settings.clone();
        capped.max_particles = 5;
        assert!(capped.particles_at(1.0).len() <= 5);
        let mut greedy = settings.clone();
        greedy.birth_rate = 1.0e9;
        greedy.max_particles = u32::MAX;
        assert!(greedy.particles_at(1.0).len() <= MAX_PARTICLE_COUNT);
        // Non-finite rates emit nothing.
        let mut bad = settings.clone();
        bad.birth_rate = f32::NAN;
        assert!(bad.particles_at(1.0).is_empty());
    }

    #[test]
    fn particle_clock_lands_on_frame_boundaries() {
        let mut settings = emitter_layer(7).emitter;
        settings.birth_rate = 60.0;
        settings.lifetime_secs = 5.0;
        settings.max_particles = 500;
        for frame in 1..=4_u32 {
            let at = settings.particles_at(frame as f32 / 60.0);
            assert_eq!(at.len(), frame as usize, "frame {frame}");
        }
        assert_eq!(
            settings.particles_at(1.0).len(),
            60,
            "one second is step 60"
        );
    }

    #[test]
    fn particle_fractional_rates_emit_at_configured_rate() {
        let mut settings = emitter_layer(7).emitter;
        settings.lifetime_secs = 5.0;
        settings.max_particles = 500;
        settings.birth_rate = 15.0;
        assert_eq!(settings.particles_at(2.0).len(), 30, "15/s over 2 s");
        settings.birth_rate = 90.0;
        assert_eq!(settings.particles_at(2.0).len(), 180, "90/s over 2 s");
    }

    #[test]
    fn particle_cap_replay_matches_full_history() {
        // Rate 600/s with a 5 s life saturates the 500 cap; replaying
        // only the live window from empty keeps different particles.
        let mut settings = emitter_layer(7).emitter;
        settings.birth_rate = 600.0;
        settings.lifetime_secs = 5.0;
        settings.max_particles = 500;
        let sampled = settings.particles_at(6.0);
        let config = settings.engine_config();
        let mut particles: Vec<crate::Particle> = Vec::new();
        for step in 0..360_u64 {
            let rate = f64::from(config.emission_rate);
            let step_secs = f64::from(PARTICLE_STEP_SECS);
            let births = (rate * (step + 1) as f64 * step_secs).round()
                - (rate * step as f64 * step_secs).round();
            crate::step_particles_with_births(
                &mut particles,
                &config,
                PARTICLE_STEP_SECS,
                settings.seed.wrapping_add(step),
                births.max(0.0) as usize,
            );
            particles.truncate(500);
        }
        let radius = finite_or(settings.size_px, 0.0).clamp(0.0, 128.0);
        let expected: Vec<SampledParticle> = particles
            .into_iter()
            .map(|particle| {
                let opacity = if particle.max_life > 0.0 {
                    (particle.life / particle.max_life).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                SampledParticle {
                    x: particle.x,
                    y: particle.y,
                    radius_px: radius,
                    opacity,
                }
            })
            .collect();
        assert_eq!(sampled, expected);
    }

    fn remapped_layer() -> MotionLayer {
        let mut layer = MotionLayer::new("layer", "Layer", "VectorShape");
        layer.start_time = 1.0;
        layer.duration = 2.0;
        layer.add_keyframe("x", 0.0, 0.0);
        layer.add_keyframe("x", 2.0, 200.0);
        layer.add_keyframe("y", 0.0, 40.0);
        layer.add_keyframe("y", 2.0, 80.0);
        layer.add_keyframe("opacity", 0.0, 1.0);
        layer.add_keyframe("opacity", 2.0, 0.5);
        layer.add_keyframe("scale", 0.0, 1.0);
        layer.add_keyframe("scale", 2.0, 2.0);
        layer.add_keyframe("rotation", 0.0, 0.0);
        layer.add_keyframe("rotation", 2.0, 90.0);
        layer
    }

    #[test]
    fn time_remap_disabled_identity_and_enabled_matches_direct_sampling() {
        let plain = remapped_layer();
        assert_eq!(plain.time_remap, LayerTimeRemapSettings::default());
        // Disabled ignores speed/offset/mode entirely.
        let mut junk = plain.clone();
        junk.time_remap = LayerTimeRemapSettings {
            enabled: false,
            speed: 9.0,
            offset_secs: 3.0,
            mode: crate::TimeRemapMode::Loop,
        };
        for t in [1.0, 1.37, 2.5] {
            assert_eq!(junk.sample(t), plain.sample(t));
        }

        // Hold at 2x: comp local 0.5 samples source local 1.0, exactly
        // like the plain layer at comp time start+1.0 (both visible).
        let mut held = plain.clone();
        held.time_remap = LayerTimeRemapSettings {
            enabled: true,
            speed: 2.0,
            offset_secs: 0.0,
            mode: crate::TimeRemapMode::Hold,
        };
        assert_eq!(held.sample(1.5), plain.sample(2.0));
        // Past the source the held layer shows the last keyframe values.
        let held_end = held.sample(2.9);
        assert_eq!(
            (held_end.x, held_end.y, held_end.scale, held_end.rotation),
            (200.0, 80.0, 2.0, 90.0)
        );
        let transform = crate::sample_layer_transform(&held, 2.0);
        assert_eq!(
            (
                transform.x,
                transform.y,
                transform.scale,
                transform.rotation_degrees
            ),
            (200.0, 80.0, 2.0, 90.0)
        );

        // Loop with a 0.5s offset: comp local 1.5 -> input 2.0 -> source 0.
        let mut looped = plain.clone();
        looped.time_remap = LayerTimeRemapSettings {
            enabled: true,
            speed: 1.0,
            offset_secs: 0.5,
            mode: crate::TimeRemapMode::Loop,
        };
        assert_eq!(looped.sample(2.5), plain.sample(1.0));

        // PingPong mirrors through the settings mapping directly.
        let ping = LayerTimeRemapSettings {
            enabled: true,
            speed: 1.0,
            offset_secs: 0.0,
            mode: crate::TimeRemapMode::PingPong,
        };
        assert_eq!(ping.source_time(2.5, 2.0), 1.5);
        assert_eq!(ping.source_time(3.0, 2.0), 1.0);

        // Wiggle follows the remapped clock too.
        let wiggle = LayerWiggleSettings {
            enabled: true,
            amplitude_px: 30.0,
            ..LayerWiggleSettings::default()
        };
        let mut held_wiggle = held.clone();
        held_wiggle.wiggle = wiggle;
        let mut plain_wiggle = plain.clone();
        plain_wiggle.wiggle = wiggle;
        assert_eq!(held_wiggle.sample(1.5), plain_wiggle.sample(2.0));

        // Enabled but unusable speed falls back to identity sampling.
        let mut bad = plain.clone();
        bad.time_remap = LayerTimeRemapSettings {
            enabled: true,
            speed: 0.0,
            offset_secs: 0.0,
            mode: crate::TimeRemapMode::Hold,
        };
        assert_eq!(bad.sample(1.5), plain.sample(1.5));
    }

    #[test]
    fn emitter_and_time_remap_persistence_roundtrip_and_legacy_defaults() {
        let mut doc = two_layer_document();
        doc.layers[0].emitter = LayerEmitterSettings {
            enabled: true,
            birth_rate: 180.0,
            lifetime_secs: 0.75,
            velocity_spread_degrees: 55.0,
            speed_px_per_sec: 150.0,
            direction_degrees: 45.0,
            gravity_px_per_sec2: 320.0,
            size_px: 9.0,
            color: "#12abef".to_string(),
            seed: 777,
            max_particles: 250,
        };
        doc.layers[0].time_remap = LayerTimeRemapSettings {
            enabled: true,
            speed: 1.5,
            offset_secs: 0.25,
            mode: crate::TimeRemapMode::Loop,
        };
        doc.layers[1].emitter.color = "not-a-color".to_string();
        let bytes = save_motion(&doc).expect("save motion");
        let loaded = load_motion(&bytes).expect("load motion");
        assert_eq!(loaded, doc);
        assert_eq!(loaded.layers[0].emitter.color_hex(), "#12abef");
        assert_eq!(loaded.layers[1].emitter.color_hex(), "#b86f4b");

        // Empty settings objects decode to the documented defaults.
        let emitter_default: LayerEmitterSettings =
            serde_json::from_value(serde_json::json!({})).expect("decode emitter defaults");
        assert_eq!(emitter_default, LayerEmitterSettings::default());
        let remap_default: LayerTimeRemapSettings =
            serde_json::from_value(serde_json::json!({})).expect("decode remap defaults");
        assert_eq!(remap_default, LayerTimeRemapSettings::default());

        // Legacy payloads without the fields load disabled and render
        // exactly like the plain keyframed document.
        let mut legacy = serde_json::to_value(&doc).expect("serialize doc");
        legacy
            .as_object_mut()
            .expect("doc object")
            .get_mut("layers")
            .and_then(|layers| layers.as_array_mut())
            .expect("layers array")
            .iter_mut()
            .for_each(|layer| {
                let object = layer.as_object_mut().expect("layer object");
                object.remove("emitter");
                object.remove("time_remap");
            });
        let loaded_legacy: CompositionDocument =
            serde_json::from_value(legacy).expect("decode legacy doc");
        assert!(loaded_legacy
            .layers
            .iter()
            .all(|layer| layer.emitter == LayerEmitterSettings::default()
                && layer.time_remap == LayerTimeRemapSettings::default()));
        assert_eq!(
            loaded_legacy.frame_at(0.25).layers,
            two_layer_document().frame_at(0.25).layers
        );
    }

    #[test]
    fn time_remap_local_time_is_first_forward_sample() {
        // Brute force: the inverse must return the first grid time whose
        // forward sample equals the source time. Speeds, offsets and sources
        // are multiples of 0.25 so every answer lies on the 1/64 grid.
        let duration = 4.0_f32;
        let step = 1.0_f32 / 64.0;
        let modes = [
            crate::TimeRemapMode::Hold,
            crate::TimeRemapMode::Loop,
            crate::TimeRemapMode::PingPong,
        ];
        for mode in modes {
            for speed in [0.5_f32, 1.0, 2.0, 4.0] {
                for offset in [-2.0_f32, -0.5, 0.0, 0.5, 2.0, 5.0] {
                    let settings = LayerTimeRemapSettings {
                        enabled: true,
                        speed,
                        offset_secs: offset,
                        mode,
                    };
                    for source in [0.0_f32, 0.5, 1.0, 2.0, 2.5, 3.0, 3.5, 4.0] {
                        let brute =
                            (0..=(24 * 64))
                                .map(|index| index as f32 * step)
                                .find(|&time| {
                                    (settings.source_time(time, duration) - source).abs() < 1e-4
                                });
                        let inverse = settings.local_time(source, duration);
                        match (brute, inverse) {
                            (Some(first), Some(found)) => assert!(
                                (first - found).abs() < 1e-4,
                                "{mode:?} speed {speed} offset {offset} source {source}: \
                                 inverse {found} but first sample {first}"
                            ),
                            (None, None) => {}
                            (first, found) => panic!(
                                "{mode:?} speed {speed} offset {offset} source {source}: \
                                 inverse {found:?} but first sample {first:?}"
                            ),
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn time_remap_inverse_matches_documented_endpoints() {
        let settings = |speed, offset_secs, mode| LayerTimeRemapSettings {
            enabled: true,
            speed,
            offset_secs,
            mode,
        };
        // Loop never samples its exact endpoint, so that key gets no marker
        // and the zero key keeps its own distinct marker.
        let loop_plain = settings(1.0, 0.0, crate::TimeRemapMode::Loop);
        assert_eq!(loop_plain.local_time(4.0, 4.0), None);
        assert_eq!(loop_plain.local_time(0.0, 4.0), Some(0.0));
        // Hold plateaus are sampled from local zero onward.
        let hold_late = settings(1.0, 5.0, crate::TimeRemapMode::Hold);
        assert_eq!(hold_late.local_time(4.0, 4.0), Some(0.0));
        let hold_early = settings(1.0, -2.0, crate::TimeRemapMode::Hold);
        assert_eq!(hold_early.local_time(0.0, 4.0), Some(0.0));
        // Pre-roll must not supply a local time that samples a different source.
        for mode in [crate::TimeRemapMode::Loop, crate::TimeRemapMode::PingPong] {
            let pre_roll = settings(4.0, -2.0, mode);
            assert_eq!(pre_roll.local_time(2.0, 4.0), Some(2.5));
            assert_eq!(pre_roll.source_time(2.5, 4.0), 2.0);
        }
    }
}
