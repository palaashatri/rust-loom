//! Pixelmator Pro-grade mask, repair, selection-inversion, and clone-snapshot operations.

use crate::{Layer, LayerKind, PhotoCanvas, Rect, RgbaImage};

impl PhotoCanvas {
    /// Removes an attached mask from a layer, returning `true` if a mask existed.
    pub fn remove_layer_mask(&mut self, layer_id: &str) -> bool {
        self.layer_masks.remove(layer_id).is_some()
    }

    /// Spot-healing / Repair brush: samples perimeter pixels around the dab stroke
    /// and blends healed color smoothly over damaged pixels in premultiplied alpha space.
    pub fn repair_stroke_on_layer(
        &mut self,
        layer_id: &str,
        p0: (f32, f32),
        p1: (f32, f32),
        radius: f32,
        hardness: f32,
    ) -> Result<(), String> {
        let layer = self
            .document
            .layers
            .iter()
            .find(|l| l.id == layer_id)
            .ok_or_else(|| format!("unknown layer '{layer_id}'"))?;
        if layer.locked || layer.kind != LayerKind::Pixel {
            return Err("active layer must be an unlocked pixel layer".into());
        }
        let img = self
            .layer_images
            .get_mut(layer_id)
            .ok_or_else(|| format!("layer '{layer_id}' has no pixel buffer"))?;
        let w = img.width as i32;
        let h = img.height as i32;
        let r = radius.clamp(1.0, 128.0);
        let ring_r = (r * 1.6).ceil() as i32;
        let min_x = ((p0.0.min(p1.0) - r).floor() as i32).max(0);
        let max_x = ((p0.0.max(p1.0) + r).ceil() as i32).min(w - 1);
        let min_y = ((p0.1.min(p1.1) - r).floor() as i32).max(0);
        let max_y = ((p0.1.max(p1.1) + r).ceil() as i32).min(h - 1);
        if min_x > max_x || min_y > max_y {
            return Ok(());
        }
        let dx = p1.0 - p0.0;
        let dy = p1.1 - p0.1;
        let seg_len_sq = dx * dx + dy * dy;
        let mut sum_rgb = [0.0f64; 3];
        let mut sum_a = 0.0f64;
        let mut sum_w = 0.0f64;
        // Sampling finishes before any pixel is written, so no copy is needed.
        let src = &img.pixels;
        let s_min_x = (min_x - ring_r).max(0);
        let s_max_x = (max_x + ring_r).min(w - 1);
        let s_min_y = (min_y - ring_r).max(0);
        let s_max_y = (max_y + ring_r).min(h - 1);
        for sy in s_min_y..=s_max_y {
            for sx in s_min_x..=s_max_x {
                let d = dist_to_segment(sx as f32 + 0.5, sy as f32 + 0.5, p0, p1, seg_len_sq);
                if d > r && d <= r * 1.65 {
                    let idx = ((sy * w + sx) * 4) as usize;
                    let a = src[idx + 3] as f64 / 255.0;
                    if a > 0.01 {
                        let weight = 1.0 / (1.0 + (d - r) as f64);
                        sum_rgb[0] += src[idx] as f64 * a * weight;
                        sum_rgb[1] += src[idx + 1] as f64 * a * weight;
                        sum_rgb[2] += src[idx + 2] as f64 * a * weight;
                        sum_a += a * weight;
                        sum_w += weight;
                    }
                }
            }
        }
        if sum_a <= 1e-6 || sum_w <= 1e-6 {
            return Ok(());
        }
        let heal_a = (sum_a / sum_w).clamp(0.0, 1.0);
        let heal_r = (sum_rgb[0] / sum_a).clamp(0.0, 255.0);
        let heal_g = (sum_rgb[1] / sum_a).clamp(0.0, 255.0);
        let heal_b = (sum_rgb[2] / sum_a).clamp(0.0, 255.0);
        let soft = (1.0 - hardness.clamp(0.0, 1.0)).max(0.15);
        for y in min_y..=max_y {
            for x in min_x..=max_x {
                let d = dist_to_segment(x as f32 + 0.5, y as f32 + 0.5, p0, p1, seg_len_sq);
                if d <= r {
                    let falloff = (1.0 - (d / r).powf(1.0 / soft)).clamp(0.0, 1.0) as f64;
                    let idx = ((y * w + x) * 4) as usize;
                    let dst_a = img.pixels[idx + 3] as f64 / 255.0;
                    let out_a = heal_a * falloff + dst_a * (1.0 - falloff);
                    if out_a <= 1e-6 {
                        img.pixels[idx..idx + 4].copy_from_slice(&[0, 0, 0, 0]);
                    } else {
                        let inv = 1.0 - falloff;
                        img.pixels[idx] = ((heal_r * heal_a * falloff
                            + img.pixels[idx] as f64 * dst_a * inv)
                            / out_a)
                            .round()
                            .clamp(0.0, 255.0) as u8;
                        img.pixels[idx + 1] = ((heal_g * heal_a * falloff
                            + img.pixels[idx + 1] as f64 * dst_a * inv)
                            / out_a)
                            .round()
                            .clamp(0.0, 255.0) as u8;
                        img.pixels[idx + 2] = ((heal_b * heal_a * falloff
                            + img.pixels[idx + 2] as f64 * dst_a * inv)
                            / out_a)
                            .round()
                            .clamp(0.0, 255.0) as u8;
                        img.pixels[idx + 3] = (out_a * 255.0).round().clamp(0.0, 255.0) as u8;
                    }
                }
            }
        }
        Ok(())
    }

    /// Feathers a layer's 8-bit mask using a fast separable box blur.
    pub fn feather_layer_mask(&mut self, layer_id: &str, radius: u32) -> Result<(), String> {
        if radius == 0 {
            return Ok(());
        }
        let w = self.document.width as usize;
        let h = self.document.height as usize;
        let mask = self
            .layer_masks
            .get_mut(layer_id)
            .ok_or_else(|| "active layer has no mask".to_string())?;
        if mask.len() != w * h {
            return Err("mask dimensions do not match document".into());
        }
        let r = (radius as usize).max(1);
        let mut tmp = vec![0u8; w * h];
        for (src, dst) in mask.chunks_exact(w).zip(tmp.chunks_exact_mut(w)) {
            box_blur(w, r, |x| src[x], |x, v| dst[x] = v);
        }
        for x in 0..w {
            box_blur(h, r, |y| tmp[y * w + x], |y, v| mask[y * w + x] = v);
        }
        Ok(())
    }

    /// Duplicates the selected pixels on the active pixel layer into a new layer above it (`Cmd+J`).
    pub fn duplicate_selection_to_layer(
        &mut self,
        wand_mask: Option<&[u8]>,
    ) -> Result<String, String> {
        let sel = self
            .document
            .selection
            .ok_or_else(|| "no active selection".to_string())?;
        let active_idx = self.document.active_layer_index;
        let active = self
            .document
            .layers
            .get(active_idx)
            .ok_or_else(|| "no active layer".to_string())?
            .clone();
        if active.kind != LayerKind::Pixel {
            return Err("select a pixel layer to duplicate selection".into());
        }
        let src = self
            .layer_images
            .get(&active.id)
            .ok_or_else(|| "active layer has no pixels".to_string())?;
        let composed = self.document.canvas_transform.compose(active.transform);
        let inv = composed
            .inverse()
            .ok_or_else(|| "singular layer transform".to_string())?;
        let w = self.document.width;
        let h = self.document.height;
        let mut out = RgbaImage::transparent(w, h)?;
        let min_x = (sel.x.floor() as i32).max(0) as u32;
        let min_y = (sel.y.floor() as i32).max(0) as u32;
        let max_x = ((sel.x + sel.width).ceil() as u32).min(w);
        let max_y = ((sel.y + sel.height).ceil() as u32).min(h);
        for y in min_y..max_y {
            for x in min_x..max_x {
                let idx = (y * w + x) as usize;
                let selected = wand_mask
                    .and_then(|m| m.get(idx).copied())
                    .map_or(true, |v| v > 0);
                if selected {
                    let dx = x as f32 + 0.5;
                    let dy = y as f32 + 0.5;
                    let lx = (inv.a * dx + inv.c * dy + inv.tx).floor() as i32;
                    let ly = (inv.b * dx + inv.d * dy + inv.ty).floor() as i32;
                    if lx >= 0 && ly >= 0 && (lx as u32) < src.width && (ly as u32) < src.height {
                        if let Some(px) = src.pixel(lx as u32, ly as u32) {
                            let _ = out.set_pixel(x, y, px);
                        }
                    }
                }
            }
        }
        let new_id = (1..)
            .map(|n| format!("layer-sel-{n}"))
            .find(|id| !self.document.layers.iter().any(|l| l.id == *id))
            .unwrap();
        let new_layer = Layer::new_pixel(new_id.clone(), format!("{} Selection", active.name));
        let insert_idx = (active_idx + 1).min(self.document.layers.len());
        self.document.layers.insert(insert_idx, new_layer);
        self.document.active_layer_index = insert_idx;
        self.set_layer_image(&new_id, out)?;
        Ok(new_id)
    }

    /// Renders a translucent ruby-red mask overlay image for Pixelmator Pro mask editing.
    pub fn render_mask_overlay(&self, layer_id: &str, max_w: u32, max_h: u32) -> Option<RgbaImage> {
        let mask = self.layer_masks.get(layer_id)?;
        let dw = self.document.width.max(1);
        let dh = self.document.height.max(1);
        if mask.len() != (dw * dh) as usize {
            return None;
        }
        let scale = (max_w as f32 / dw as f32)
            .min(max_h as f32 / dh as f32)
            .min(1.0);
        let tw = (dw as f32 * scale).max(1.0).round() as u32;
        let th = (dh as f32 * scale).max(1.0).round() as u32;
        let inv = self
            .document
            .layers
            .iter()
            .find(|l| l.id == layer_id)
            .and_then(|l| {
                self.document
                    .canvas_transform
                    .compose(l.transform)
                    .inverse()
            });
        let mut img = RgbaImage::transparent(tw, th).ok()?;
        let mut any_masked = false;
        for y in 0..th {
            let sy = ((y as f32 / th as f32) * dh as f32).min((dh - 1) as f32);
            for x in 0..tw {
                let sx = ((x as f32 / tw as f32) * dw as f32).min((dw - 1) as f32);
                let (lx, ly) = if let Some(inv) = inv {
                    let dx = sx + 0.5;
                    let dy = sy + 0.5;
                    (
                        (inv.a * dx + inv.c * dy + inv.tx).floor() as i32,
                        (inv.b * dx + inv.d * dy + inv.ty).floor() as i32,
                    )
                } else {
                    (sx as i32, sy as i32)
                };
                let m = if lx >= 0 && ly >= 0 && (lx as u32) < dw && (ly as u32) < dh {
                    mask[(ly as u32 * dw + lx as u32) as usize]
                } else {
                    255
                };
                let inv = 255u8.saturating_sub(m);
                let alpha = ((inv as f32 / 255.0) * 145.0).round() as u8;
                if alpha > 0 {
                    any_masked = true;
                    let _ = img.set_pixel(x, y, [225, 48, 64, alpha]);
                }
            }
        }
        if !any_masked {
            for y in 0..th {
                for x in 0..tw {
                    if x < 3 || y < 3 || x + 3 >= tw || y + 3 >= th {
                        let _ = img.set_pixel(x, y, [230, 45, 70, 180]);
                    }
                }
            }
        }
        Some(img)
    }
}

/// One box-blur pass over `len` samples with a running sum, so the cost does
/// not grow with the radius. The window is cut off at both ends.
fn box_blur(len: usize, r: usize, get: impl Fn(usize) -> u8, mut set: impl FnMut(usize, u8)) {
    let mut sum: u64 = (0..len.min(r.saturating_add(1)))
        .map(|i| u64::from(get(i)))
        .sum();
    for i in 0..len {
        let first = i.saturating_sub(r);
        let last = i.saturating_add(r).min(len - 1);
        set(i, (sum / (last - first + 1) as u64) as u8);
        if i + r + 1 < len {
            sum += u64::from(get(i + r + 1));
        }
        if i >= r {
            sum -= u64::from(get(i - r));
        }
    }
}

/// Produces an inverted full-canvas selection mask from the current rect or wand mask.
pub fn invert_selection_mask(
    doc_w: u32,
    doc_h: u32,
    sel: Option<Rect>,
    wand_mask: Option<&[u8]>,
) -> (Rect, Vec<u8>) {
    let w = doc_w.max(1);
    let h = doc_h.max(1);
    let mut mask = vec![255u8; (w as usize).saturating_mul(h as usize)];
    if let Some(wm) = wand_mask.filter(|m| m.len() == (w as usize).saturating_mul(h as usize)) {
        for (dst, &src) in mask.iter_mut().zip(wm.iter()) {
            *dst = if src > 0 { 0 } else { 255 };
        }
    } else if let Some(r) = sel {
        let x0 = (r.x.floor() as i32).max(0) as u32;
        let y0 = (r.y.floor() as i32).max(0) as u32;
        let x1 = ((r.x + r.width).ceil() as u32).min(w);
        let y1 = ((r.y + r.height).ceil() as u32).min(h);
        for y in y0..y1 {
            for x in x0..x1 {
                mask[(y * w + x) as usize] = 0;
            }
        }
    }
    (Rect::new(0.0, 0.0, w as f32, h as f32), mask)
}

/// Premultiplied Porter-Duff clone stamp sampling from a stroke-start snapshot.
pub fn clone_stamp_from_snapshot(
    canvas: &mut RgbaImage,
    snapshot: &RgbaImage,
    seg: ((f32, f32), (f32, f32)),
    offset: (f32, f32),
    radius: f32,
    hardness: f32,
    opacity: f32,
) {
    let (p0, p1) = seg;
    let w = canvas.width as i32;
    let h = canvas.height as i32;
    let r = radius.clamp(1.0, 128.0);
    let op = opacity.clamp(0.05, 1.0) as f64;
    let soft = (1.0 - hardness.clamp(0.0, 1.0)).max(0.15);
    let dx = p1.0 - p0.0;
    let dy = p1.1 - p0.1;
    let seg_len_sq = dx * dx + dy * dy;
    let min_x = ((p0.0.min(p1.0) - r).floor() as i32).max(0);
    let max_x = ((p0.0.max(p1.0) + r).ceil() as i32).min(w - 1);
    let min_y = ((p0.1.min(p1.1) - r).floor() as i32).max(0);
    let max_y = ((p0.1.max(p1.1) + r).ceil() as i32).min(h - 1);
    for y in min_y..=max_y {
        for x in min_x..=max_x {
            let d = dist_to_segment(x as f32 + 0.5, y as f32 + 0.5, p0, p1, seg_len_sq);
            if d > r {
                continue;
            }
            let sx = (x as f32 + offset.0).round() as i32;
            let sy = (y as f32 + offset.1).round() as i32;
            if sx < 0 || sy < 0 || sx >= snapshot.width as i32 || sy >= snapshot.height as i32 {
                continue;
            }
            let Some(sample) = snapshot.pixel(sx as u32, sy as u32) else {
                continue;
            };
            let falloff = (1.0 - (d / r).powf(1.0 / soft)).clamp(0.0, 1.0) as f64;
            let src_a = (sample[3] as f64 / 255.0) * falloff * op;
            if src_a <= 0.0 {
                continue;
            }
            let idx = ((y * w + x) * 4) as usize;
            let dst_a = canvas.pixels[idx + 3] as f64 / 255.0;
            let out_a = src_a + dst_a * (1.0 - src_a);
            if out_a <= 1e-6 {
                canvas.pixels[idx..idx + 4].copy_from_slice(&[0, 0, 0, 0]);
            } else {
                let inv = 1.0 - src_a;
                for (c, dst) in canvas.pixels[idx..idx + 3].iter_mut().enumerate() {
                    *dst = ((sample[c] as f64 * src_a + *dst as f64 * dst_a * inv) / out_a)
                        .round()
                        .clamp(0.0, 255.0) as u8;
                }
                canvas.pixels[idx + 3] = (out_a * 255.0).round().clamp(0.0, 255.0) as u8;
            }
        }
    }
}

fn dist_to_segment(px: f32, py: f32, p0: (f32, f32), p1: (f32, f32), seg_len_sq: f32) -> f32 {
    if seg_len_sq <= 1e-6 {
        return ((px - p0.0).powi(2) + (py - p0.1).powi(2)).sqrt();
    }
    let t =
        (((px - p0.0) * (p1.0 - p0.0) + (py - p0.1) * (p1.1 - p0.1)) / seg_len_sq).clamp(0.0, 1.0);
    let proj_x = p0.0 + t * (p1.0 - p0.0);
    let proj_y = p0.1 + t * (p1.1 - p0.1);
    ((px - proj_x).powi(2) + (py - proj_y).powi(2)).sqrt()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{PhotoCanvas as Canvas, PhotoDocument as Document};

    #[test]
    fn repair_stroke_heals_bright_blemish() {
        let mut img = RgbaImage::solid(5, 5, [40, 80, 120, 255]).unwrap();
        img.set_pixel(2, 2, [255, 255, 255, 255]);
        let mut doc = Document::new("doc", "t", 5, 5);
        if doc.layers.is_empty() {
            doc.add_layer(crate::Layer::new_pixel("bg", "Background"));
        }
        let mut canvas = Canvas::new(doc).unwrap();
        let id = canvas.document.layers[0].id.clone();
        canvas.set_layer_image(&id, img).unwrap();
        canvas
            .repair_stroke_on_layer(&id, (2.0, 2.0), (2.0, 2.0), 1.5, 0.8)
            .unwrap();
        let healed = canvas.layer_image(&id).unwrap().pixel(2, 2).unwrap();
        assert!(
            healed[0] < 120,
            "blemish should be healed toward 40, got {healed:?}"
        );
    }

    #[test]
    fn feather_mask_and_invert_selection_and_duplicate_and_clone_snapshot() {
        let mut doc = Document::new("doc", "t", 4, 4);
        if doc.layers.is_empty() {
            doc.add_layer(crate::Layer::new_pixel("bg", "Background"));
        }
        let id = doc.layers[0].id.clone();
        doc.set_selection(Some(Rect::new(0.0, 0.0, 2.0, 2.0)))
            .unwrap();
        let mut canvas = Canvas::new(doc).unwrap();
        let mut img = RgbaImage::solid(4, 4, [10, 20, 30, 255]).unwrap();
        img.set_pixel(0, 0, [200, 10, 10, 255]);
        canvas.set_layer_image(&id, img).unwrap();

        let mut mask = vec![0u8; 16];
        mask[5] = 255;
        canvas.set_layer_mask(&id, mask).unwrap();
        canvas.feather_layer_mask(&id, 1).unwrap();
        assert!(canvas.layer_mask(&id).unwrap()[4] > 0);

        let dup_id = canvas.duplicate_selection_to_layer(None).unwrap();
        assert_eq!(
            canvas.layer_image(&dup_id).unwrap().pixel(0, 0).unwrap(),
            [200, 10, 10, 255]
        );
        assert_eq!(
            canvas.layer_image(&dup_id).unwrap().pixel(3, 3).unwrap()[3],
            0
        );

        let (inv_rect, inv_mask) =
            invert_selection_mask(4, 4, Some(Rect::new(0.0, 0.0, 2.0, 2.0)), None);
        assert_eq!(inv_rect, Rect::new(0.0, 0.0, 4.0, 4.0));
        assert_eq!(inv_mask[0], 0);
        assert_eq!(inv_mask[15], 255);

        let mut dst = RgbaImage::solid(4, 4, [0, 0, 0, 255]).unwrap();
        let snap = RgbaImage::solid(4, 4, [90, 180, 45, 255]).unwrap();
        clone_stamp_from_snapshot(
            &mut dst,
            &snap,
            ((2.0, 2.0), (2.0, 2.0)),
            (0.0, 0.0),
            1.5,
            1.0,
            1.0,
        );
        let cloned = dst.pixel(2, 2).unwrap();
        assert!(
            (cloned[0] as i32 - 90).abs() <= 2
                && (cloned[1] as i32 - 180).abs() <= 2
                && (cloned[2] as i32 - 45).abs() <= 2
                && cloned[3] == 255,
            "got {cloned:?}"
        );
    }
}
