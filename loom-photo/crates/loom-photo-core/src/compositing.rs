//! Layer compositing, blend modes, bilinear sampling, and nondestructive adjustments.

use crate::{AffineTransform2D, BlendMode, Layer, Rect, RgbaImage};

pub(crate) fn blend_transformed_image(
    destination: &mut RgbaImage,
    source: &RgbaImage,
    mask: Option<&Vec<u8>>,
    layer: &Layer,
    canvas_transform: &AffineTransform2D,
) -> Result<(), String> {
    let transform = canvas_transform.compose(layer.transform);
    let inverse = transform
        .inverse()
        .ok_or_else(|| format!("layer '{}' transform has no finite inverse", layer.id))?;
    let source_crop = layer.crop.unwrap_or(Rect::new(
        0.0,
        0.0,
        source.width as f32,
        source.height as f32,
    ));
    for y in 0..destination.height {
        for x in 0..destination.width {
            let source_point = inverse.transform_point(x as f32 + 0.5, y as f32 + 0.5);
            if !source_crop.contains(source_point.0, source_point.1)
                || source_point.0 < 0.0
                || source_point.1 < 0.0
                || source_point.0 >= source.width as f32
                || source_point.1 >= source.height as f32
            {
                continue;
            }
            let source_pixel =
                bilinear_sample(source, f64::from(source_point.0), f64::from(source_point.1));
            let mask_alpha = mask
                .and_then(|mask| {
                    let sx = source_point.0.floor() as u32;
                    let sy = source_point.1.floor() as u32;
                    let index = sy as usize * source.width as usize + sx as usize;
                    mask.get(index).copied()
                })
                .map(|value| value as f32 / 255.0)
                .unwrap_or(1.0);
            let index = (y as usize * destination.width as usize + x as usize) * 4;
            blend_pixel(
                &mut destination.pixels[index..index + 4],
                source_pixel,
                mask_alpha,
                layer.opacity,
                &layer.blend_mode,
            );
        }
    }
    Ok(())
}

pub(crate) fn bilinear_sample(image: &RgbaImage, sx: f64, sy: f64) -> [u8; 4] {
    let grid_x = sx - 0.5;
    let grid_y = sy - 0.5;
    let x0 = grid_x.floor() as i64;
    let y0 = grid_y.floor() as i64;
    let tx = grid_x - x0 as f64;
    let ty = grid_y - y0 as f64;
    let mut acc = [0.0f64; 4];
    for (ny, wy) in [(y0, 1.0 - ty), (y0 + 1, ty)] {
        if ny < 0 || ny >= i64::from(image.height) {
            continue;
        }
        for (nx, wx) in [(x0, 1.0 - tx), (x0 + 1, tx)] {
            if nx < 0 || nx >= i64::from(image.width) {
                continue;
            }
            let weight = wx * wy;
            if weight == 0.0 {
                continue;
            }
            let index = ((ny as usize * image.width as usize) + nx as usize) * 4;
            for (channel, value) in acc.iter_mut().zip(&image.pixels[index..index + 4]) {
                *channel += weight * f64::from(*value);
            }
        }
    }
    [
        acc[0].round().clamp(0.0, 255.0) as u8,
        acc[1].round().clamp(0.0, 255.0) as u8,
        acc[2].round().clamp(0.0, 255.0) as u8,
        acc[3].round().clamp(0.0, 255.0) as u8,
    ]
}

pub(crate) fn blend_pixel(
    destination: &mut [u8],
    source: [u8; 4],
    mask_alpha: f32,
    opacity: f32,
    mode: &BlendMode,
) {
    let source_alpha = source[3] as f32 / 255.0 * opacity.clamp(0.0, 1.0) * mask_alpha;
    let destination_alpha = destination[3] as f32 / 255.0;
    let out_alpha = source_alpha + destination_alpha * (1.0 - source_alpha);
    if out_alpha <= f32::EPSILON {
        destination.copy_from_slice(&[0, 0, 0, 0]);
        return;
    }
    for channel in 0..3 {
        let source_channel = source[channel] as f32 / 255.0;
        let destination_channel = destination[channel] as f32 / 255.0;
        let blended = blend_channel(source_channel, destination_channel, mode);
        let premultiplied =
            blended * source_alpha + destination_channel * destination_alpha * (1.0 - source_alpha);
        destination[channel] = (premultiplied / out_alpha * 255.0)
            .round()
            .clamp(0.0, 255.0) as u8;
    }
    destination[3] = (out_alpha * 255.0).round().clamp(0.0, 255.0) as u8;
}

pub(crate) fn blend_channel(source: f32, destination: f32, mode: &BlendMode) -> f32 {
    match mode {
        BlendMode::Normal => source,
        BlendMode::Multiply => source * destination,
        BlendMode::Screen => 1.0 - (1.0 - source) * (1.0 - destination),
        BlendMode::Overlay => {
            if destination <= 0.5 {
                2.0 * source * destination
            } else {
                1.0 - 2.0 * (1.0 - source) * (1.0 - destination)
            }
        }
        BlendMode::Darken => source.min(destination),
        BlendMode::Lighten => source.max(destination),
        BlendMode::Difference => (source - destination).abs(),
        BlendMode::HardLight => {
            if source <= 0.5 {
                2.0 * source * destination
            } else {
                1.0 - 2.0 * (1.0 - source) * (1.0 - destination)
            }
        }
    }
}

pub(crate) fn apply_adjustment(
    image: &mut RgbaImage,
    adjustment_type: &str,
    value: f32,
    opacity: f32,
    mask: Option<&Vec<u8>>,
) {
    let normalized_name = adjustment_type.trim().to_ascii_lowercase();
    for (pixel_index, pixel) in image.pixels.chunks_exact_mut(4).enumerate() {
        let mask_alpha = mask
            .map(|mask| mask[pixel_index] as f32 / 255.0)
            .unwrap_or(1.0);
        let strength = opacity.clamp(0.0, 1.0) * mask_alpha;
        if strength <= 0.0 {
            continue;
        }
        let original = [pixel[0] as f32, pixel[1] as f32, pixel[2] as f32];
        let mut adjusted = original;
        match normalized_name.as_str() {
            "exposure" => {
                let multiplier = 2.0_f32.powf(value.clamp(-8.0, 8.0));
                for channel in &mut adjusted {
                    *channel *= multiplier;
                }
            }
            "contrast" => {
                let factor = 1.0 + value.clamp(-1.0, 4.0);
                for channel in &mut adjusted {
                    *channel = ((*channel / 255.0 - 0.5) * factor + 0.5) * 255.0;
                }
            }
            "saturation" => {
                let luma = 0.299 * original[0] + 0.587 * original[1] + 0.114 * original[2];
                let factor = 1.0 + value.clamp(-1.0, 4.0);
                for channel in &mut adjusted {
                    *channel = luma + (*channel - luma) * factor;
                }
            }
            "invert" => {
                for channel in &mut adjusted {
                    *channel = 255.0 - *channel;
                }
            }
            "gamma" => {
                let exponent = 1.0 / value.clamp(0.1, 10.0);
                for channel in &mut adjusted {
                    *channel = ((*channel / 255.0).powf(exponent)) * 255.0;
                }
            }
            "temperature" => {
                let warm = value.clamp(-1.0, 1.0) * 50.0;
                adjusted[0] += warm;
                adjusted[2] -= warm;
            }
            "tint" => {
                let tint = value.clamp(-1.0, 1.0) * 50.0;
                adjusted[1] += tint;
            }
            "sepia" => {
                let r = original[0];
                let g = original[1];
                let b = original[2];
                let sepia_r = (0.393 * r + 0.769 * g + 0.189 * b).min(255.0);
                let sepia_g = (0.349 * r + 0.686 * g + 0.168 * b).min(255.0);
                let sepia_b = (0.272 * r + 0.534 * g + 0.131 * b).min(255.0);
                let t = value.clamp(0.0, 1.0);
                adjusted[0] = r + (sepia_r - r) * t;
                adjusted[1] = g + (sepia_g - g) * t;
                adjusted[2] = b + (sepia_b - b) * t;
            }
            _ => {
                let offset = value.clamp(-1.0, 1.0) * 255.0;
                for channel in &mut adjusted {
                    *channel += offset;
                }
            }
        }
        for channel in 0..3 {
            pixel[channel] = (original[channel]
                + (adjusted[channel] - original[channel]) * strength)
                .round()
                .clamp(0.0, 255.0) as u8;
        }
    }
}
