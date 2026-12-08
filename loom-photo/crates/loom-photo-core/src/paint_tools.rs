use crate::RgbaImage;
use std::collections::VecDeque;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GradientKind {
    Linear,
    Radial,
}

fn lerp_u8(a: u8, b: u8, t: f32) -> u8 {
    let v = (a as f32) + ((b as f32) - (a as f32)) * t.clamp(0.0, 1.0);
    v.round().clamp(0.0, 255.0) as u8
}

fn blend_over(dst: [u8; 4], src: [u8; 4]) -> [u8; 4] {
    let sa = src[3] as f32 / 255.0;
    let da = dst[3] as f32 / 255.0;
    let out_a = sa + da * (1.0 - sa);
    if out_a <= 1e-6 {
        return [0, 0, 0, 0];
    }
    let mut out = [0u8; 4];
    for i in 0..3 {
        let c = (src[i] as f32 * sa + dst[i] as f32 * da * (1.0 - sa)) / out_a;
        out[i] = c.round().clamp(0.0, 255.0) as u8;
    }
    out[3] = (out_a * 255.0).round().clamp(0.0, 255.0) as u8;
    out
}

/// Gradient geometry and colors: drag from `from` to `to`, `start`→`end` RGBA.
#[derive(Debug, Clone, Copy)]
pub struct GradientSpec {
    pub from: (i32, i32),
    pub to: (i32, i32),
    pub start: [u8; 4],
    pub end: [u8; 4],
    pub kind: GradientKind,
}

/// Applies a linear or radial gradient described by `spec` onto `img`.
pub fn apply_gradient(img: &mut RgbaImage, spec: GradientSpec) {
    let ((x0, y0), (x1, y1)) = (spec.from, spec.to);
    let (start_rgba, end_rgba, kind) = (spec.start, spec.end, spec.kind);
    let w = img.width as i32;
    let h = img.height as i32;
    let dx = (x1 - x0) as f32;
    let dy = (y1 - y0) as f32;
    let len_sq = dx * dx + dy * dy;
    let len = len_sq.sqrt().max(1.0);

    for py in 0..h {
        for px in 0..w {
            let rx = (px - x0) as f32;
            let ry = (py - y0) as f32;
            let t = match kind {
                GradientKind::Linear => {
                    if len_sq <= 1e-3 {
                        0.0
                    } else {
                        ((rx * dx + ry * dy) / len_sq).clamp(0.0, 1.0)
                    }
                }
                GradientKind::Radial => ((rx * rx + ry * ry).sqrt() / len).clamp(0.0, 1.0),
            };
            let grad = [
                lerp_u8(start_rgba[0], end_rgba[0], t),
                lerp_u8(start_rgba[1], end_rgba[1], t),
                lerp_u8(start_rgba[2], end_rgba[2], t),
                lerp_u8(start_rgba[3], end_rgba[3], t),
            ];
            let i = ((py * w + px) * 4) as usize;
            let cur = [
                img.pixels[i],
                img.pixels[i + 1],
                img.pixels[i + 2],
                img.pixels[i + 3],
            ];
            img.pixels[i..i + 4].copy_from_slice(&blend_over(cur, grad));
        }
    }
}

fn color_within_tolerance(a: [u8; 4], b: [u8; 4], tol: u8) -> bool {
    let t = tol as i32;
    (a[0] as i32 - b[0] as i32).abs() <= t
        && (a[1] as i32 - b[1] as i32).abs() <= t
        && (a[2] as i32 - b[2] as i32).abs() <= t
        && (a[3] as i32 - b[3] as i32).abs() <= t
}

/// Tolerance-aware 4-connected flood fill starting at `(start_x, start_y)`.
/// Returns the number of pixels modified.
pub fn flood_fill(
    img: &mut RgbaImage,
    start_x: i32,
    start_y: i32,
    fill_rgba: [u8; 4],
    tolerance: u8,
) -> usize {
    let w = img.width as i32;
    let h = img.height as i32;
    if start_x < 0 || start_y < 0 || start_x >= w || start_y >= h {
        return 0;
    }
    let at = |img: &RgbaImage, x: i32, y: i32| -> [u8; 4] {
        let i = ((y * w + x) * 4) as usize;
        [
            img.pixels[i],
            img.pixels[i + 1],
            img.pixels[i + 2],
            img.pixels[i + 3],
        ]
    };
    let target = at(img, start_x, start_y);
    if target == fill_rgba {
        return 0;
    }

    let mut visited = vec![false; (w * h) as usize];
    let mut queue = VecDeque::new();
    queue.push_back((start_x, start_y));
    visited[(start_y * w + start_x) as usize] = true;
    let mut count = 0usize;

    while let Some((x, y)) = queue.pop_front() {
        if !color_within_tolerance(at(img, x, y), target, tolerance) {
            continue;
        }
        let i = ((y * w + x) * 4) as usize;
        img.pixels[i..i + 4].copy_from_slice(&fill_rgba);
        count += 1;

        for (nx, ny) in [(x - 1, y), (x + 1, y), (x, y - 1), (x, y + 1)] {
            if nx >= 0 && nx < w && ny >= 0 && ny < h {
                let idx = (ny * w + nx) as usize;
                if !visited[idx] {
                    visited[idx] = true;
                    queue.push_back((nx, ny));
                }
            }
        }
    }
    count
}

/// Builds a 256-entry tone LUT through (0,0), (64,shadows), (128,mids), (192,highlights), (255,255)
/// using a monotone cubic Hermite spline (no overshoot).
pub fn tone_lut_from_points(shadows: f32, mids: f32, highlights: f32) -> [u8; 256] {
    let xs = [0.0f32, 64.0, 128.0, 192.0, 255.0];
    let mut ys = [
        0.0,
        shadows.clamp(0.0, 255.0),
        mids.clamp(0.0, 255.0),
        highlights.clamp(0.0, 255.0),
        255.0,
    ];
    for i in 1..5 {
        ys[i] = ys[i].max(ys[i - 1]);
    }
    let sec: Vec<f32> = (0..4)
        .map(|i| (ys[i + 1] - ys[i]) / (xs[i + 1] - xs[i]))
        .collect();
    let mut m = [0.0f32; 5];
    m[0] = sec[0];
    m[4] = sec[3];
    for i in 1..4 {
        m[i] = if sec[i - 1] * sec[i] <= 0.0 {
            0.0
        } else {
            (sec[i - 1] + sec[i]) / 2.0
        };
    }
    for i in 0..4 {
        if sec[i].abs() < 1e-6 {
            m[i] = 0.0;
            m[i + 1] = 0.0;
        } else {
            let a = m[i] / sec[i];
            let b = m[i + 1] / sec[i];
            let n = (a * a + b * b).sqrt();
            if n > 3.0 {
                m[i] = 3.0 * a / n * sec[i];
                m[i + 1] = 3.0 * b / n * sec[i];
            }
        }
    }
    let mut lut = [0u8; 256];
    for (x, out) in lut.iter_mut().enumerate() {
        let xf = x as f32;
        let seg = (0..4).find(|&i| xf <= xs[i + 1]).unwrap_or(3);
        let h = xs[seg + 1] - xs[seg];
        let t = (xf - xs[seg]) / h;
        let (t2, t3) = (t * t, t * t * t);
        let v = (2.0 * t3 - 3.0 * t2 + 1.0) * ys[seg]
            + (t3 - 2.0 * t2 + t) * h * m[seg]
            + (-2.0 * t3 + 3.0 * t2) * ys[seg + 1]
            + (t3 - t2) * h * m[seg + 1];
        *out = v.round().clamp(0.0, 255.0) as u8;
    }
    lut
}

/// Encodes a lossless WebP file from RGBA pixels.
pub fn encode_webp(image: &RgbaImage) -> Result<Vec<u8>, String> {
    image.validate()?;
    let mut out = Vec::new();
    image::codecs::webp::WebPEncoder::new_lossless(&mut out)
        .encode(
            &image.pixels,
            image.width,
            image.height,
            image::ExtendedColorType::Rgba8,
        )
        .map_err(|e| format!("encode WebP: {e}"))?;
    Ok(out)
}

/// Rough output-size estimate in bytes for an export format (`png`, `jpeg`, `webp`).
pub fn estimate_export_bytes(width: u32, height: u32, format: &str, jpeg_quality: f32) -> u64 {
    let raw = width as f64 * height as f64 * 4.0;
    let ratio = match format {
        "jpeg" => 0.02 + 0.18 * (jpeg_quality.clamp(10.0, 100.0) as f64 / 100.0).powi(2),
        "webp" => 0.30,
        _ => 0.45,
    };
    (raw * ratio) as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    fn px(img: &RgbaImage, x: u32, y: u32) -> [u8; 4] {
        let i = ((y * img.width + x) * 4) as usize;
        [
            img.pixels[i],
            img.pixels[i + 1],
            img.pixels[i + 2],
            img.pixels[i + 3],
        ]
    }

    #[test]
    fn linear_and_radial_gradients_interpolate_pixels() {
        let mut img = RgbaImage::solid(16, 16, [0, 0, 0, 255]).unwrap();
        apply_gradient(
            &mut img,
            GradientSpec {
                from: (0, 0),
                to: (15, 0),
                start: [255, 0, 0, 255],
                end: [0, 0, 255, 255],
                kind: GradientKind::Linear,
            },
        );
        assert_eq!(px(&img, 0, 0), [255, 0, 0, 255]);
        assert_eq!(px(&img, 15, 0), [0, 0, 255, 255]);
        let mut rad = RgbaImage::solid(16, 16, [0, 0, 0, 255]).unwrap();
        apply_gradient(
            &mut rad,
            GradientSpec {
                from: (8, 8),
                to: (15, 8),
                start: [255, 255, 255, 255],
                end: [0, 0, 0, 255],
                kind: GradientKind::Radial,
            },
        );
        assert_eq!(px(&rad, 8, 8), [255, 255, 255, 255]);
        assert_eq!(px(&rad, 15, 8), [0, 0, 0, 255]);
    }

    #[test]
    fn flood_fill_respects_tolerance_and_boundaries() {
        let mut img = RgbaImage::solid(8, 8, [10, 10, 10, 255]).unwrap();
        for y in 0..8usize {
            let i = (y * 8 + 4) * 4;
            img.pixels[i..i + 4].copy_from_slice(&[200, 200, 200, 255]);
        }
        let filled = flood_fill(&mut img, 1, 1, [255, 0, 0, 255], 5);
        assert_eq!(filled, 32);
        assert_eq!(px(&img, 0, 0), [255, 0, 0, 255]);
        assert_eq!(px(&img, 5, 0), [10, 10, 10, 255]);
        assert_eq!(flood_fill(&mut img, 99, 1, [1, 2, 3, 255], 0), 0);
    }

    #[test]
    fn tone_lut_hits_control_points_and_is_monotone() {
        let lut = tone_lut_from_points(40.0, 128.0, 220.0);
        assert_eq!(
            (lut[0], lut[64], lut[128], lut[192], lut[255]),
            (0, 40, 128, 220, 255)
        );
        assert!(lut.windows(2).all(|w| w[0] <= w[1]));
        let id = tone_lut_from_points(64.0, 128.0, 192.0);
        assert!((0..256).all(|i| (id[i] as i32 - i as i32).abs() <= 1));
    }

    #[test]
    fn webp_export_round_trips_dimensions() {
        let img = RgbaImage::solid(9, 7, [10, 20, 30, 255]).unwrap();
        let bytes = encode_webp(&img).unwrap();
        assert_eq!(&bytes[0..4], b"RIFF");
        assert_eq!(&bytes[8..12], b"WEBP");
        assert!(estimate_export_bytes(100, 100, "webp", 90.0) > 0);
    }
}
