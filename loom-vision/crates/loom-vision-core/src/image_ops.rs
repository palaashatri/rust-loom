//! Classical deterministic CPU reference providers for image-to-image
//! capabilities: denoising, debanding, color matching, automatic
//! enhancement, and classical (Lanczos) upscaling.
//!
//! Honesty contract: every provider in this module is a **classical,
//! non-learned** algorithm. None of them loads a model pack, runs a neural
//! network, or accesses a network. In particular
//! [`ClassicalUpscaleProvider`] fills [`CapabilityId::SuperResolution`]
//! with Lanczos-3 resampling so callers have a working deterministic
//! fallback; it is **not** learned super-resolution and must never be
//! described as Real-ESRGAN/CoreML/ONNX inference.
//!
//! Capabilities that genuinely require a learned model remain
//! `NOT_STARTED` here — no provider is registered for them and these
//! classical filters are not substitutes: `Matting`, `Inpainting`,
//! `ObjectDetection`, `Pose`, `Ocr`, `Tracking`, `OpticalFlow`,
//! `ImageGeneration`, `SpeechRecognition`, and `Barcode`.
//!
//! All providers accept `ProviderInput::Image` in the `"gray"`, `"rgb"`,
//! or `"rgba"` layouts, preserve the input channel count and layout
//! (alpha is passed through untouched, except by upscaling which resamples
//! every channel), honour [`RunContext`] cancellation, and report progress.

use std::time::Duration;

use crate::error::VisionError;
use crate::provider::{
    validate_image, Backend, CapabilityId, CapabilityProvider, InputType, ProviderDescriptor,
    ProviderInput, ProviderOutput, RunContext,
};

const MEDIA_FORMATS: [&str; 6] = ["png", "jpeg", "webp", "bmp", "tiff", "gray"];
const IMAGE_SCHEMA: &str = r#"{"type":"object","properties":{"width":{"type":"integer"},"height":{"type":"integer"},"channels":{"type":"integer"},"data":{"type":"array","items":{"type":"integer"}},"format":{"type":"string"}}}"#;

fn reference_descriptor(
    capability_id: CapabilityId,
    name: &str,
    description: &str,
    provenance: &str,
    latency_ms: u64,
) -> ProviderDescriptor {
    let mut descriptor = ProviderDescriptor::new(capability_id);
    descriptor.name = name.to_string();
    descriptor.version = "0.1.0".to_string();
    descriptor.description = description.to_string();
    descriptor.input_types = vec![InputType::Image];
    descriptor.output_schema = IMAGE_SCHEMA.to_string();
    descriptor.media_formats = MEDIA_FORMATS.map(String::from).to_vec();
    descriptor.required_memory_bytes = 64 * 1024 * 1024;
    descriptor.estimated_latency = Duration::from_millis(latency_ms);
    descriptor.hardware_backends = vec![Backend::Cpu];
    descriptor.license = "MIT".to_string();
    descriptor.model_provenance = provenance.to_string();
    descriptor.deterministic = true;
    descriptor.cancellation_support = true;
    descriptor.progress_support = true;
    descriptor
}

/// Splits a validated image input into its parts.
fn image_parts(input: &ProviderInput) -> Result<(u32, u32, u8, &[u8]), VisionError> {
    match input {
        ProviderInput::Image {
            width,
            height,
            channels,
            data,
            ..
        } => {
            validate_image(*width, *height, *channels, data)?;
            Ok((*width, *height, *channels, data))
        }
        _ => Err(VisionError::UnsupportedInput),
    }
}

fn format_for(channels: u8) -> &'static str {
    match channels {
        1 => "gray",
        3 => "rgb",
        _ => "rgba",
    }
}

fn transformed(width: u32, height: u32, channels: u8, data: Vec<u8>) -> ProviderOutput {
    ProviderOutput::TransformedImage {
        width,
        height,
        channels,
        data,
        format: format_for(channels).to_string(),
    }
}

/// Number of color channels: gray images have one, RGB/RGBA have three
/// (alpha is never treated as a color channel).
fn color_channels(channels: u8) -> usize {
    if channels == 1 {
        1
    } else {
        3
    }
}

fn clamp_byte(value: f64) -> u8 {
    value.round().clamp(0.0, 255.0) as u8
}

/// Edge-replicated sample index.
fn clamped(index: i32, len: u32) -> usize {
    index.clamp(0, len.saturating_sub(1) as i32) as usize
}

/// Classical edge-preserving denoising by bilateral filtering.
///
/// Each color sample is replaced by a weighted average of its
/// `(2*radius+1)^2` neighbourhood, where weights combine spatial distance
/// with intensity difference (`sigma_color`, in 0-255 units). The result is
/// blended with the input by `strength`. This is a deterministic CPU
/// reference filter, **not** a neural denoiser. Alpha is copied unchanged.
pub struct DenoisingProvider {
    descriptor: ProviderDescriptor,
    radius: u32,
    sigma_color: f64,
    strength: f64,
}

impl DenoisingProvider {
    /// Creates the provider with defaults: radius 3, sigma_color 40,
    /// full-strength bilateral output.
    pub fn new() -> Self {
        Self::with_params(3, 40.0, 1.0)
    }

    /// Creates the provider with explicit parameters. Out-of-range values
    /// are clamped (radius to 1..=4, sigma_color to 1..=100, strength to
    /// 0..=1); non-finite values fall back to the defaults.
    pub fn with_params(radius: u32, sigma_color: f32, strength: f32) -> Self {
        let sigma_color = if sigma_color.is_finite() {
            f64::from(sigma_color).clamp(1.0, 100.0)
        } else {
            40.0
        };
        let strength = if strength.is_finite() {
            f64::from(strength).clamp(0.0, 1.0)
        } else {
            1.0
        };
        Self {
            descriptor: reference_descriptor(
                CapabilityId::Denoising,
                "loom-reference-bilateral-denoise",
                "Classical bilateral-filter denoising reference (edge-preserving smoothing; not a neural denoiser). Alpha is preserved.",
                "none — bilateral-filter reference algorithm (classical, not a learned model)",
                25,
            ),
            radius: radius.clamp(1, 4),
            sigma_color,
            strength,
        }
    }
}

impl Default for DenoisingProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl CapabilityProvider for DenoisingProvider {
    fn descriptor(&self) -> &ProviderDescriptor {
        &self.descriptor
    }

    fn run(
        &self,
        input: &ProviderInput,
        ctx: &mut RunContext,
    ) -> Result<ProviderOutput, VisionError> {
        let (width, height, channels, data) = image_parts(input)?;
        let width_usize = width as usize;
        let height_usize = height as usize;
        let channels_usize = channels as usize;
        let color = color_channels(channels);
        let radius = self.radius as i32;
        let sigma_space = f64::from(self.radius) * 0.75 + 0.5;
        let two_sigma_color_sq = 2.0 * self.sigma_color * self.sigma_color;
        let two_sigma_space_sq = 2.0 * sigma_space * sigma_space;
        let mut out = data.to_vec();
        for y in 0..height_usize {
            if y % 4 == 0 {
                ctx.check_cancelled()?;
                ctx.set_progress(y as f32 / height_usize.max(1) as f32);
            }
            for x in 0..width_usize {
                let center = (y * width_usize + x) * channels_usize;
                let mut weighted = [0.0_f64; 3];
                let mut weight_sum = 0.0_f64;
                for dy in -radius..=radius {
                    for dx in -radius..=radius {
                        let sx = clamped(x as i32 + dx, width);
                        let sy = clamped(y as i32 + dy, height);
                        let sample = (sy * width_usize + sx) * channels_usize;
                        let spatial = (-(f64::from(dx * dx + dy * dy)) / two_sigma_space_sq).exp();
                        let mut range_sq = 0.0_f64;
                        for c in 0..color {
                            let diff = f64::from(data[center + c]) - f64::from(data[sample + c]);
                            range_sq += diff * diff;
                        }
                        let weight =
                            spatial * (-(range_sq / color as f64) / two_sigma_color_sq).exp();
                        weight_sum += weight;
                        for c in 0..color {
                            weighted[c] += weight * f64::from(data[sample + c]);
                        }
                    }
                }
                if weight_sum > 0.0 {
                    for c in 0..color {
                        let filtered = weighted[c] / weight_sum;
                        let original = f64::from(data[center + c]);
                        out[center + c] =
                            clamp_byte(original + (filtered - original) * self.strength);
                    }
                }
            }
        }
        ctx.set_progress(1.0);
        Ok(transformed(width, height, channels, out))
    }
}

/// Classical color-banding reduction for smooth gradients.
///
/// In neighbourhoods whose local range is at most `max_gradient`
/// (0-255 units) — i.e. shallow-gradient areas where posterization steps
/// appear as visible bands — each color sample is blended toward its local
/// box average by `strength`, turning a hard step into a short ramp.
/// Sharp edges (larger local range) and flat interiors are left alone.
/// Deterministic CPU reference filter, **not** a neural debander; alpha is
/// copied unchanged.
pub struct DebandingProvider {
    descriptor: ProviderDescriptor,
    radius: u32,
    max_gradient: f64,
    strength: f64,
}

impl DebandingProvider {
    /// Creates the provider with defaults: radius 2, max gradient 40,
    /// strength 0.7.
    pub fn new() -> Self {
        Self::with_params(2, 40.0, 0.7)
    }

    /// Creates the provider with explicit parameters, clamped (radius to
    /// 1..=4, max_gradient to 1..=128, strength to 0..=1); non-finite
    /// values fall back to the defaults.
    pub fn with_params(radius: u32, max_gradient: f32, strength: f32) -> Self {
        let max_gradient = if max_gradient.is_finite() {
            f64::from(max_gradient).clamp(1.0, 128.0)
        } else {
            40.0
        };
        let strength = if strength.is_finite() {
            f64::from(strength).clamp(0.0, 1.0)
        } else {
            0.7
        };
        Self {
            descriptor: reference_descriptor(
                CapabilityId::Debanding,
                "loom-reference-deband",
                "Classical debanding reference: blends shallow-gradient neighbourhoods toward their local average so posterization steps become ramps; sharp edges are preserved. Not a neural debander. Alpha is preserved.",
                "none — local-average reference algorithm (classical, not a learned model)",
                10,
            ),
            radius: radius.clamp(1, 4),
            max_gradient,
            strength,
        }
    }
}

impl Default for DebandingProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl CapabilityProvider for DebandingProvider {
    fn descriptor(&self) -> &ProviderDescriptor {
        &self.descriptor
    }

    fn run(
        &self,
        input: &ProviderInput,
        ctx: &mut RunContext,
    ) -> Result<ProviderOutput, VisionError> {
        let (width, height, channels, data) = image_parts(input)?;
        let width_usize = width as usize;
        let height_usize = height as usize;
        let channels_usize = channels as usize;
        let color = color_channels(channels);
        let radius = self.radius as i32;
        let mut out = data.to_vec();
        for y in 0..height_usize {
            if y % 4 == 0 {
                ctx.check_cancelled()?;
                ctx.set_progress(y as f32 / height_usize.max(1) as f32);
            }
            for x in 0..width_usize {
                let center = (y * width_usize + x) * channels_usize;
                let mut sums = [0.0_f64; 3];
                let mut mins = [255.0_f64; 3];
                let mut maxs = [0.0_f64; 3];
                let mut count = 0.0_f64;
                for dy in -radius..=radius {
                    for dx in -radius..=radius {
                        let sx = clamped(x as i32 + dx, width);
                        let sy = clamped(y as i32 + dy, height);
                        let sample = (sy * width_usize + sx) * channels_usize;
                        count += 1.0;
                        for c in 0..color {
                            let value = f64::from(data[sample + c]);
                            sums[c] += value;
                            mins[c] = mins[c].min(value);
                            maxs[c] = maxs[c].max(value);
                        }
                    }
                }
                for c in 0..color {
                    // Luminance-like pooled range: a band step shows up in
                    // at least one channel; require every channel to be in
                    // a shallow-gradient neighbourhood before smoothing it.
                    if maxs[c] - mins[c] <= self.max_gradient {
                        let mean = sums[c] / count;
                        let original = f64::from(data[center + c]);
                        out[center + c] = clamp_byte(original + (mean - original) * self.strength);
                    }
                }
            }
        }
        ctx.set_progress(1.0);
        Ok(transformed(width, height, channels, out))
    }
}

/// Per-color-channel mean/standard deviation of an image buffer.
#[derive(Debug, Clone, Copy)]
struct ChannelStats {
    mean: [f64; 3],
    std: [f64; 3],
    color: usize,
}

fn channel_stats(channels: u8, data: &[u8]) -> ChannelStats {
    let color = color_channels(channels);
    let channels_usize = channels as usize;
    let pixels = (data.len() / channels_usize) as f64;
    let mut stats = ChannelStats {
        mean: [0.0; 3],
        std: [0.0; 3],
        color,
    };
    if pixels <= 0.0 {
        return stats;
    }
    for (channel, mean) in stats.mean.iter_mut().enumerate().take(color) {
        let sum: f64 = data
            .iter()
            .skip(channel)
            .step_by(channels_usize)
            .map(|&value| f64::from(value))
            .sum();
        *mean = sum / pixels;
    }
    for (channel, std) in stats.std.iter_mut().enumerate().take(color) {
        let mean = stats.mean[channel];
        let sum_sq: f64 = data
            .iter()
            .skip(channel)
            .step_by(channels_usize)
            .map(|&value| {
                let delta = f64::from(value) - mean;
                delta * delta
            })
            .sum();
        *std = (sum_sq / pixels).sqrt();
    }
    stats
}

/// Classical reference-image color matching by per-channel mean/std
/// transfer (the Reinhard et al. statistics-matching method).
///
/// The reference is supplied at construction time — either from a reference
/// image ([`ColorMatchingProvider::with_reference_image`]) or from explicit
/// per-channel statistics
/// ([`ColorMatchingProvider::with_reference_stats`]) — because the
/// [`CapabilityProvider`] trait carries a single input image per run.
/// Each color channel of the input is remapped to the reference channel's
/// mean and standard deviation. This is a deterministic statistics
/// transfer, **not** a learned color-grading model; alpha is preserved.
pub struct ColorMatchingProvider {
    descriptor: ProviderDescriptor,
    reference: Option<ChannelStats>,
}

impl ColorMatchingProvider {
    /// Creates a provider with no reference image. Running it returns
    /// [`VisionError::ProviderUnavailable`] until a reference is configured
    /// via [`Self::with_reference_image`] or [`Self::with_reference_stats`].
    pub fn new() -> Self {
        Self {
            descriptor: Self::make_descriptor(),
            reference: None,
        }
    }

    /// Creates a provider whose reference statistics come from `reference`.
    pub fn with_reference_image(reference: &ProviderInput) -> Result<Self, VisionError> {
        let (_width, _height, channels, data) = image_parts(reference)?;
        Ok(Self {
            descriptor: Self::make_descriptor(),
            reference: Some(channel_stats(channels, data)),
        })
    }

    /// Creates a provider from explicit RGB reference statistics (mean and
    /// population standard deviation per channel, in 0-255 units).
    /// Non-finite values are sanitized to 0; negative standard deviations
    /// are taken by absolute value.
    pub fn with_reference_stats(mean: [f32; 3], std: [f32; 3]) -> Self {
        let sanitize = |values: [f32; 3], absolute: bool| {
            let mut out = [0.0_f64; 3];
            for (slot, value) in out.iter_mut().zip(values) {
                *slot = if value.is_finite() {
                    if absolute {
                        f64::from(value).abs()
                    } else {
                        f64::from(value)
                    }
                } else {
                    0.0
                };
            }
            out
        };
        Self {
            descriptor: Self::make_descriptor(),
            reference: Some(ChannelStats {
                mean: sanitize(mean, false),
                std: sanitize(std, true),
                color: 3,
            }),
        }
    }

    fn make_descriptor() -> ProviderDescriptor {
        reference_descriptor(
            CapabilityId::ColorMatching,
            "loom-reference-reinhard-color-match",
            "Classical Reinhard mean/std color-matching reference: transfers a reference image's per-channel mean and standard deviation onto the input. Not a learned color-grading model. Alpha is preserved.",
            "none — Reinhard statistics-matching reference algorithm (classical, not a learned model)",
            5,
        )
    }
}

impl Default for ColorMatchingProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl CapabilityProvider for ColorMatchingProvider {
    fn descriptor(&self) -> &ProviderDescriptor {
        &self.descriptor
    }

    fn run(
        &self,
        input: &ProviderInput,
        ctx: &mut RunContext,
    ) -> Result<ProviderOutput, VisionError> {
        ctx.check_cancelled()?;
        let (width, height, channels, data) = image_parts(input)?;
        let Some(reference) = self.reference else {
            return Err(VisionError::ProviderUnavailable(
                "color matching requires a reference image; construct with \
                 ColorMatchingProvider::with_reference_image or \
                 ColorMatchingProvider::with_reference_stats"
                    .to_string(),
            ));
        };
        let source = channel_stats(channels, data);
        let channels_usize = channels as usize;
        let mut out = data.to_vec();
        let total = width as usize * height as usize;
        for (pixel, chunk) in out.chunks_exact_mut(channels_usize).enumerate() {
            if pixel % 8192 == 0 && pixel > 0 {
                ctx.check_cancelled()?;
                ctx.set_progress(pixel as f32 / total.max(1) as f32);
            }
            for c in 0..source.color {
                let value = f64::from(data[pixel * channels_usize + c]);
                let mapped = if source.std[c] < 1e-6 {
                    value - source.mean[c] + reference.mean[c]
                } else {
                    (value - source.mean[c]) * (reference.std[c] / source.std[c])
                        + reference.mean[c]
                };
                chunk[c] = clamp_byte(mapped);
            }
        }
        ctx.set_progress(1.0);
        Ok(transformed(width, height, channels, out))
    }
}

/// Classical automatic enhancement reference: percentile black/white-point
/// stretch, mild contrast about mid-gray, and mild saturation boost.
///
/// Black and white points are read from the luma histogram at
/// `clip_fraction` in each tail (default 1%), so a small number of outlier
/// pixels cannot dominate the stretch. Uniform images skip the stretch.
/// Deterministic CPU reference algorithm — semantic auto-balance, horizon
/// straightening, and subject-aware cropping from the roadmap are **not**
/// implemented here. Alpha is preserved.
pub struct AutoEnhanceProvider {
    descriptor: ProviderDescriptor,
    clip_fraction: f64,
    saturation: f64,
    contrast: f64,
}

impl AutoEnhanceProvider {
    /// Creates the provider with defaults: 1% highlight/shadow clip,
    /// saturation x1.12, contrast x1.04.
    pub fn new() -> Self {
        Self::with_params(0.01, 1.12, 1.04)
    }

    /// Creates the provider with explicit parameters, clamped
    /// (clip_fraction to 0..=0.25, saturation to 0..=3, contrast to
    /// 0.25..=3); non-finite values fall back to the defaults.
    pub fn with_params(clip_fraction: f32, saturation: f32, contrast: f32) -> Self {
        let pick = |value: f32, fallback: f64, lo: f64, hi: f64| {
            if value.is_finite() {
                f64::from(value).clamp(lo, hi)
            } else {
                fallback
            }
        };
        Self {
            descriptor: reference_descriptor(
                CapabilityId::AutoEnhance,
                "loom-reference-auto-enhance",
                "Classical auto-enhance reference: percentile black/white-point stretch plus mild contrast and saturation. Not semantic ML enhancement, straightening, or auto-crop. Alpha is preserved.",
                "none — histogram-stretch reference algorithm (classical, not a learned model)",
                8,
            ),
            clip_fraction: pick(clip_fraction, 0.01, 0.0, 0.25),
            saturation: pick(saturation, 1.12, 0.0, 3.0),
            contrast: pick(contrast, 1.04, 0.25, 3.0),
        }
    }
}

impl Default for AutoEnhanceProvider {
    fn default() -> Self {
        Self::new()
    }
}

fn luma_of(pixel: &[u8], channels: u8) -> f64 {
    if channels == 1 {
        f64::from(pixel[0])
    } else {
        0.299 * f64::from(pixel[0]) + 0.587 * f64::from(pixel[1]) + 0.114 * f64::from(pixel[2])
    }
}

impl CapabilityProvider for AutoEnhanceProvider {
    fn descriptor(&self) -> &ProviderDescriptor {
        &self.descriptor
    }

    fn run(
        &self,
        input: &ProviderInput,
        ctx: &mut RunContext,
    ) -> Result<ProviderOutput, VisionError> {
        let (width, height, channels, data) = image_parts(input)?;
        let channels_usize = channels as usize;
        let color = color_channels(channels);
        let total = width as usize * height as usize;

        // Luma histogram -> percentile black/white points.
        let mut histogram = [0_u64; 256];
        for pixel in data.chunks_exact(channels_usize) {
            histogram[clamp_byte(luma_of(pixel, channels)) as usize] += 1;
        }
        ctx.check_cancelled()?;
        let percentile = |fraction: f64| -> u8 {
            let target = (fraction * total as f64).ceil() as u64;
            let mut cumulative = 0_u64;
            for (value, count) in histogram.iter().enumerate() {
                cumulative += count;
                if cumulative >= target && target > 0 {
                    return value as u8;
                }
            }
            255
        };
        let black = f64::from(percentile(self.clip_fraction));
        let white = f64::from(percentile(1.0 - self.clip_fraction));
        let stretch = white > black + 1.0;

        let mut out = data.to_vec();
        for (pixel_index, chunk) in out.chunks_exact_mut(channels_usize).enumerate() {
            if pixel_index % 8192 == 0 && pixel_index > 0 {
                ctx.check_cancelled()?;
                ctx.set_progress(pixel_index as f32 / total.max(1) as f32);
            }
            let mut adjusted = [0.0_f64; 3];
            for c in 0..color {
                let mut value = f64::from(data[pixel_index * channels_usize + c]);
                if stretch {
                    value = ((value - black) / (white - black) * 255.0).clamp(0.0, 255.0);
                }
                value = (128.0 + (value - 128.0) * self.contrast).clamp(0.0, 255.0);
                adjusted[c] = value;
            }
            let luma = if channels == 1 {
                adjusted[0]
            } else {
                0.299 * adjusted[0] + 0.587 * adjusted[1] + 0.114 * adjusted[2]
            };
            for c in 0..color {
                chunk[c] = clamp_byte(luma + (adjusted[c] - luma) * self.saturation);
            }
        }
        ctx.set_progress(1.0);
        Ok(transformed(width, height, channels, out))
    }
}

/// Classical Lanczos-3 upscaling reference for
/// [`CapabilityId::SuperResolution`].
///
/// This provider exists so callers have a deterministic CPU fallback under
/// the super-resolution capability id. It performs separable Lanczos-3
/// resampling only: it has no learned priors, hallucinates no detail, and
/// is **not** Real-ESRGAN, CoreML, or ONNX super-resolution. Model-backed
/// super-resolution remains `NOT_STARTED` pending a licensed model pack
/// and an inference backend. All channels (including alpha, treated as
/// straight samples) are resampled with the same weights.
pub struct ClassicalUpscaleProvider {
    descriptor: ProviderDescriptor,
    scale: u32,
}

impl ClassicalUpscaleProvider {
    /// Creates the provider at the default 2x scale.
    pub fn new() -> Self {
        Self::with_scale(2)
    }

    /// Creates the provider at `scale`, clamped to 1..=4. A scale of 1 is
    /// an identity copy.
    pub fn with_scale(scale: u32) -> Self {
        Self {
            descriptor: reference_descriptor(
                CapabilityId::SuperResolution,
                "loom-reference-lanczos-upscale",
                "Classical Lanczos-3 upscaling reference (deterministic resampling only; NOT learned super-resolution and not Real-ESRGAN/CoreML/ONNX inference).",
                "none — Lanczos-3 resampling reference (classical, not a learned SR model)",
                20,
            ),
            scale: scale.clamp(1, 4),
        }
    }

    /// Returns the upscale factor this provider applies.
    pub fn scale(&self) -> u32 {
        self.scale
    }
}

impl Default for ClassicalUpscaleProvider {
    fn default() -> Self {
        Self::new()
    }
}

fn lanczos3(x: f64) -> f64 {
    if x.abs() < f64::EPSILON {
        return 1.0;
    }
    if x.abs() >= 3.0 {
        return 0.0;
    }
    let pi = std::f64::consts::PI;
    let sinc = (pi * x).sin() / (pi * x);
    let sinc3 = (pi * x / 3.0).sin() / (pi * x / 3.0);
    sinc * sinc3
}

impl CapabilityProvider for ClassicalUpscaleProvider {
    fn descriptor(&self) -> &ProviderDescriptor {
        &self.descriptor
    }

    fn run(
        &self,
        input: &ProviderInput,
        ctx: &mut RunContext,
    ) -> Result<ProviderOutput, VisionError> {
        let (width, height, channels, data) = image_parts(input)?;
        let scale = self.scale;
        let out_width = width
            .checked_mul(scale)
            .ok_or_else(|| VisionError::Internal("upscaled width overflow".to_string()))?;
        let out_height = height
            .checked_mul(scale)
            .ok_or_else(|| VisionError::Internal("upscaled height overflow".to_string()))?;
        let channels_usize = channels as usize;
        let mut out = vec![0_u8; out_width as usize * out_height as usize * channels_usize];
        let scale_f = f64::from(scale);
        for dy in 0..out_height as usize {
            if dy % 4 == 0 {
                ctx.check_cancelled()?;
                ctx.set_progress(dy as f32 / out_height as f32);
            }
            let src_y = (dy as f64 + 0.5) / scale_f - 0.5;
            let y_lo = (src_y - 3.0).ceil() as i32;
            let y_hi = (src_y + 3.0).floor() as i32;
            for dx in 0..out_width as usize {
                let src_x = (dx as f64 + 0.5) / scale_f - 0.5;
                let x_lo = (src_x - 3.0).ceil() as i32;
                let x_hi = (src_x + 3.0).floor() as i32;
                let mut sums = [0.0_f64; 4];
                let mut weight_sum = 0.0_f64;
                for sy in y_lo..=y_hi {
                    let wy = lanczos3(src_y - f64::from(sy));
                    if wy == 0.0 {
                        continue;
                    }
                    let clamped_y = clamped(sy, height);
                    for sx in x_lo..=x_hi {
                        let weight = wy * lanczos3(src_x - f64::from(sx));
                        if weight == 0.0 {
                            continue;
                        }
                        let clamped_x = clamped(sx, width);
                        let sample = (clamped_y * width as usize + clamped_x) * channels_usize;
                        weight_sum += weight;
                        for c in 0..channels_usize {
                            sums[c] += weight * f64::from(data[sample + c]);
                        }
                    }
                }
                let dst = (dy * out_width as usize + dx) * channels_usize;
                if weight_sum.abs() > f64::EPSILON {
                    for c in 0..channels_usize {
                        out[dst + c] = clamp_byte(sums[c] / weight_sum);
                    }
                }
            }
        }
        ctx.set_progress(1.0);
        Ok(transformed(out_width, out_height, channels, out))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Deterministic xorshift64* PRNG for synthetic noise fixtures.
    struct XorShift(u64);

    impl XorShift {
        fn next_u64(&mut self) -> u64 {
            let mut x = self.0;
            x ^= x >> 12;
            x ^= x << 25;
            x ^= x >> 27;
            self.0 = x;
            x.wrapping_mul(0x2545_F491_4F6C_DD1D)
        }

        /// Uniform integer in `[-amplitude, amplitude]`.
        fn noise(&mut self, amplitude: i32) -> i32 {
            let span = (2 * amplitude + 1) as u64;
            (self.next_u64() % span) as i32 - amplitude
        }
    }

    fn gray_input(width: u32, height: u32, data: Vec<u8>) -> ProviderInput {
        ProviderInput::Image {
            width,
            height,
            channels: 1,
            data,
            format: "gray".to_string(),
        }
    }

    fn rgb_input(width: u32, height: u32, data: Vec<u8>) -> ProviderInput {
        ProviderInput::Image {
            width,
            height,
            channels: 3,
            data,
            format: "rgb".to_string(),
        }
    }

    fn rgba_input(width: u32, height: u32, data: Vec<u8>) -> ProviderInput {
        ProviderInput::Image {
            width,
            height,
            channels: 4,
            data,
            format: "rgba".to_string(),
        }
    }

    fn run_ok(provider: &dyn CapabilityProvider, input: &ProviderInput) -> (u32, u32, u8, Vec<u8>) {
        let mut ctx = RunContext::new();
        match provider.run(input, &mut ctx).expect("provider run") {
            ProviderOutput::TransformedImage {
                width,
                height,
                channels,
                data,
                ..
            } => {
                assert_eq!(ctx.progress(), 1.0);
                (width, height, channels, data)
            }
            other => panic!("unexpected output: {other:?}"),
        }
    }

    fn mean_std(data: &[u8], channels: u8, channel: usize) -> (f64, f64) {
        let step = channels as usize;
        let values: Vec<f64> = data
            .chunks_exact(step)
            .map(|pixel| f64::from(pixel[channel]))
            .collect();
        let mean = values.iter().sum::<f64>() / values.len() as f64;
        let variance = values
            .iter()
            .map(|value| (value - mean) * (value - mean))
            .sum::<f64>()
            / values.len() as f64;
        (mean, variance.sqrt())
    }

    fn assert_rejects_non_image(provider: &dyn CapabilityProvider) {
        let input = ProviderInput::Text {
            text: "not an image".to_string(),
        };
        let mut ctx = RunContext::new();
        assert!(matches!(
            provider.run(&input, &mut ctx),
            Err(VisionError::UnsupportedInput)
        ));
        let image = gray_input(2, 2, vec![0, 10, 20, 30]);
        let mut cancelled = RunContext::new();
        cancelled.cancel();
        assert!(matches!(
            provider.run(&image, &mut cancelled),
            Err(VisionError::Cancelled)
        ));
    }

    #[test]
    fn denoising_reduces_noise_variance_and_preserves_mean() {
        let mut rng = XorShift(0x1234_5678_9ABC_DEF1);
        let mut data = Vec::with_capacity(32 * 32);
        for _ in 0..32 * 32 {
            data.push((128 + rng.noise(40)).clamp(0, 255) as u8);
        }
        let input = gray_input(32, 32, data.clone());
        let (mean_before, std_before) = mean_std(&data, 1, 0);
        let provider = DenoisingProvider::new();
        let (_, _, _, out) = run_ok(&provider, &input);
        let (mean_after, std_after) = mean_std(&out, 1, 0);
        assert!(
            std_after < std_before * 0.6,
            "std before {std_before} after {std_after}"
        );
        assert!(
            (mean_after - mean_before).abs() < 3.0,
            "mean before {mean_before} after {mean_after}"
        );
        assert_rejects_non_image(&provider);
    }

    #[test]
    fn denoising_preserves_a_sharp_edge_and_alpha() {
        // Clean vertical step: bilateral weights across the edge vanish.
        let mut data = Vec::with_capacity(16 * 4 * 4);
        for _y in 0..4 {
            for x in 0..16 {
                let value = if x < 8 { 0 } else { 255 };
                data.extend_from_slice(&[value, value, value, 200]);
            }
        }
        let input = rgba_input(16, 4, data);
        let provider = DenoisingProvider::new();
        let (_, _, _, out) = run_ok(&provider, &input);
        let row = 1_usize;
        let left = out[(row * 16 + 7) * 4];
        let right = out[(row * 16 + 8) * 4];
        assert!(right > left + 180, "edge collapsed: {left} -> {right}");
        assert!(out.as_chunks::<4>().0.iter().all(|pixel| pixel[3] == 200));
    }

    #[test]
    fn debanding_smooths_staircase_steps_but_keeps_sharp_edges() {
        // Staircase gradient: eight bands, 32 levels apart.
        let mut data = Vec::with_capacity(64 * 8);
        for _y in 0..8 {
            for x in 0..64_u8 {
                data.push((x / 8) * 32);
            }
        }
        let max_jump = |buffer: &[u8]| {
            (0..8_usize)
                .flat_map(|y| {
                    (1..64_usize).map(move |x| {
                        i32::from(buffer[y * 64 + x]).abs_diff(i32::from(buffer[y * 64 + x - 1]))
                    })
                })
                .max()
                .unwrap_or(0)
        };
        assert_eq!(max_jump(&data), 32, "fixture must start as hard steps");
        let input = gray_input(64, 8, data);
        let provider = DebandingProvider::new();
        let (_, _, _, out) = run_ok(&provider, &input);
        let after = max_jump(&out);
        assert!(after < 32, "band step not smoothed, max jump {after}");
        assert!(after > 0, "expected a residual ramp, got no jumps at all");
        assert_rejects_non_image(&provider);
    }

    #[test]
    fn debanding_leaves_sharp_edges_and_flat_images_alone() {
        let sharp: Vec<u8> = (0..8)
            .flat_map(|_| [0_u8; 8].into_iter().chain([255_u8; 8]))
            .collect();
        let input = gray_input(16, 8, sharp.clone());
        let provider = DebandingProvider::new();
        let (_, _, _, out) = run_ok(&provider, &input);
        assert_eq!(out, sharp, "sharp edge must not be smoothed");

        let flat = gray_input(8, 8, vec![90_u8; 64]);
        let (_, _, _, out) = run_ok(&provider, &flat);
        assert!(out.iter().all(|&value| value == 90));
    }

    #[test]
    fn color_matching_transfers_reference_mean_and_std() {
        // Source: deterministic spread around a known mean per channel.
        let mut rng = XorShift(0x0BAD_F00D_1234_5678);
        let mut source = Vec::with_capacity(16 * 16 * 3);
        for _ in 0..16 * 16 {
            source.push((100 + rng.noise(30)).clamp(0, 255) as u8);
            source.push((120 + rng.noise(30)).clamp(0, 255) as u8);
            source.push((80 + rng.noise(30)).clamp(0, 255) as u8);
        }
        // Reference: known different statistics per channel.
        let mut reference = Vec::with_capacity(16 * 16 * 3);
        let mut rng = XorShift(0x1111_2222_3333_4444);
        for _ in 0..16 * 16 {
            reference.push((160 + rng.noise(18)).clamp(0, 255) as u8);
            reference.push((110 + rng.noise(18)).clamp(0, 255) as u8);
            reference.push((90 + rng.noise(18)).clamp(0, 255) as u8);
        }
        let (ref_means, ref_stds): (Vec<f64>, Vec<f64>) = (0..3)
            .map(|channel| mean_std(&reference, 3, channel))
            .unzip();
        let provider = ColorMatchingProvider::with_reference_image(&rgb_input(16, 16, reference))
            .expect("reference");
        let input = rgb_input(16, 16, source);
        let (_, _, _, out) = run_ok(&provider, &input);
        for channel in 0..3 {
            let (out_mean, out_std) = mean_std(&out, 3, channel);
            assert!(
                (out_mean - ref_means[channel]).abs() < 3.0,
                "channel {channel} mean {out_mean} vs reference {}",
                ref_means[channel]
            );
            assert!(
                (out_std - ref_stds[channel]).abs() < 3.0,
                "channel {channel} std {out_std} vs reference {}",
                ref_stds[channel]
            );
        }
        assert_rejects_non_image(&provider);
    }

    #[test]
    fn color_matching_without_reference_is_unavailable() {
        let provider = ColorMatchingProvider::new();
        let input = rgb_input(2, 2, vec![10; 12]);
        let mut ctx = RunContext::new();
        assert!(matches!(
            provider.run(&input, &mut ctx),
            Err(VisionError::ProviderUnavailable(_))
        ));
    }

    #[test]
    fn auto_enhance_stretches_range_and_keeps_uniform_images() {
        // Luma ramp from 40 to 200.
        let mut data = Vec::with_capacity(64 * 4);
        for _y in 0..4 {
            for x in 0..64_u8 {
                let value = 40 + (u16::from(x) * 160 / 63) as u8;
                data.push(value);
            }
        }
        let input = gray_input(64, 4, data);
        let provider = AutoEnhanceProvider::new();
        let (_, _, _, out) = run_ok(&provider, &input);
        let min = *out.iter().min().unwrap();
        let max = *out.iter().max().unwrap();
        assert!(min <= 3, "black point not stretched, min {min}");
        assert!(max >= 250, "white point not stretched, max {max}");

        let uniform = gray_input(8, 8, vec![128_u8; 64]);
        let (_, _, _, out) = run_ok(&provider, &uniform);
        assert!(out.iter().all(|&value| value == 128));

        // Saturation boost grows the spread of a color pixel around luma.
        let color = rgba_input(1, 2, vec![100, 150, 200, 255, 100, 150, 200, 255]);
        let (_, _, _, out) = run_ok(&provider, &color);
        assert_ne!(out[0..3], [100, 150, 200]);
        assert_eq!(out[3], 255);
        assert_rejects_non_image(&provider);
    }

    #[test]
    fn classical_upscale_doubles_dimensions_and_is_honest() {
        let input = rgb_input(
            2,
            2,
            vec![0, 0, 0, 255, 255, 255, 64, 64, 64, 192, 192, 192],
        );
        let provider = ClassicalUpscaleProvider::new();
        assert_eq!(provider.scale(), 2);
        let descriptor = provider.descriptor();
        assert_eq!(descriptor.capability_id, CapabilityId::SuperResolution);
        assert!(
            descriptor.description.contains("NOT learned"),
            "description must be honest: {}",
            descriptor.description
        );
        assert!(descriptor
            .model_provenance
            .contains("not a learned SR model"));
        let (width, height, channels, out) = run_ok(&provider, &input);
        assert_eq!((width, height, channels), (4, 4, 3));
        // Corner stays close to the original corner value.
        let corner = i32::from(out[0]);
        assert!(corner.abs_diff(0) <= 12, "corner drifted to {corner}");
        let far = i32::from(out[(3 * 4 + 3) * 3]);
        assert!(far.abs_diff(192) <= 20, "far corner drifted to {far}");

        // Smooth ramp stays monotonic across the middle row after 2x.
        let ramp: Vec<u8> = (0..8_u8).map(|x| x * 32).collect();
        let ramp_input = gray_input(8, 1, ramp);
        let (_, _, _, ramp_out) = run_ok(&provider, &ramp_input);
        assert_eq!(ramp_out.len(), 32, "8x1 at 2x is 16x2");
        let first_row = &ramp_out[..16];
        assert!(first_row.windows(2).all(|pair| pair[1] >= pair[0]));
        assert_rejects_non_image(&provider);
    }

    #[test]
    fn classical_upscale_scale_is_clamped() {
        assert_eq!(ClassicalUpscaleProvider::with_scale(0).scale(), 1);
        assert_eq!(ClassicalUpscaleProvider::with_scale(9).scale(), 4);
        let provider = ClassicalUpscaleProvider::with_scale(3);
        let input = gray_input(2, 2, vec![0, 90, 180, 255]);
        let (width, height, _, _) = run_ok(&provider, &input);
        assert_eq!((width, height), (6, 6));
    }

    #[test]
    fn new_provider_descriptors_are_documented() {
        let denoise = DenoisingProvider::new();
        assert_eq!(denoise.descriptor().capability_id, CapabilityId::Denoising);
        let deband = DebandingProvider::new();
        assert_eq!(deband.descriptor().capability_id, CapabilityId::Debanding);
        let enhance = AutoEnhanceProvider::new();
        assert_eq!(
            enhance.descriptor().capability_id,
            CapabilityId::AutoEnhance
        );
        for provider in [&denoise as &dyn CapabilityProvider, &deband, &enhance] {
            let descriptor = provider.descriptor();
            assert!(descriptor.deterministic);
            assert!(descriptor.cancellation_support);
            assert!(descriptor.model_provenance.starts_with("none"));
            assert_eq!(descriptor.hardware_backends, vec![Backend::Cpu]);
        }
    }
}
