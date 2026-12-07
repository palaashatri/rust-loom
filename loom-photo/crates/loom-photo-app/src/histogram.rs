//! Real-time RGB + Luminance histogram rasterizer for Loom Photo.

use loom_photo_core::RgbaImage;
use slint::{Image, Rgba8Pixel, SharedPixelBuffer};

pub(crate) const HIST_WIDTH: u32 = 268;
pub(crate) const HIST_HEIGHT: u32 = 84;

pub(crate) fn render_histogram_image(composite: &RgbaImage, dark_theme: bool) -> Image {
    let hist = composite.compute_histogram();
    let mut buf = SharedPixelBuffer::<Rgba8Pixel>::new(HIST_WIDTH, HIST_HEIGHT);
    let pixels = buf.make_mut_slice();

    let bg = if dark_theme {
        [20u8, 22, 26, 255]
    } else {
        [28u8, 31, 38, 255]
    };
    let grid = if dark_theme {
        [44u8, 48, 56, 255]
    } else {
        [50u8, 54, 64, 255]
    };

    for y in 0..HIST_HEIGHT {
        for x in 0..HIST_WIDTH {
            let is_grid = x == HIST_WIDTH / 4
                || x == HIST_WIDTH / 2
                || x == (HIST_WIDTH * 3) / 4
                || y == HIST_HEIGHT / 2;
            let c = if is_grid { grid } else { bg };
            pixels[(y * HIST_WIDTH + x) as usize] = Rgba8Pixel::new(c[0], c[1], c[2], c[3]);
        }
    }

    // Find 99th-percentile-ish peak across channels for clean vertical scaling.
    let mut peak = 1u32;
    for bin in 2..254 {
        peak = peak
            .max(hist.r[bin])
            .max(hist.g[bin])
            .max(hist.b[bin])
            .max(hist.luma[bin]);
    }
    let peak_f = (peak as f32).max(1.0);

    for x in 0..HIST_WIDTH {
        let bin = ((x as f32 / (HIST_WIDTH - 1) as f32) * 255.0).round() as usize;
        let bin = bin.min(255);

        let l_h =
            ((hist.luma[bin] as f32 / peak_f).sqrt().min(1.0) * (HIST_HEIGHT - 4) as f32) as u32;
        let r_h = ((hist.r[bin] as f32 / peak_f).sqrt().min(1.0) * (HIST_HEIGHT - 4) as f32) as u32;
        let g_h = ((hist.g[bin] as f32 / peak_f).sqrt().min(1.0) * (HIST_HEIGHT - 4) as f32) as u32;
        let b_h = ((hist.b[bin] as f32 / peak_f).sqrt().min(1.0) * (HIST_HEIGHT - 4) as f32) as u32;

        for y in 0..HIST_HEIGHT {
            let from_bottom = HIST_HEIGHT - 1 - y;
            let idx = (y * HIST_WIDTH + x) as usize;
            let mut cur = [pixels[idx].r, pixels[idx].g, pixels[idx].b];

            if from_bottom <= l_h {
                let luma_fill = if dark_theme { 82.0 } else { 150.0 };
                cur[0] = ((cur[0] as f32 * 0.55) + luma_fill * 0.45) as u8;
                cur[1] = ((cur[1] as f32 * 0.55) + luma_fill * 0.45) as u8;
                cur[2] = ((cur[2] as f32 * 0.55) + luma_fill * 0.45) as u8;
            }
            if from_bottom <= r_h {
                cur[0] = cur[0].saturating_add(95);
            }
            if from_bottom <= g_h {
                cur[1] = cur[1].saturating_add(85);
            }
            if from_bottom <= b_h {
                cur[2] = cur[2].saturating_add(105);
            }
            pixels[idx] = Rgba8Pixel::new(cur[0], cur[1], cur[2], 255);
        }
    }

    Image::from_rgba8(buf)
}
