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
    if transform == AffineTransform2D::identity()
        && layer.crop.is_none()
        && source.width == destination.width
        && source.height == destination.height
    {
        if mask.is_none()
            && layer.blend_mode == BlendMode::Normal
            && (layer.opacity - 1.0).abs() < 1e-6
        {
            for (dst, src) in destination
                .pixels
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .zip(source.pixels.as_chunks::<4>().0.iter())
            {
                let sa = src[3];
                if sa == 0 {
                    continue;
                }
                if sa == 255 || dst[3] == 0 {
                    dst.copy_from_slice(src);
                } else {
                    blend_pixel(
                        dst,
                        [src[0], src[1], src[2], sa],
                        1.0,
                        1.0,
                        &BlendMode::Normal,
                    );
                }
            }
            return Ok(());
        }
        let w = destination.width as usize;
        for (idx, (dst, src)) in destination
            .pixels
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(source.pixels.as_chunks::<4>().0.iter())
            .enumerate()
        {
            if src[3] == 0 {
                continue;
            }
            let mask_alpha = mask
                .and_then(|m| m.get(idx).copied())
                .map(|v| v as f32 / 255.0)
                .unwrap_or(1.0);
            if mask_alpha <= 0.0 {
                continue;
            }
            let _ = w;
            blend_pixel(
                dst,
                [src[0], src[1], src[2], src[3]],
                mask_alpha,
                layer.opacity,
                &layer.blend_mode,
            );
        }
        return Ok(());
    }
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
            if source_pixel[3] == 0 {
                continue;
            }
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
    let mut acc_r = 0.0f64;
    let mut acc_g = 0.0f64;
    let mut acc_b = 0.0f64;
    let mut acc_a = 0.0f64;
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
            let a = f64::from(image.pixels[index + 3]) / 255.0;
            let wa = weight * a;
            acc_r += wa * f64::from(image.pixels[index]);
            acc_g += wa * f64::from(image.pixels[index + 1]);
            acc_b += wa * f64::from(image.pixels[index + 2]);
            acc_a += wa;
        }
    }
    if acc_a <= 1e-9 {
        return [0, 0, 0, 0];
    }
    [
        (acc_r / acc_a).round().clamp(0.0, 255.0) as u8,
        (acc_g / acc_a).round().clamp(0.0, 255.0) as u8,
        (acc_b / acc_a).round().clamp(0.0, 255.0) as u8,
        (acc_a * 255.0).round().clamp(0.0, 255.0) as u8,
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
        let premultiplied = (1.0 - destination_alpha) * source_alpha * source_channel
            + (1.0 - source_alpha) * destination_alpha * destination_channel
            + source_alpha * destination_alpha * blended;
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
    let opacity = opacity.clamp(0.0, 1.0);
    if opacity <= 0.0 {
        return;
    }
    let normalized_name = adjustment_type.trim().to_ascii_lowercase();
    let is_noop = match normalized_name.as_str() {
        "gamma" => (value - 1.0).abs() < 1e-6,
        "invert" => value <= 0.0,
        "exposure" | "contrast" | "saturation" | "temperature" | "tint" | "sepia" => {
            value.abs() < 1e-6
        }
        _ => value.abs() < 1e-6,
    };
    if is_noop {
        return;
    }

    let exposure_mult = 2.0_f32.powf(value.clamp(-8.0, 8.0));
    let contrast_factor = 1.0 + value.clamp(-1.0, 4.0);
    let sat_factor = 1.0 + value.clamp(-1.0, 4.0);
    let invert_t = value.clamp(0.0, 1.0);
    let temp_warm = value.clamp(-1.0, 1.0) * 50.0;
    let tint_delta = value.clamp(-1.0, 1.0) * 50.0;
    let sepia_t = value.clamp(0.0, 1.0);
    let brightness_offset = value.clamp(-1.0, 1.0) * 255.0;
    let gamma_lut: Option<[f32; 256]> = if normalized_name == "gamma" {
        let exponent = 1.0 / value.clamp(0.1, 10.0);
        let mut lut = [0.0f32; 256];
        for (i, entry) in lut.iter_mut().enumerate() {
            *entry = ((i as f32 / 255.0).powf(exponent)) * 255.0;
        }
        Some(lut)
    } else {
        None
    };

    for (pixel_index, pixel) in image.pixels.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        if pixel[3] == 0 {
            continue;
        }
        let mask_alpha = mask
            .and_then(|m| m.get(pixel_index).copied())
            .map(|v| v as f32 / 255.0)
            .unwrap_or(1.0);
        let strength = opacity * mask_alpha;
        if strength <= 0.0 {
            continue;
        }
        let original = [pixel[0] as f32, pixel[1] as f32, pixel[2] as f32];
        let mut adjusted = original;
        match normalized_name.as_str() {
            "exposure" => {
                for channel in &mut adjusted {
                    *channel *= exposure_mult;
                }
            }
            "contrast" => {
                for channel in &mut adjusted {
                    *channel = ((*channel / 255.0 - 0.5) * contrast_factor + 0.5) * 255.0;
                }
            }
            "saturation" => {
                let luma = 0.299 * original[0] + 0.587 * original[1] + 0.114 * original[2];
                for channel in &mut adjusted {
                    *channel = luma + (*channel - luma) * sat_factor;
                }
            }
            "invert" => {
                for channel in &mut adjusted {
                    let inv = 255.0 - *channel;
                    *channel += (inv - *channel) * invert_t;
                }
            }
            "gamma" => {
                if let Some(lut) = &gamma_lut {
                    adjusted[0] = lut[pixel[0] as usize];
                    adjusted[1] = lut[pixel[1] as usize];
                    adjusted[2] = lut[pixel[2] as usize];
                }
            }
            "temperature" => {
                adjusted[0] += temp_warm;
                adjusted[2] -= temp_warm;
            }
            "tint" => {
                adjusted[1] += tint_delta;
            }
            "sepia" => {
                let r = original[0];
                let g = original[1];
                let b = original[2];
                let sepia_r = (0.393 * r + 0.769 * g + 0.189 * b).min(255.0);
                let sepia_g = (0.349 * r + 0.686 * g + 0.168 * b).min(255.0);
                let sepia_b = (0.272 * r + 0.534 * g + 0.131 * b).min(255.0);
                adjusted[0] = r + (sepia_r - r) * sepia_t;
                adjusted[1] = g + (sepia_g - g) * sepia_t;
                adjusted[2] = b + (sepia_b - b) * sepia_t;
            }
            "highlights" => {
                let luma =
                    (0.299 * original[0] + 0.587 * original[1] + 0.114 * original[2]) / 255.0;
                let t = ((luma - 0.45) / 0.55).clamp(0.0, 1.0);
                let w = t * t * (3.0 - 2.0 * t);
                let delta = value.clamp(-1.0, 1.0) * 110.0 * w;
                for channel in &mut adjusted {
                    *channel += delta;
                }
            }
            "shadows" => {
                let luma =
                    (0.299 * original[0] + 0.587 * original[1] + 0.114 * original[2]) / 255.0;
                let t = ((0.55 - luma) / 0.55).clamp(0.0, 1.0);
                let w = t * t * (3.0 - 2.0 * t);
                let delta = value.clamp(-1.0, 1.0) * 110.0 * w;
                for channel in &mut adjusted {
                    *channel += delta;
                }
            }
            "black_point" => {
                let bp = value.clamp(-1.0, 1.0) * 60.0;
                for channel in &mut adjusted {
                    *channel = (*channel - bp) * (255.0 / (255.0 - bp).max(1.0));
                }
            }
            "vibrance" => {
                let vib = value.clamp(-1.0, 1.0);
                let r = original[0] / 255.0;
                let g = original[1] / 255.0;
                let b = original[2] / 255.0;
                let max_c = r.max(g).max(b);
                let min_c = r.min(g).min(b);
                let sat = if max_c > 1e-5 {
                    (max_c - min_c) / max_c
                } else {
                    0.0
                };
                let skin_protect = if r > g && g > b { 0.5 } else { 1.0 };
                let factor = 1.0 + vib * (1.0 - sat) * skin_protect;
                let luma = 0.299 * original[0] + 0.587 * original[1] + 0.114 * original[2];
                for channel in &mut adjusted {
                    *channel = luma + (*channel - luma) * factor;
                }
            }
            "fade" => {
                let f = value.clamp(0.0, 1.0);
                let lift = f * 38.0;
                let scale = 1.0 - f * 0.15;
                for channel in &mut adjusted {
                    *channel = *channel * scale + lift;
                }
            }
            "hue" => {
                let shift = value.clamp(-1.0, 1.0) * 180.0;
                let (h, s, v) = rgb_to_hsv(original[0], original[1], original[2]);
                let (r, g, b) = hsv_to_rgb((h + shift).rem_euclid(360.0), s, v);
                adjusted = [r, g, b];
            }
            "monochrome" => {
                let m = value.clamp(0.0, 1.0);
                let luma = 0.2126 * original[0] + 0.7152 * original[1] + 0.0722 * original[2];
                for channel in &mut adjusted {
                    *channel = *channel + (luma - *channel) * m;
                }
            }
            _ => {
                for channel in &mut adjusted {
                    *channel += brightness_offset;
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

fn rgb_to_hsv(r: f32, g: f32, b: f32) -> (f32, f32, f32) {
    let (r, g, b) = (r / 255.0, g / 255.0, b / 255.0);
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let d = max - min;
    let h = if d < 1e-6 {
        0.0
    } else if (max - r).abs() < 1e-6 {
        60.0 * (((g - b) / d).rem_euclid(6.0))
    } else if (max - g).abs() < 1e-6 {
        60.0 * ((b - r) / d + 2.0)
    } else {
        60.0 * ((r - g) / d + 4.0)
    };
    let s = if max < 1e-6 { 0.0 } else { d / max };
    (h, s, max)
}

fn hsv_to_rgb(h: f32, s: f32, v: f32) -> (f32, f32, f32) {
    let c = v * s;
    let x = c * (1.0 - ((h / 60.0).rem_euclid(2.0) - 1.0).abs());
    let m = v - c;
    let (r, g, b) = match (h / 60.0).floor() as i32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    ((r + m) * 255.0, (g + m) * 255.0, (b + m) * 255.0)
}

/// Fast O(W*H) 3-pass separable premultiplied-alpha Gaussian blur approximation.
pub fn gaussian_blur_premultiplied(image: &RgbaImage, radius: u32) -> RgbaImage {
    if radius == 0 || image.width == 0 || image.height == 0 {
        return image.clone();
    }
    let w = image.width as usize;
    let h = image.height as usize;
    let mut premul = vec![0.0f32; w * h * 4];
    for (i, px) in image.pixels.as_chunks::<4>().0.iter().enumerate() {
        let a = px[3] as f32 / 255.0;
        premul[i * 4] = px[0] as f32 * a;
        premul[i * 4 + 1] = px[1] as f32 * a;
        premul[i * 4 + 2] = px[2] as f32 * a;
        premul[i * 4 + 3] = px[3] as f32;
    }
    let r = (radius as usize).max(1);
    let mut tmp = vec![0.0f32; w * h * 4];
    for _pass in 0..3 {
        for y in 0..h {
            let row = y * w;
            let init_end = r.min(w - 1);
            let mut acc = [0.0f32; 4];
            for sx in 0..=init_end {
                let idx = (row + sx) * 4;
                for c in 0..4 {
                    acc[c] += premul[idx + c];
                }
            }
            let mut count = (init_end + 1) as f32;
            for x in 0..w {
                let dst = (row + x) * 4;
                for c in 0..4 {
                    tmp[dst + c] = acc[c] / count;
                }
                if x >= r {
                    let sub = (row + x - r) * 4;
                    for c in 0..4 {
                        acc[c] -= premul[sub + c];
                    }
                    count -= 1.0;
                }
                if x + r + 1 < w {
                    let add = (row + x + r + 1) * 4;
                    for c in 0..4 {
                        acc[c] += premul[add + c];
                    }
                    count += 1.0;
                }
            }
        }
        for x in 0..w {
            let init_end = r.min(h - 1);
            let mut acc = [0.0f32; 4];
            for sy in 0..=init_end {
                let idx = (sy * w + x) * 4;
                for c in 0..4 {
                    acc[c] += tmp[idx + c];
                }
            }
            let mut count = (init_end + 1) as f32;
            for y in 0..h {
                let dst = (y * w + x) * 4;
                for c in 0..4 {
                    premul[dst + c] = acc[c] / count;
                }
                if y >= r {
                    let sub = ((y - r) * w + x) * 4;
                    for c in 0..4 {
                        acc[c] -= tmp[sub + c];
                    }
                    count -= 1.0;
                }
                if y + r + 1 < h {
                    let add = ((y + r + 1) * w + x) * 4;
                    for c in 0..4 {
                        acc[c] += tmp[add + c];
                    }
                    count += 1.0;
                }
            }
        }
    }
    let mut out = image.clone();
    for (i, px) in out.pixels.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let a_byte = premul[i * 4 + 3].round().clamp(0.0, 255.0) as u8;
        if a_byte == 0 {
            px.copy_from_slice(&[0, 0, 0, 0]);
        } else {
            let a = premul[i * 4 + 3] / 255.0;
            px[0] = (premul[i * 4] / a).round().clamp(0.0, 255.0) as u8;
            px[1] = (premul[i * 4 + 1] / a).round().clamp(0.0, 255.0) as u8;
            px[2] = (premul[i * 4 + 2] / a).round().clamp(0.0, 255.0) as u8;
            px[3] = a_byte;
        }
    }
    out
}

pub(crate) fn stamp_dab(canvas: &mut RgbaImage, cx: f32, cy: f32, config: &crate::BrushConfig) {
    if config.radius <= 0.0 {
        return;
    }
    let opacity = config.opacity.clamp(0.0, 1.0) as f64;
    if opacity <= 0.0 {
        return;
    }
    let radius = config.radius;
    let min_x = ((cx - radius).floor() as i64).max(0);
    let min_y = ((cy - radius).floor() as i64).max(0);
    let max_x = ((cx + radius).ceil() as i64).min(canvas.width as i64 - 1);
    let max_y = ((cy + radius).ceil() as i64).min(canvas.height as i64 - 1);
    if min_x > max_x || min_y > max_y {
        return;
    }
    for y in min_y..=max_y {
        for x in min_x..=max_x {
            let dx = x as f32 + 0.5 - cx;
            let dy = y as f32 + 0.5 - cy;
            let alpha = crate::brush_dab_alpha((dx * dx + dy * dy).sqrt(), config) * opacity;
            if alpha <= 0.0 {
                continue;
            }
            let x = x as u32;
            let y = y as u32;
            let Some(destination) = canvas.pixel(x, y) else {
                continue;
            };
            let src_a = alpha * (config.color[3] as f64 / 255.0);
            if src_a <= 0.0 {
                continue;
            }
            let dst_a = destination[3] as f64 / 255.0;
            let out_a = src_a + dst_a * (1.0 - src_a);
            let blended = if out_a <= 1e-6 {
                [0, 0, 0, 0]
            } else {
                let inv = 1.0 - src_a;
                [
                    ((config.color[0] as f64 * src_a + destination[0] as f64 * dst_a * inv) / out_a)
                        .round()
                        .clamp(0.0, 255.0) as u8,
                    ((config.color[1] as f64 * src_a + destination[1] as f64 * dst_a * inv) / out_a)
                        .round()
                        .clamp(0.0, 255.0) as u8,
                    ((config.color[2] as f64 * src_a + destination[2] as f64 * dst_a * inv) / out_a)
                        .round()
                        .clamp(0.0, 255.0) as u8,
                    (out_a * 255.0).round().clamp(0.0, 255.0) as u8,
                ]
            };
            canvas.set_pixel(x, y, blended);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seven_new_adjustments_modify_rgb_and_preserve_alpha() {
        let mut base = RgbaImage::solid(2, 1, [240, 220, 200, 180]).unwrap();
        base.set_pixel(1, 0, [40, 120, 200, 255]);
        for (kind, val) in [
            ("highlights", -0.6),
            ("shadows", 0.6),
            ("black_point", 0.5),
            ("vibrance", 0.7),
            ("fade", 0.6),
            ("hue", 0.4),
            ("monochrome", 1.0),
        ] {
            let mut img = base.clone();
            apply_adjustment(&mut img, kind, val, 1.0, None);
            assert_eq!(img.pixels[3], 180, "{kind} must preserve alpha");
            assert_eq!(img.pixels[7], 255, "{kind} must preserve alpha");
            assert_ne!(img.pixels, base.pixels, "{kind} must alter RGB");
        }
    }

    #[test]
    fn gaussian_blur_premultiplied_avoids_black_halo_on_transparent_edges() {
        let mut img = RgbaImage::transparent(5, 5).unwrap();
        for y in 1..=3 {
            for x in 1..=3 {
                img.set_pixel(x, y, [255, 255, 255, 255]);
            }
        }
        let blurred = gaussian_blur_premultiplied(&img, 1);
        // Edge pixel (0, 2) was transparent black [0,0,0,0]; after premultiplied blur its
        // unpremultiplied RGB should stay white (255,255,255), not darkened toward 0.
        let edge = blurred.pixel(0, 2).unwrap();
        assert!(edge[3] > 0);
        assert!(
            edge[0] >= 250 && edge[1] >= 250 && edge[2] >= 250,
            "got {edge:?}"
        );
    }
}
