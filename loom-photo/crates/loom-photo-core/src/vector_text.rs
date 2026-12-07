//! Rasterization for `LayerKind::Text` (via `loom-fonts`) and `LayerKind::Vector` (2x2 SDF).

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::{Arc, Mutex, OnceLock};

use loom_fonts::raster::{rasterize_glyph_tile, RasterLimits, RasterRun, RasterTileBounds};
use loom_fonts::{FontCatalog, LoadedFace, ShapeSettings};
use serde::{Deserialize, Serialize};

use crate::{Rect, RgbaImage};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TextLayerSpec {
    pub text: String,
    pub font_size: f32,
    pub color: [u8; 4],
    pub bold: bool,
    pub italic: bool,
    pub x: f32,
    pub y: f32,
}

impl Default for TextLayerSpec {
    fn default() -> Self {
        Self {
            text: "Loom Photo".to_string(),
            font_size: 36.0,
            color: [248, 247, 244, 255],
            bold: true,
            italic: false,
            x: 32.0,
            y: 48.0,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum VectorShapeKind {
    Rectangle,
    RoundedRect,
    Ellipse,
    Line,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct VectorLayerSpec {
    pub shape: VectorShapeKind,
    pub rect: Rect,
    pub fill: Option<[u8; 4]>,
    pub stroke: Option<[u8; 4]>,
    pub stroke_width: f32,
    pub corner_radius: f32,
}

impl Default for VectorLayerSpec {
    fn default() -> Self {
        Self {
            shape: VectorShapeKind::RoundedRect,
            rect: Rect::new(40.0, 40.0, 160.0, 100.0),
            fill: Some([224, 150, 72, 230]),
            stroke: Some([248, 247, 244, 255]),
            stroke_width: 2.0,
            corner_radius: 12.0,
        }
    }
}

fn load_bundled_face(bold: bool, italic: bool) -> Result<Arc<LoadedFace>, String> {
    let catalog = FontCatalog::bundled_only();
    let weight = if bold { 700 } else { 400 };
    let font_ref = catalog
        .resolve("Inter", weight, italic)
        .map_err(|e| format!("failed to resolve bundled Inter font: {e}"))?;
    let face_id = font_ref
        .chain
        .first()
        .ok_or_else(|| "no bundled Inter font faces available".to_string())?;
    catalog
        .load(*face_id)
        .map_err(|e| format!("failed to load bundled Inter font: {e}"))
}

fn pick_bundled_face(bold: bool, italic: bool) -> Result<Arc<LoadedFace>, String> {
    static REG: OnceLock<Result<Arc<LoadedFace>, String>> = OnceLock::new();
    static BOLD: OnceLock<Result<Arc<LoadedFace>, String>> = OnceLock::new();
    static ITALIC: OnceLock<Result<Arc<LoadedFace>, String>> = OnceLock::new();
    static BOLD_ITALIC: OnceLock<Result<Arc<LoadedFace>, String>> = OnceLock::new();
    let slot = match (bold, italic) {
        (false, false) => &REG,
        (true, false) => &BOLD,
        (false, true) => &ITALIC,
        (true, true) => &BOLD_ITALIC,
    };
    slot.get_or_init(|| load_bundled_face(bold, italic)).clone()
}

fn raster_cache() -> &'static Mutex<Vec<(u64, RgbaImage)>> {
    static CACHE: OnceLock<Mutex<Vec<(u64, RgbaImage)>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(Vec::new()))
}

fn cache_lookup(key: u64) -> Option<RgbaImage> {
    let mut guard = raster_cache().lock().ok()?;
    let pos = guard.iter().position(|(k, _)| *k == key)?;
    let item = guard.remove(pos);
    let img = item.1.clone();
    guard.push(item);
    Some(img)
}

fn cache_insert(key: u64, image: &RgbaImage) {
    if let Ok(mut guard) = raster_cache().lock() {
        if guard.len() >= 16 {
            guard.remove(0);
        }
        guard.push((key, image.clone()));
    }
}

/// Rasterizes a `TextLayerSpec` into a straight-alpha `RgbaImage` of size `doc_w x doc_h`.
pub fn rasterize_text_layer(
    spec: &TextLayerSpec,
    doc_w: u32,
    doc_h: u32,
) -> Result<RgbaImage, String> {
    let w = doc_w.max(1);
    let h = doc_h.max(1);
    if spec.text.trim().is_empty() || spec.font_size <= 0.0 {
        return RgbaImage::transparent(w, h);
    }
    let mut hasher = DefaultHasher::new();
    0u8.hash(&mut hasher);
    w.hash(&mut hasher);
    h.hash(&mut hasher);
    spec.text.hash(&mut hasher);
    spec.font_size.to_bits().hash(&mut hasher);
    spec.color.hash(&mut hasher);
    spec.bold.hash(&mut hasher);
    spec.italic.hash(&mut hasher);
    spec.x.to_bits().hash(&mut hasher);
    spec.y.to_bits().hash(&mut hasher);
    let cache_key = hasher.finish();
    if let Some(cached) = cache_lookup(cache_key) {
        return Ok(cached);
    }

    let mut out = RgbaImage::transparent(w, h)?;
    let face = pick_bundled_face(spec.bold, spec.italic)?;
    let font_size = spec.font_size.clamp(6.0, 512.0);
    let line_height = font_size * 1.25;
    let settings = ShapeSettings::default();
    let limits = RasterLimits::default();
    let bounds = RasterTileBounds {
        origin_x_px: 0,
        origin_y_px: 0,
        width_px: out.width,
        height_px: out.height,
    };

    for (line_idx, line) in spec.text.split('\n').enumerate() {
        if line.is_empty() {
            continue;
        }
        let shaped = face.shape(line, font_size, &settings);
        let baseline_y =
            f64::from(spec.y) + f64::from(font_size) + (line_idx as f64) * f64::from(line_height);
        let run = RasterRun {
            face: &face,
            shaped: &shaped,
            font_size_units: font_size,
            pixels_per_unit: 1.0,
            origin_x_px: f64::from(spec.x),
            baseline_y_px: baseline_y,
            variations: &[],
            synthetic_bold: false,
            synthetic_italic: false,
            color: spec.color,
        };
        let tile = rasterize_glyph_tile(&[run], bounds, limits)
            .map_err(|e| format!("text rasterization failed: {e}"))?;
        // Un-premultiply and alpha-over onto `out`.
        for (dst, src) in out
            .pixels
            .chunks_exact_mut(4)
            .zip(tile.rgba_premultiplied.chunks_exact(4))
        {
            let sa = src[3];
            if sa == 0 {
                continue;
            }
            let s_alpha = f32::from(sa) / 255.0;
            let sr = (f32::from(src[0]) / s_alpha).clamp(0.0, 255.0);
            let sg = (f32::from(src[1]) / s_alpha).clamp(0.0, 255.0);
            let sb = (f32::from(src[2]) / s_alpha).clamp(0.0, 255.0);
            let d_alpha = f32::from(dst[3]) / 255.0;
            let out_a = s_alpha + d_alpha * (1.0 - s_alpha);
            if out_a <= f32::EPSILON {
                continue;
            }
            dst[0] = ((sr * s_alpha + f32::from(dst[0]) * d_alpha * (1.0 - s_alpha)) / out_a)
                .round()
                .clamp(0.0, 255.0) as u8;
            dst[1] = ((sg * s_alpha + f32::from(dst[1]) * d_alpha * (1.0 - s_alpha)) / out_a)
                .round()
                .clamp(0.0, 255.0) as u8;
            dst[2] = ((sb * s_alpha + f32::from(dst[2]) * d_alpha * (1.0 - s_alpha)) / out_a)
                .round()
                .clamp(0.0, 255.0) as u8;
            dst[3] = (out_a * 255.0).round().clamp(0.0, 255.0) as u8;
        }
    }
    cache_insert(cache_key, &out);
    Ok(out)
}

fn sdf_rounded_rect(px: f32, py: f32, rect: Rect, radius: f32) -> f32 {
    let cx = rect.x + rect.width * 0.5;
    let cy = rect.y + rect.height * 0.5;
    let hx = (rect.width * 0.5).max(0.5);
    let hy = (rect.height * 0.5).max(0.5);
    let r = radius.clamp(0.0, hx.min(hy));
    let dx = (px - cx).abs() - (hx - r);
    let dy = (py - cy).abs() - (hy - r);
    let outside = (dx.max(0.0).powi(2) + dy.max(0.0).powi(2)).sqrt();
    let inside = dx.max(dy).min(0.0);
    outside + inside - r
}

fn sdf_ellipse(px: f32, py: f32, rect: Rect) -> f32 {
    let cx = rect.x + rect.width * 0.5;
    let cy = rect.y + rect.height * 0.5;
    let rx = (rect.width * 0.5).max(0.5);
    let ry = (rect.height * 0.5).max(0.5);
    let nx = (px - cx) / rx;
    let ny = (py - cy) / ry;
    let d = (nx * nx + ny * ny).sqrt();
    (d - 1.0) * rx.min(ry)
}

fn sdf_segment(px: f32, py: f32, x0: f32, y0: f32, x1: f32, y1: f32) -> f32 {
    let vx = x1 - x0;
    let vy = y1 - y0;
    let wx = px - x0;
    let wy = py - y0;
    let len_sq = vx * vx + vy * vy;
    let t = if len_sq <= f32::EPSILON {
        0.0
    } else {
        ((wx * vx + wy * vy) / len_sq).clamp(0.0, 1.0)
    };
    let dx = wx - t * vx;
    let dy = wy - t * vy;
    (dx * dx + dy * dy).sqrt()
}

/// Rasterizes a `VectorLayerSpec` with 2x2 supersampled antialiasing.
pub fn rasterize_vector_layer(
    spec: &VectorLayerSpec,
    doc_w: u32,
    doc_h: u32,
) -> Result<RgbaImage, String> {
    let w = doc_w.max(1);
    let h = doc_h.max(1);
    let mut hasher = DefaultHasher::new();
    1u8.hash(&mut hasher);
    w.hash(&mut hasher);
    h.hash(&mut hasher);
    (spec.shape as u8).hash(&mut hasher);
    spec.rect.x.to_bits().hash(&mut hasher);
    spec.rect.y.to_bits().hash(&mut hasher);
    spec.rect.width.to_bits().hash(&mut hasher);
    spec.rect.height.to_bits().hash(&mut hasher);
    spec.fill.hash(&mut hasher);
    spec.stroke.hash(&mut hasher);
    spec.stroke_width.to_bits().hash(&mut hasher);
    spec.corner_radius.to_bits().hash(&mut hasher);
    let cache_key = hasher.finish();
    if let Some(cached) = cache_lookup(cache_key) {
        return Ok(cached);
    }

    let mut out = RgbaImage::transparent(w, h)?;
    let stroke_half = (spec.stroke_width.max(0.0)) * 0.5;
    let min_x = ((spec.rect.x - stroke_half - 2.0).floor() as i32).max(0) as u32;
    let min_y = ((spec.rect.y - stroke_half - 2.0).floor() as i32).max(0) as u32;
    let max_x = ((spec.rect.right() + stroke_half + 2.0).ceil() as u32).min(out.width);
    let max_y = ((spec.rect.bottom() + stroke_half + 2.0).ceil() as u32).min(out.height);

    let offsets = [0.25f32, 0.75f32];
    for y in min_y..max_y {
        for x in min_x..max_x {
            let mut acc_r = 0.0f32;
            let mut acc_g = 0.0f32;
            let mut acc_b = 0.0f32;
            let mut acc_a = 0.0f32;

            for oy in offsets {
                for ox in offsets {
                    let px = x as f32 + ox;
                    let py = y as f32 + oy;
                    let dist = match spec.shape {
                        VectorShapeKind::Rectangle => sdf_rounded_rect(px, py, spec.rect, 0.0),
                        VectorShapeKind::RoundedRect => {
                            sdf_rounded_rect(px, py, spec.rect, spec.corner_radius)
                        }
                        VectorShapeKind::Ellipse => sdf_ellipse(px, py, spec.rect),
                        VectorShapeKind::Line => sdf_segment(
                            px,
                            py,
                            spec.rect.x,
                            spec.rect.y,
                            spec.rect.right(),
                            spec.rect.bottom(),
                        ),
                    };

                    let mut sample = [0.0f32; 4];
                    if spec.shape != VectorShapeKind::Line {
                        if let Some(fill) = spec.fill {
                            let cov = (0.5 - dist).clamp(0.0, 1.0);
                            if cov > 0.0 {
                                let a = (f32::from(fill[3]) / 255.0) * cov;
                                sample = [
                                    f32::from(fill[0]) * a,
                                    f32::from(fill[1]) * a,
                                    f32::from(fill[2]) * a,
                                    a,
                                ];
                            }
                        }
                    }
                    if let Some(stroke) = spec.stroke {
                        if stroke_half > 0.0 {
                            let edge_dist = if spec.shape == VectorShapeKind::Line {
                                dist - stroke_half
                            } else {
                                dist.abs() - stroke_half
                            };
                            let cov = (0.5 - edge_dist).clamp(0.0, 1.0);
                            if cov > 0.0 {
                                let sa = (f32::from(stroke[3]) / 255.0) * cov;
                                let inv = 1.0 - sa;
                                sample[0] = f32::from(stroke[0]) * sa + sample[0] * inv;
                                sample[1] = f32::from(stroke[1]) * sa + sample[1] * inv;
                                sample[2] = f32::from(stroke[2]) * sa + sample[2] * inv;
                                sample[3] = sa + sample[3] * inv;
                            }
                        }
                    }
                    acc_r += sample[0];
                    acc_g += sample[1];
                    acc_b += sample[2];
                    acc_a += sample[3];
                }
            }
            let a = (acc_a * 0.25).clamp(0.0, 1.0);
            if a > 0.001 {
                let r = (acc_r * 0.25 / a).round().clamp(0.0, 255.0) as u8;
                let g = (acc_g * 0.25 / a).round().clamp(0.0, 255.0) as u8;
                let b = (acc_b * 0.25 / a).round().clamp(0.0, 255.0) as u8;
                let alpha = (a * 255.0).round().clamp(0.0, 255.0) as u8;
                out.set_pixel(x, y, [r, g, b, alpha]);
            }
        }
    }
    cache_insert(cache_key, &out);
    Ok(out)
}
