//! Magic Wand flood-fill selection, soft alpha Eraser, and Layer Mask painting.

use std::collections::VecDeque;

use crate::{brush_dab_alpha, BrushConfig, Rect, RgbaImage};

/// Contiguous 4-connected Magic Wand selection returning `(mask, tight_bounds)`.
pub fn magic_wand_select(
    image: &RgbaImage,
    seed_x: u32,
    seed_y: u32,
    tolerance: u8,
) -> (Vec<u8>, Option<Rect>) {
    let w = image.width;
    let h = image.height;
    let mut mask = vec![0u8; w as usize * h as usize];
    if seed_x >= w || seed_y >= h {
        return (mask, None);
    }
    let Some(seed) = image.pixel(seed_x, seed_y) else {
        return (mask, None);
    };
    let tol = i32::from(tolerance);
    let matches = |px: [u8; 4]| -> bool {
        (i32::from(px[0]) - i32::from(seed[0])).abs() <= tol
            && (i32::from(px[1]) - i32::from(seed[1])).abs() <= tol
            && (i32::from(px[2]) - i32::from(seed[2])).abs() <= tol
            && (i32::from(px[3]) - i32::from(seed[3])).abs() <= tol
    };

    let mut queue = VecDeque::new();
    let start_idx = seed_y as usize * w as usize + seed_x as usize;
    mask[start_idx] = 255;
    queue.push_back((seed_x, seed_y));

    let mut min_x = seed_x;
    let mut min_y = seed_y;
    let mut max_x = seed_x;
    let mut max_y = seed_y;

    while let Some((x, y)) = queue.pop_front() {
        min_x = min_x.min(x);
        min_y = min_y.min(y);
        max_x = max_x.max(x);
        max_y = max_y.max(y);

        let neighbors = [
            x.checked_sub(1).map(|nx| (nx, y)),
            (x + 1 < w).then_some((x + 1, y)),
            y.checked_sub(1).map(|ny| (x, ny)),
            (y + 1 < h).then_some((x, y + 1)),
        ];
        for (nx, ny) in neighbors.into_iter().flatten() {
            let idx = ny as usize * w as usize + nx as usize;
            if mask[idx] != 0 {
                continue;
            }
            if let Some(px) = image.pixel(nx, ny) {
                if matches(px) {
                    mask[idx] = 255;
                    queue.push_back((nx, ny));
                }
            }
        }
    }

    let bounds = Rect::new(
        min_x as f32,
        min_y as f32,
        (max_x - min_x + 1) as f32,
        (max_y - min_y + 1) as f32,
    );
    (mask, Some(bounds))
}

/// Soft-edge alpha eraser stroke (reduces alpha without darkening RGB).
pub fn erase_stroke(
    canvas: &mut RgbaImage,
    from: (f32, f32),
    to: (f32, f32),
    spacing: f32,
    radius: f32,
    hardness: f32,
    opacity: f32,
) {
    if radius <= 0.0 || opacity <= 0.0 {
        return;
    }
    let cfg = BrushConfig {
        radius,
        hardness,
        opacity,
        color: [0, 0, 0, 255],
    };
    let delta = (to.0 - from.0, to.1 - from.1);
    let length = (delta.0 * delta.0 + delta.1 * delta.1).sqrt();
    let spacing = spacing.abs().max(1e-3);
    let steps = if length <= 1e-4 {
        0u32
    } else {
        (length / spacing).ceil().max(1.0) as u32
    };
    let op = opacity.clamp(0.0, 1.0) as f64;
    for step in 0..=steps {
        let t = if steps == 0 {
            0.0
        } else {
            step as f32 / steps as f32
        };
        let cx = from.0 + delta.0 * t;
        let cy = from.1 + delta.1 * t;
        let min_x = ((cx - radius).floor() as i64).max(0);
        let min_y = ((cy - radius).floor() as i64).max(0);
        let max_x = ((cx + radius).ceil() as i64).min(canvas.width as i64 - 1);
        let max_y = ((cy + radius).ceil() as i64).min(canvas.height as i64 - 1);
        for y in min_y..=max_y {
            for x in min_x..=max_x {
                let dx = x as f32 + 0.5 - cx;
                let dy = y as f32 + 0.5 - cy;
                let erase_a = brush_dab_alpha((dx * dx + dy * dy).sqrt(), &cfg) * op;
                if erase_a <= 0.0 {
                    continue;
                }
                if let Some(mut px) = canvas.pixel(x as u32, y as u32) {
                    px[3] = (f64::from(px[3]) * (1.0 - erase_a))
                        .round()
                        .clamp(0.0, 255.0) as u8;
                    canvas.set_pixel(x as u32, y as u32, px);
                }
            }
        }
    }
}

/// Paints `target_value` (`255` reveal, `0` conceal) into a grayscale layer mask.
#[allow(clippy::too_many_arguments)]
pub fn paint_mask_stroke(
    mask: &mut [u8],
    width: u32,
    height: u32,
    from: (f32, f32),
    to: (f32, f32),
    spacing: f32,
    radius: f32,
    hardness: f32,
    opacity: f32,
    target_value: u8,
) {
    if radius <= 0.0 || opacity <= 0.0 || mask.len() != width as usize * height as usize {
        return;
    }
    let cfg = BrushConfig {
        radius,
        hardness,
        opacity,
        color: [target_value; 4],
    };
    let delta = (to.0 - from.0, to.1 - from.1);
    let length = (delta.0 * delta.0 + delta.1 * delta.1).sqrt();
    let spacing = spacing.abs().max(1e-3);
    let steps = if length <= 1e-4 {
        0u32
    } else {
        (length / spacing).ceil().max(1.0) as u32
    };
    let op = opacity.clamp(0.0, 1.0) as f64;
    for step in 0..=steps {
        let t = if steps == 0 {
            0.0
        } else {
            step as f32 / steps as f32
        };
        let cx = from.0 + delta.0 * t;
        let cy = from.1 + delta.1 * t;
        let min_x = ((cx - radius).floor() as i64).max(0);
        let min_y = ((cy - radius).floor() as i64).max(0);
        let max_x = ((cx + radius).ceil() as i64).min(width as i64 - 1);
        let max_y = ((cy + radius).ceil() as i64).min(height as i64 - 1);
        for y in min_y..=max_y {
            for x in min_x..=max_x {
                let dx = x as f32 + 0.5 - cx;
                let dy = y as f32 + 0.5 - cy;
                let alpha = brush_dab_alpha((dx * dx + dy * dy).sqrt(), &cfg) * op;
                if alpha <= 0.0 {
                    continue;
                }
                let idx = y as usize * width as usize + x as usize;
                let cur = f64::from(mask[idx]);
                mask[idx] = (f64::from(target_value) * alpha + cur * (1.0 - alpha))
                    .round()
                    .clamp(0.0, 255.0) as u8;
            }
        }
    }
}
