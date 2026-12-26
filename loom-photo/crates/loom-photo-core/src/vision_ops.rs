//! Minimal glue from [`RgbaImage`] to `loom-vision-core`'s classical CPU
//! reference providers (issue #75 core).
//!
//! Honesty notes:
//! - Denoise, deband, color matching, and auto-enhance here are the
//!   deterministic classical algorithms documented in `loom-vision-core`
//!   (`DenoisingProvider`, `DebandingProvider`, `ColorMatchingProvider`,
//!   `AutoEnhanceProvider`) — none of them is a neural/ML model.
//! - [`upscale_classical`] is Lanczos-3 resampling under the
//!   `SuperResolution` capability id. It is **not** learned
//!   super-resolution. Its output dimensions differ from the input, so an
//!   application-layer caller must resize the document/canvas accordingly
//!   (`PhotoSession` layer images must match document dimensions); that
//!   canvas-resize integration, the Photo Vision panel, split-compare, and
//!   progress/cancel HUD are residual work, not implemented here.
//!
//! The same-size operations ([`denoise`], [`deband`], [`match_colors`],
//! [`auto_enhance`]) preserve dimensions and alpha, so callers can apply
//! them through the existing undoable active-layer mutation pattern.

use loom_vision_core::provider::{CapabilityProvider, ProviderInput, ProviderOutput, RunContext};
use loom_vision_core::{
    AutoEnhanceProvider, ClassicalUpscaleProvider, ColorMatchingProvider, DebandingProvider,
    DenoisingProvider,
};

use crate::RgbaImage;

fn to_input(image: &RgbaImage) -> Result<ProviderInput, String> {
    image.validate()?;
    Ok(ProviderInput::Image {
        width: image.width,
        height: image.height,
        channels: 4,
        data: image.pixels.clone(),
        format: "rgba".to_string(),
    })
}

fn from_output(output: ProviderOutput) -> Result<RgbaImage, String> {
    match output {
        ProviderOutput::TransformedImage {
            width,
            height,
            channels: 4,
            data,
            ..
        } => {
            let image = RgbaImage {
                width,
                height,
                pixels: data,
            };
            image.validate()?;
            Ok(image)
        }
        other => Err(format!(
            "unexpected loom-vision output for an RGBA image: {other:?}"
        )),
    }
}

fn run(provider: &dyn CapabilityProvider, image: &RgbaImage) -> Result<RgbaImage, String> {
    let input = to_input(image)?;
    let mut ctx = RunContext::new();
    let output = provider
        .run(&input, &mut ctx)
        .map_err(|error| error.to_string())?;
    from_output(output)
}

/// Classical bilateral denoising of an RGBA image (alpha preserved).
pub fn denoise(image: &RgbaImage) -> Result<RgbaImage, String> {
    run(&DenoisingProvider::new(), image)
}

/// Classical debanding of an RGBA image (alpha preserved; sharp edges
/// are kept).
pub fn deband(image: &RgbaImage) -> Result<RgbaImage, String> {
    run(&DebandingProvider::new(), image)
}

/// Classical auto-enhance: percentile black/white stretch plus mild
/// contrast and saturation (alpha preserved).
pub fn auto_enhance(image: &RgbaImage) -> Result<RgbaImage, String> {
    run(&AutoEnhanceProvider::new(), image)
}

/// Classical Reinhard color matching: transfers `reference`'s per-channel
/// mean/standard deviation onto `image` (alpha preserved).
pub fn match_colors(image: &RgbaImage, reference: &RgbaImage) -> Result<RgbaImage, String> {
    let reference_input = to_input(reference)?;
    let provider = ColorMatchingProvider::with_reference_image(&reference_input)
        .map_err(|error| format!("invalid color-match reference image: {error}"))?;
    run(&provider, image)
}

/// Classical Lanczos-3 upscale by `scale` (clamped to 1..=4 by the vision
/// provider). **Not** learned super-resolution; output dimensions are
/// `scale` times the input, so callers must handle document/canvas resize.
pub fn upscale_classical(image: &RgbaImage, scale: u32) -> Result<RgbaImage, String> {
    run(&ClassicalUpscaleProvider::with_scale(scale), image)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Deterministic xorshift64* PRNG for synthetic noise fixtures.
    struct XorShift(u64);

    impl XorShift {
        fn noise(&mut self, amplitude: i32) -> i32 {
            let mut x = self.0;
            x ^= x >> 12;
            x ^= x << 25;
            x ^= x >> 27;
            self.0 = x;
            let value = x.wrapping_mul(0x2545_F491_4F6C_DD1D);
            (value % ((2 * amplitude + 1) as u64)) as i32 - amplitude
        }
    }

    fn channel_mean_std(image: &RgbaImage, channel: usize) -> (f64, f64) {
        let values: Vec<f64> = image
            .pixels
            .as_chunks::<4>()
            .0
            .iter()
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

    #[test]
    fn denoise_reduces_noise_and_preserves_alpha() {
        let mut rng = XorShift(0x9E37_79B9_7F4A_7C15);
        let mut image = RgbaImage::transparent(24, 24).expect("image");
        for pixel in image.pixels.as_chunks_mut::<4>().0.iter_mut() {
            let value = (128 + rng.noise(40)).clamp(0, 255) as u8;
            pixel.copy_from_slice(&[value, value, value, 255]);
        }
        let (_, std_before) = channel_mean_std(&image, 0);
        let out = denoise(&image).expect("denoise");
        let (mean_after, std_after) = channel_mean_std(&out, 0);
        assert!(std_after < std_before * 0.75, "{std_before} -> {std_after}");
        assert!((mean_after - 128.0).abs() < 5.0);
        assert!(out
            .pixels
            .as_chunks::<4>()
            .0
            .iter()
            .all(|pixel| pixel[3] == 255));
    }

    #[test]
    fn auto_enhance_stretches_the_tone_range() {
        let mut image = RgbaImage::transparent(32, 4).expect("image");
        for y in 0..4_u32 {
            for x in 0..32_u32 {
                let value = 50 + (x * 100 / 31) as u8;
                assert!(image.set_pixel(x, y, [value, value, value, 255]));
            }
        }
        let out = auto_enhance(&image).expect("auto enhance");
        let min = out
            .pixels
            .as_chunks::<4>()
            .0
            .iter()
            .map(|pixel| pixel[0])
            .min()
            .unwrap();
        let max = out
            .pixels
            .as_chunks::<4>()
            .0
            .iter()
            .map(|pixel| pixel[0])
            .max()
            .unwrap();
        assert!(min <= 3, "min {min}");
        assert!(max >= 250, "max {max}");
    }

    #[test]
    fn match_colors_moves_the_mean_toward_the_reference() {
        let image = RgbaImage::solid(8, 8, [100, 110, 120, 255]).expect("image");
        let reference = RgbaImage::solid(8, 8, [160, 140, 120, 255]).expect("image");
        let out = match_colors(&image, &reference).expect("match");
        let (red_mean, _) = channel_mean_std(&out, 0);
        assert!((red_mean - 160.0).abs() < 2.0, "red mean {red_mean}");
    }

    #[test]
    fn upscale_classical_scales_dimensions() {
        let image = RgbaImage::solid(3, 2, [10, 20, 30, 255]).expect("image");
        let out = upscale_classical(&image, 2).expect("upscale");
        assert_eq!((out.width, out.height), (6, 4));
    }
}
