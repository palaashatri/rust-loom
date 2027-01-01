//! Real-time 3-bin smoothed RGB + Luminance histogram with optional Tone Curve overlay,
//! plus transparency checkerboard compositing for the canvas preview.

use loom_photo_core::{ImageHistogram, RgbaImage, ToneCurveLUT};
use slint::{Image, Rgba8Pixel, SharedPixelBuffer};

pub(crate) const HIST_WIDTH: u32 = 268;
pub(crate) const HIST_HEIGHT: u32 = 88;

fn smooth_bins(bins: &[u32; 256]) -> [f32; 256] {
    let mut out = [0.0f32; 256];
    for i in 0..256 {
        let prev = if i > 0 {
            bins[i - 1] as f32
        } else {
            bins[i] as f32
        };
        let cur = bins[i] as f32;
        let next = if i < 255 {
            bins[i + 1] as f32
        } else {
            bins[i] as f32
        };
        out[i] = (prev + 2.0 * cur + next) * 0.25;
    }
    out
}

pub(crate) fn render_histogram_with_curve(
    composite: &RgbaImage,
    curve: Option<&ToneCurveLUT>,
    dark_theme: bool,
) -> Image {
    let hist = composite.compute_histogram();
    render_histogram_from_bins(&hist, curve, dark_theme)
}

pub(crate) fn render_histogram_from_bins(
    hist: &ImageHistogram,
    curve: Option<&ToneCurveLUT>,
    dark_theme: bool,
) -> Image {
    let r_s = smooth_bins(&hist.r);
    let g_s = smooth_bins(&hist.g);
    let b_s = smooth_bins(&hist.b);
    let l_s = smooth_bins(&hist.luma);

    let mut buf = SharedPixelBuffer::<Rgba8Pixel>::new(HIST_WIDTH, HIST_HEIGHT);
    let pixels = buf.make_mut_slice();

    let bg = if dark_theme {
        [20u8, 22, 26, 255]
    } else {
        [233u8, 233, 238, 255]
    };
    let grid = if dark_theme {
        [44u8, 48, 56, 255]
    } else {
        [208u8, 208, 216, 255]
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

    let mut peak = 0.0f32;
    for bin in 2..254 {
        peak = peak.max(r_s[bin]).max(g_s[bin]).max(b_s[bin]).max(l_s[bin]);
    }
    if peak <= 1.0 {
        for bin in 0..256 {
            peak = peak.max(r_s[bin]).max(g_s[bin]).max(b_s[bin]).max(l_s[bin]);
        }
    }
    let peak = peak.max(1.0);

    for x in 0..HIST_WIDTH {
        let bin = (((x as f32 / (HIST_WIDTH - 1) as f32) * 255.0).round() as usize).min(255);
        let l_h = ((l_s[bin] / peak).sqrt().min(1.0) * (HIST_HEIGHT - 4) as f32) as u32;
        let r_h = ((r_s[bin] / peak).sqrt().min(1.0) * (HIST_HEIGHT - 4) as f32) as u32;
        let g_h = ((g_s[bin] / peak).sqrt().min(1.0) * (HIST_HEIGHT - 4) as f32) as u32;
        let b_h = ((b_s[bin] / peak).sqrt().min(1.0) * (HIST_HEIGHT - 4) as f32) as u32;

        for y in 0..HIST_HEIGHT {
            let from_bottom = HIST_HEIGHT - 1 - y;
            let idx = (y * HIST_WIDTH + x) as usize;
            let mut cur = [pixels[idx].r, pixels[idx].g, pixels[idx].b];

            if from_bottom <= l_h {
                let luma_fill = if dark_theme { 88.0 } else { 145.0 };
                cur[0] = ((cur[0] as f32 * 0.55) + luma_fill * 0.45) as u8;
                cur[1] = ((cur[1] as f32 * 0.55) + luma_fill * 0.45) as u8;
                cur[2] = ((cur[2] as f32 * 0.55) + luma_fill * 0.45) as u8;
            }
            // A channel adds its light on the dark well and, on the light one,
            // takes the other two away.
            for (channel, (height, lift)) in [(r_h, 95), (g_h, 85), (b_h, 105)].iter().enumerate() {
                if from_bottom > *height {
                    continue;
                }
                for (other, value) in cur.iter_mut().enumerate() {
                    if dark_theme && other == channel {
                        *value = value.saturating_add(*lift);
                    } else if !dark_theme && other != channel {
                        *value = value.saturating_sub(40);
                    }
                }
            }
            pixels[idx] = Rgba8Pixel::new(cur[0], cur[1], cur[2], 255);
        }
    }

    if let Some(lut) = curve {
        for x in 0..HIST_WIDTH {
            let bin = (((x as f32 / (HIST_WIDTH - 1) as f32) * 255.0).round() as usize).min(255);
            let out_v = lut.map[bin] as f32 / 255.0;
            let cy = ((1.0 - out_v) * (HIST_HEIGHT - 3) as f32).round() as i32 + 1;
            for dy in -1..=1 {
                let py = cy + dy;
                if py >= 0 && py < HIST_HEIGHT as i32 {
                    let idx = (py as u32 * HIST_WIDTH + x) as usize;
                    pixels[idx] = if dark_theme {
                        Rgba8Pixel::new(248, 224, 160, 255)
                    } else {
                        Rgba8Pixel::new(138, 90, 0, 255)
                    };
                }
            }
        }
    }

    Image::from_rgba8(buf)
}

/// Composites `image` over a crisp 8x8 transparency checkerboard for canvas preview.
pub(crate) fn preview_with_checkerboard(image: &RgbaImage, dark_theme: bool) -> Image {
    let mut buf = SharedPixelBuffer::<Rgba8Pixel>::new(image.width, image.height);
    let dst = buf.make_mut_slice();
    let (c0, c1) = if dark_theme {
        ([38u8, 40, 46], [50u8, 53, 61])
    } else {
        ([216u8, 220, 226], [238u8, 240, 244])
    };
    let w = image.width as usize;
    for y in 0..image.height as usize {
        let row = y * w;
        let ty = (y >> 3) & 1;
        for x in 0..w {
            let i = row + x;
            let si = i * 4;
            let a = image.pixels[si + 3];
            if a == 255 {
                dst[i] = Rgba8Pixel::new(
                    image.pixels[si],
                    image.pixels[si + 1],
                    image.pixels[si + 2],
                    255,
                );
                continue;
            }
            let bg = if ((x >> 3) & 1) == ty { c0 } else { c1 };
            if a == 0 {
                dst[i] = Rgba8Pixel::new(bg[0], bg[1], bg[2], 255);
                continue;
            }
            let a32 = u32::from(a);
            let inv = 255 - a32;
            let r =
                ((u32::from(image.pixels[si]) * a32 + u32::from(bg[0]) * inv + 127) / 255) as u8;
            let g = ((u32::from(image.pixels[si + 1]) * a32 + u32::from(bg[1]) * inv + 127) / 255)
                as u8;
            let b = ((u32::from(image.pixels[si + 2]) * a32 + u32::from(bg[2]) * inv + 127) / 255)
                as u8;
            dst[i] = Rgba8Pixel::new(r, g, b, 255);
        }
    }
    Image::from_rgba8(buf)
}

#[cfg(test)]
mod light_theme_tests {
    use super::*;
    use loom_photo_core::ImageHistogram;

    fn empty_histogram() -> ImageHistogram {
        ImageHistogram {
            r: [0; 256],
            g: [0; 256],
            b: [0; 256],
            luma: [0; 256],
        }
    }

    /// Returns the RGB of one pixel of a histogram well rendered by this module.
    fn well_pixel(image: &Image, x: usize, y: usize) -> [u8; 3] {
        let buffer = image.to_rgba8().expect("histogram image is CPU-backed");
        let pixel = buffer.as_slice()[y * buffer.width() as usize + x];
        [pixel.r, pixel.g, pixel.b]
    }

    fn mean_luma(rgb: [u8; 3]) -> u32 {
        (u32::from(rgb[0]) + u32::from(rgb[1]) + u32::from(rgb[2])) / 3
    }

    #[test]
    fn histogram_well_background_follows_the_active_theme() {
        // (1, 1) is never a grid line, so it shows the panel background.
        let light = render_histogram_from_bins(&empty_histogram(), None, false);
        let dark = render_histogram_from_bins(&empty_histogram(), None, true);
        assert!(
            mean_luma(well_pixel(&light, 1, 1)) > 200,
            "light theme histogram well must be light"
        );
        assert!(
            mean_luma(well_pixel(&dark, 1, 1)) < 60,
            "dark theme histogram well must stay dark"
        );
    }

    #[test]
    fn adjustment_layer_thumbnail_well_follows_the_active_theme() {
        use loom_photo_core::Layer;
        let layer = Layer::new_adjustment("adj-sat", "Saturation", "saturation", 0.0);
        // (0, 0) is the border of the 36x28 well; (1, 1) is its plain background.
        let light = crate::layer_ops::render_layer_thumbnail(&layer, None, 960, 600, false);
        let dark = crate::layer_ops::render_layer_thumbnail(&layer, None, 960, 600, true);
        assert!(
            mean_luma(well_pixel(&light, 1, 1)) > 200,
            "light theme adjustment thumbnail well must be light"
        );
        assert!(
            mean_luma(well_pixel(&dark, 1, 1)) < 60,
            "dark theme adjustment thumbnail well must stay dark"
        );
    }

    #[test]
    fn histogram_panel_and_layer_wells_use_theme_palette_tokens() {
        let adjust = include_str!("../ui/adjust_panel.slint");
        let layers = include_str!("../ui/layers_sidebar.slint");
        assert!(
            adjust.contains("background: Theme.palette().surface-sunken;"),
            "histogram panel must use the sunken surface token"
        );
        assert!(
            layers.contains("background: Theme.palette().surface-sunken;"),
            "layer thumbnail wells must use the sunken surface token"
        );
    }
}
