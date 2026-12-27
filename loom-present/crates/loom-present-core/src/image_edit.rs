//! Non-destructive image crop, shape masking, and Instant Alpha utilities.

use serde::{Deserialize, Serialize};

/// Normalized inset crop rectangle in `[0.0, 0.45]` per edge.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
pub struct ImageCrop {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
}

impl ImageCrop {
    pub fn clamped(self) -> Self {
        Self {
            left: self.left.clamp(0.0, 0.45),
            top: self.top.clamp(0.0, 0.45),
            right: self.right.clamp(0.0, 0.45),
            bottom: self.bottom.clamp(0.0, 0.45),
        }
    }

    pub fn is_identity(self) -> bool {
        self.left.abs() < 1e-4
            && self.top.abs() < 1e-4
            && self.right.abs() < 1e-4
            && self.bottom.abs() < 1e-4
    }
}

/// Shape masks applicable to Picture elements.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ImageMaskShape {
    #[default]
    None,
    RoundedRect,
    Circle,
    Diamond,
    Star,
}

impl ImageMaskShape {
    pub fn label(self) -> &'static str {
        match self {
            Self::None => "None",
            Self::RoundedRect => "Rounded",
            Self::Circle => "Circle",
            Self::Diamond => "Diamond",
            Self::Star => "Star",
        }
    }

    pub fn cycle(self) -> Self {
        match self {
            Self::None => Self::RoundedRect,
            Self::RoundedRect => Self::Circle,
            Self::Circle => Self::Diamond,
            Self::Diamond => Self::Star,
            Self::Star => Self::None,
        }
    }
}

/// Crops an RGBA image buffer using normalized edge insets `[left, top, right, bottom]`.
pub fn apply_crop_rgba(
    width: u32,
    height: u32,
    rgba: &[u8],
    crop: ImageCrop,
) -> (u32, u32, Vec<u8>) {
    let c = crop.clamped();
    if c.is_identity() || width == 0 || height == 0 {
        return (width, height, rgba.to_vec());
    }
    let x0 = ((width as f32) * c.left).round() as u32;
    let y0 = ((height as f32) * c.top).round() as u32;
    let x1 = width.saturating_sub(((width as f32) * c.right).round() as u32);
    let y1 = height.saturating_sub(((height as f32) * c.bottom).round() as u32);
    let out_w = x1.saturating_sub(x0).max(1);
    let out_h = y1.saturating_sub(y0).max(1);
    let mut out = Vec::with_capacity((out_w * out_h * 4) as usize);
    for y in y0..(y0 + out_h).min(height) {
        let row_start = (y * width * 4) as usize;
        for x in x0..(x0 + out_w).min(width) {
            let idx = row_start + (x * 4) as usize;
            out.extend_from_slice(&rgba[idx..idx + 4]);
        }
    }
    (out_w, out_h, out)
}

/// Masks alpha channel of an RGBA buffer to the chosen `ImageMaskShape`.
pub fn apply_shape_mask_rgba(width: u32, height: u32, rgba: &mut [u8], mask: ImageMaskShape) {
    if mask == ImageMaskShape::None || width == 0 || height == 0 {
        return;
    }
    let w = width as f32;
    let h = height as f32;
    for y in 0..height {
        let ny = (y as f32 + 0.5) / h; // 0..1
        for x in 0..width {
            let nx = (x as f32 + 0.5) / w; // 0..1
            let inside = match mask {
                ImageMaskShape::None => true,
                ImageMaskShape::Circle => {
                    let dx = (nx - 0.5) * 2.0;
                    let dy = (ny - 0.5) * 2.0;
                    dx * dx + dy * dy <= 1.0
                }
                ImageMaskShape::Diamond => (nx - 0.5).abs() + (ny - 0.5).abs() <= 0.5,
                ImageMaskShape::RoundedRect => {
                    let r = 0.16_f32;
                    let cx = nx.clamp(r, 1.0 - r);
                    let cy = ny.clamp(r, 1.0 - r);
                    let dx = nx - cx;
                    let dy = ny - cy;
                    dx * dx + dy * dy <= r * r
                }
                ImageMaskShape::Star => point_in_5_star(nx, ny),
            };
            if !inside {
                let idx = ((y * width + x) * 4) as usize;
                rgba[idx + 3] = 0;
            }
        }
    }
}

/// Instant Alpha: knocks out pixels within `tolerance` RGB Euclidean distance of `key_rgb`.
pub fn apply_instant_alpha_rgba(rgba: &mut [u8], key_rgb: [u8; 3], tolerance: f32) {
    let t2 = tolerance.max(0.0) * tolerance.max(0.0);
    for px in rgba.as_chunks_mut::<4>().0.iter_mut() {
        let dr = px[0] as f32 - key_rgb[0] as f32;
        let dg = px[1] as f32 - key_rgb[1] as f32;
        let db = px[2] as f32 - key_rgb[2] as f32;
        if dr * dr + dg * dg + db * db <= t2 {
            px[3] = 0;
        }
    }
}

fn point_in_5_star(nx: f32, ny: f32) -> bool {
    let cx = nx - 0.5;
    let cy = ny - 0.5;
    let angle = cy.atan2(cx) + std::f32::consts::FRAC_PI_2;
    let r = (cx * cx + cy * cy).sqrt();
    let sector = std::f32::consts::TAU / 5.0;
    let a = ((angle.rem_euclid(sector)) - sector * 0.5).abs();
    let outer = 0.48_f32;
    let inner = 0.20_f32;
    let t = a / (sector * 0.5);
    let bound = inner + (outer - inner) * t;
    r <= bound
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crop_and_circle_mask_modify_dimensions_and_corner_alpha() {
        let mut rgba = vec![255u8; 10 * 10 * 4];
        let (cw, ch, mut cropped) = apply_crop_rgba(
            10,
            10,
            &rgba,
            ImageCrop {
                left: 0.1,
                top: 0.1,
                right: 0.1,
                bottom: 0.1,
            },
        );
        assert_eq!((cw, ch), (8, 8));
        apply_shape_mask_rgba(cw, ch, &mut cropped, ImageMaskShape::Circle);
        assert_eq!(cropped[3], 0, "top-left corner must be masked transparent");
        let mid = ((4 * cw + 4) * 4) as usize;
        assert_eq!(cropped[mid + 3], 255, "center remains opaque");

        // Instant Alpha removes matching white pixels
        apply_instant_alpha_rgba(&mut rgba, [255, 255, 255], 5.0);
        assert_eq!(rgba[3], 0);
    }
}
