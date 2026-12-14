//! Document resize, bilinear resampling, flatten, merge down, delete selection, and OpenRaster export.

use image::ImageEncoder;
use loom_package::zip::PackageArchive;

use crate::compositing::{apply_adjustment, blend_transformed_image};
use crate::vector_text::{rasterize_text_layer_cached, rasterize_vector_layer_cached};
use crate::{
    clone_stamp, encode_png, erase_stroke, paint_stroke, AffineTransform2D, BlendMode, BrushConfig,
    CropAspectRatio, Layer, LayerKind, PhotoCanvas, Rect, RgbaImage,
};

/// Smoothly resamples `image` to `width x height` using bilinear interpolation.
pub fn resize_bilinear(image: &RgbaImage, width: u32, height: u32) -> Result<RgbaImage, String> {
    image.validate()?;
    if width == 0 || height == 0 {
        return Err("target dimensions must be positive".into());
    }
    if width == image.width && height == image.height {
        return Ok(image.clone());
    }
    let mut out = RgbaImage::transparent(width, height)?;
    let sx_scale = image.width as f32 / width as f32;
    let sy_scale = image.height as f32 / height as f32;
    let max_x = image.width.saturating_sub(1) as usize;
    let max_y = image.height.saturating_sub(1) as usize;
    let src_w = image.width as usize;

    let mut x_map = Vec::with_capacity(width as usize);
    for x in 0..width {
        let gx = (x as f32 + 0.5) * sx_scale - 0.5;
        let x0 = (gx.floor() as isize).clamp(0, max_x as isize) as usize;
        let x1 = (x0 + 1).min(max_x);
        let tx = (gx - x0 as f32).clamp(0.0, 1.0);
        x_map.push((x0, x1, tx, 1.0 - tx));
    }

    for y in 0..height {
        let gy = (y as f32 + 0.5) * sy_scale - 0.5;
        let y0 = (gy.floor() as isize).clamp(0, max_y as isize) as usize;
        let y1 = (y0 + 1).min(max_y);
        let ty = (gy - y0 as f32).clamp(0.0, 1.0);
        let wy0 = 1.0 - ty;
        let row0 = y0 * src_w;
        let row1 = y1 * src_w;
        let dst_row = y as usize * width as usize;

        for (x, &(x0, x1, tx, wx0)) in x_map.iter().enumerate() {
            let i00 = (row0 + x0) * 4;
            let i10 = (row0 + x1) * 4;
            let i01 = (row1 + x0) * 4;
            let i11 = (row1 + x1) * 4;
            let w00 = wx0 * wy0;
            let w10 = tx * wy0;
            let w01 = wx0 * ty;
            let w11 = tx * ty;
            let di = (dst_row + x) * 4;
            let mut acc_r = 0.0f32;
            let mut acc_g = 0.0f32;
            let mut acc_b = 0.0f32;
            let mut acc_a = 0.0f32;
            for (idx, w) in [(i00, w00), (i10, w10), (i01, w01), (i11, w11)] {
                let a = image.pixels[idx + 3] as f32 / 255.0;
                let wa = w * a;
                acc_r += image.pixels[idx] as f32 * wa;
                acc_g += image.pixels[idx + 1] as f32 * wa;
                acc_b += image.pixels[idx + 2] as f32 * wa;
                acc_a += wa;
            }
            if acc_a <= 1e-6 {
                out.pixels[di..di + 4].copy_from_slice(&[0, 0, 0, 0]);
            } else {
                out.pixels[di] = (acc_r / acc_a).round().clamp(0.0, 255.0) as u8;
                out.pixels[di + 1] = (acc_g / acc_a).round().clamp(0.0, 255.0) as u8;
                out.pixels[di + 2] = (acc_b / acc_a).round().clamp(0.0, 255.0) as u8;
                out.pixels[di + 3] = (acc_a * 255.0).round().clamp(0.0, 255.0) as u8;
            }
        }
    }
    Ok(out)
}

/// Fast nearest-neighbor downsample for 60 FPS interactive canvas previews.
pub fn resize_fast_preview(
    image: &RgbaImage,
    width: u32,
    height: u32,
) -> Result<RgbaImage, String> {
    image.validate()?;
    if width == 0 || height == 0 {
        return Err("target dimensions must be positive".into());
    }
    if width == image.width && height == image.height {
        return Ok(image.clone());
    }
    let mut out = RgbaImage::transparent(width, height)?;
    let src_w = image.width as usize;
    let dst_w = width as usize;
    let x_lut: Vec<usize> = (0..width)
        .map(|x| {
            (((x as f32 + 0.5) * image.width as f32 / width as f32) as usize)
                .min(image.width.saturating_sub(1) as usize)
        })
        .collect();
    for y in 0..height {
        let sy = (((y as f32 + 0.5) * image.height as f32 / height as f32) as usize)
            .min(image.height.saturating_sub(1) as usize);
        let src_row = sy * src_w;
        let dst_row = y as usize * dst_w;
        for (x, &sx) in x_lut.iter().enumerate() {
            let si = (src_row + sx) * 4;
            let di = (dst_row + x) * 4;
            out.pixels[di..di + 4].copy_from_slice(&image.pixels[si..si + 4]);
        }
    }
    Ok(out)
}

/// Computes centered aspect-ratio crop bounds for `(width, height)` without allocating an image.
pub fn aspect_crop_bounds_for_size(
    width: u32,
    height: u32,
    ratio: CropAspectRatio,
) -> (u32, u32, u32, u32) {
    let w = width.max(1);
    let h = height.max(1);
    let Some((rw, rh)) = (match ratio {
        CropAspectRatio::Free => None,
        CropAspectRatio::Square1x1 => Some((1.0f32, 1.0f32)),
        CropAspectRatio::Standard4x3 => Some((4.0, 3.0)),
        CropAspectRatio::Photo3x2 => Some((3.0, 2.0)),
        CropAspectRatio::Widescreen16x9 => Some((16.0, 9.0)),
    }) else {
        return (0, 0, w, h);
    };
    let target_aspect = rw / rh;
    let cur_aspect = w as f32 / h as f32;
    let (cw, ch) = if cur_aspect > target_aspect {
        (((h as f32 * target_aspect).round() as u32).clamp(1, w), h)
    } else {
        (w, ((w as f32 / target_aspect).round() as u32).clamp(1, h))
    };
    ((w - cw) / 2, (h - ch) / 2, cw, ch)
}

fn resample_mask(mask: &[u8], old_w: u32, old_h: u32, new_w: u32, new_h: u32) -> Vec<u8> {
    let mut out = vec![0u8; new_w as usize * new_h as usize];
    for y in 0..new_h {
        let sy = (((y as f32 + 0.5) / new_h as f32) * old_h as f32) as u32;
        let sy = sy.min(old_h.saturating_sub(1));
        for x in 0..new_w {
            let sx = (((x as f32 + 0.5) / new_w as f32) * old_w as f32) as u32;
            let sx = sx.min(old_w.saturating_sub(1));
            out[y as usize * new_w as usize + x as usize] =
                mask[sy as usize * old_w as usize + sx as usize];
        }
    }
    out
}

impl PhotoCanvas {
    /// Paints a brush stroke in-place on a pixel layer without exposing buffer structural resize.
    pub fn paint_stroke_on_layer(
        &mut self,
        layer_id: &str,
        from: (f32, f32),
        to: (f32, f32),
        spacing: f32,
        config: &BrushConfig,
    ) -> Result<(), String> {
        let img = self
            .layer_images
            .get_mut(layer_id)
            .ok_or_else(|| "active pixel layer has no raster payload".to_string())?;
        paint_stroke(img, from, to, spacing, config);
        Ok(())
    }

    /// Erases a stroke in-place on a pixel layer.
    #[allow(clippy::too_many_arguments)]
    pub fn erase_stroke_on_layer(
        &mut self,
        layer_id: &str,
        from: (f32, f32),
        to: (f32, f32),
        spacing: f32,
        radius: f32,
        hardness: f32,
        opacity: f32,
    ) -> Result<(), String> {
        let img = self
            .layer_images
            .get_mut(layer_id)
            .ok_or_else(|| "active pixel layer has no raster payload".to_string())?;
        erase_stroke(img, from, to, spacing, radius, hardness, opacity);
        Ok(())
    }

    /// Applies a clone-stamp stroke in-place on a pixel layer.
    pub fn clone_stamp_on_layer(
        &mut self,
        layer_id: &str,
        from: (f32, f32),
        to: (f32, f32),
        source_offset: (f32, f32),
        spacing: f32,
        config: &BrushConfig,
    ) -> Result<(), String> {
        let img = self
            .layer_images
            .get_mut(layer_id)
            .ok_or_else(|| "active pixel layer has no raster payload".to_string())?;
        clone_stamp(img, from, to, source_offset, spacing, config);
        Ok(())
    }

    /// Returns fixed-length mutable slice access to an attached mask for a layer.
    pub fn layer_mask_mut(&mut self, layer_id: &str) -> Option<&mut [u8]> {
        self.layer_masks.get_mut(layer_id).map(Vec::as_mut_slice)
    }

    /// Composites visible non-adjustment/non-filter layers without document crop (fast Compare Original).
    pub fn composite_without_adjustments(&self) -> Result<RgbaImage, String> {
        self.document.validate()?;
        let mut output = RgbaImage::transparent(self.document.width, self.document.height)?;
        for layer in &self.document.layers {
            if !layer.visible
                || layer.opacity <= 0.0
                || layer.kind == LayerKind::Adjustment
                || layer.kind == LayerKind::Filter
            {
                continue;
            }
            match layer.kind {
                LayerKind::Pixel => {
                    let Some(source) = self.layer_images.get(&layer.id) else {
                        continue;
                    };
                    blend_transformed_image(
                        &mut output,
                        source,
                        self.layer_masks.get(&layer.id),
                        layer,
                        &self.document.canvas_transform,
                    )?;
                }
                LayerKind::Text => {
                    if let Some(spec) = &layer.text_spec {
                        let source = rasterize_text_layer_cached(
                            spec,
                            self.document.width,
                            self.document.height,
                        )?;
                        blend_transformed_image(
                            &mut output,
                            &source,
                            self.layer_masks.get(&layer.id),
                            layer,
                            &self.document.canvas_transform,
                        )?;
                    }
                }
                LayerKind::Vector => {
                    if let Some(spec) = &layer.vector_spec {
                        let source = rasterize_vector_layer_cached(
                            spec,
                            self.document.width,
                            self.document.height,
                        )?;
                        blend_transformed_image(
                            &mut output,
                            &source,
                            self.layer_masks.get(&layer.id),
                            layer,
                            &self.document.canvas_transform,
                        )?;
                    }
                }
                LayerKind::Adjustment | LayerKind::Filter => {
                    let _ = apply_adjustment;
                }
            }
        }
        Ok(output)
    }

    /// Resizes the document, bilinear-resampling all pixel payloads and masks.
    pub fn resize_document(&mut self, width: u32, height: u32) -> Result<(), String> {
        if width == 0 || height == 0 {
            return Err("document dimensions must be positive".into());
        }
        // Validate pixel-count limit up front before mutating live document.
        let _ = RgbaImage::transparent(width, height)?;
        let old_w = self.document.width.max(1);
        let old_h = self.document.height.max(1);
        let sx = width as f32 / old_w as f32;
        let sy = height as f32 / old_h as f32;
        let scale_fwd = AffineTransform2D {
            a: sx,
            b: 0.0,
            c: 0.0,
            d: sy,
            tx: 0.0,
            ty: 0.0,
        };
        let scale_inv = AffineTransform2D {
            a: 1.0 / sx,
            b: 0.0,
            c: 0.0,
            d: 1.0 / sy,
            tx: 0.0,
            ty: 0.0,
        };

        let mut staged_images = Vec::new();
        let mut staged_masks = Vec::new();
        let mut staged_crops = Vec::new();
        for (idx, layer) in self.document.layers.iter().enumerate() {
            if let Some(img) = self.layer_image(&layer.id) {
                staged_images.push((layer.id.clone(), resize_bilinear(img, width, height)?));
            }
            if let Some(mask) = self.layer_mask(&layer.id) {
                staged_masks.push((
                    layer.id.clone(),
                    resample_mask(mask, old_w, old_h, width, height),
                ));
            }
            if let Some(crop) = layer.crop {
                let scaled = Rect::new(crop.x * sx, crop.y * sy, crop.width * sx, crop.height * sy);
                scaled.within(width, height)?;
                staged_crops.push((idx, scaled));
            }
        }

        self.document.width = width;
        self.document.height = height;
        if let Some(sel) = self.document.selection.as_mut() {
            sel.x = (sel.x * sx).clamp(0.0, (width - 1) as f32);
            sel.y = (sel.y * sy).clamp(0.0, (height - 1) as f32);
            sel.width = (sel.width * sx).clamp(1.0, (width as f32 - sel.x).max(1.0));
            sel.height = (sel.height * sy).clamp(1.0, (height as f32 - sel.y).max(1.0));
        }
        if let Some(crop) = self.document.crop.as_mut() {
            crop.x = (crop.x * sx).clamp(0.0, (width - 1) as f32);
            crop.y = (crop.y * sy).clamp(0.0, (height - 1) as f32);
            crop.width = (crop.width * sx).clamp(1.0, (width as f32 - crop.x).max(1.0));
            crop.height = (crop.height * sy).clamp(1.0, (height as f32 - crop.y).max(1.0));
        }
        for layer in &mut self.document.layers {
            layer.transform = scale_fwd.compose(layer.transform).compose(scale_inv);
            if let Some(spec) = layer.text_spec.as_mut() {
                spec.x *= sx;
                spec.y *= sy;
                spec.font_size *= sy;
            }
            if let Some(spec) = layer.vector_spec.as_mut() {
                spec.rect = Rect::new(
                    spec.rect.x * sx,
                    spec.rect.y * sy,
                    spec.rect.width * sx,
                    spec.rect.height * sy,
                );
            }
        }
        for (idx, crop) in staged_crops {
            self.document.layers[idx].crop = Some(crop);
        }
        for (id, img) in staged_images {
            self.set_layer_image(&id, img)?;
        }
        for (id, mask) in staged_masks {
            self.set_layer_mask(&id, mask)?;
        }
        Ok(())
    }

    /// Flattens all visible layers into a single `"layer-bg"` pixel layer.
    pub fn flatten_image(&mut self) -> Result<(), String> {
        let composited = self.composite()?;
        let bg = Layer::new_pixel("layer-bg", "Background");
        self.document.layers = vec![bg];
        self.document.active_layer_index = 0;
        self.document.canvas_transform = AffineTransform2D::identity();
        self.document.crop = None;
        self.layer_images.clear();
        self.layer_masks.clear();
        self.set_layer_image("layer-bg", composited)?;
        Ok(())
    }

    /// Merges layer at `index` down onto `index - 1`.
    pub fn merge_down(&mut self, index: usize) -> Result<bool, String> {
        if index == 0 || index >= self.document.layers.len() {
            return Ok(false);
        }
        let upper = self.document.layers[index].clone();
        let lower = self.document.layers[index - 1].clone();
        if upper.locked || lower.locked {
            return Err("cannot merge locked layer".into());
        }
        if index >= 2
            && (upper.kind == LayerKind::Adjustment
                || upper.kind == LayerKind::Filter
                || upper.blend_mode != BlendMode::Normal
                || lower.kind == LayerKind::Adjustment
                || lower.kind == LayerKind::Filter
                || lower.blend_mode != BlendMode::Normal)
        {
            return Err(
                "cannot merge backdrop-dependent layer in isolation; flatten image instead".into(),
            );
        }
        let mut temp_doc = self.document.clone();
        temp_doc.layers = vec![lower.clone(), upper.clone()];
        temp_doc.active_layer_index = 0;
        temp_doc.crop = None;
        temp_doc.canvas_transform = AffineTransform2D::identity();
        let mut temp_canvas = PhotoCanvas::new(temp_doc)?;
        for id in [&lower.id, &upper.id] {
            if let Some(img) = self.layer_image(id) {
                temp_canvas.set_layer_image(id, img.clone())?;
            }
            if let Some(mask) = self.layer_mask(id) {
                temp_canvas.set_layer_mask(id, mask.to_vec())?;
            }
        }
        let merged = temp_canvas.composite()?;
        self.remove_layer_payload(&upper.id);
        self.layer_masks.remove(&lower.id);
        self.document.layers.remove(index);
        let dst = &mut self.document.layers[index - 1];
        dst.kind = LayerKind::Pixel;
        dst.opacity = 1.0;
        dst.blend_mode = BlendMode::Normal;
        dst.transform = AffineTransform2D::identity();
        dst.crop = None;
        dst.visible = upper.visible || lower.visible;
        dst.text_spec = None;
        dst.vector_spec = None;
        dst.adjustment_type = None;
        dst.adjustment_value = 0.0;
        dst.filter_spec = None;
        self.set_layer_image(&lower.id, merged)?;
        self.document.active_layer_index = index - 1;
        Ok(true)
    }

    /// Clears pixels inside `document.selection` (or `wand_mask`) on the active unlocked pixel layer.
    pub fn delete_selection_pixels_with_mask(
        &mut self,
        wand_mask: Option<&[u8]>,
    ) -> Result<bool, String> {
        let Some(sel) = self.document.selection else {
            return Ok(false);
        };
        let Some(active) = self.document.active_layer() else {
            return Ok(false);
        };
        if active.locked {
            return Err("active layer is locked".into());
        }
        if active.kind != LayerKind::Pixel {
            return Err("select a pixel layer to clear pixels".into());
        }
        let id = active.id.clone();
        let transform = self.document.canvas_transform.compose(active.transform);
        let doc_w = self.document.width as usize;
        let doc_h = self.document.height as usize;
        let valid_wand = wand_mask.filter(|m| m.len() == doc_w * doc_h);
        let img = self
            .layer_images
            .get_mut(&id)
            .ok_or_else(|| "active pixel layer has no raster payload".to_string())?;
        for y in 0..img.height {
            for x in 0..img.width {
                let (dx, dy) = transform.transform_point(x as f32 + 0.5, y as f32 + 0.5);
                let hit = if let Some(wm) = valid_wand {
                    let ix = dx.floor() as isize;
                    let iy = dy.floor() as isize;
                    ix >= 0
                        && iy >= 0
                        && (ix as usize) < doc_w
                        && (iy as usize) < doc_h
                        && wm[iy as usize * doc_w + ix as usize] > 0
                } else {
                    sel.contains(dx, dy)
                };
                if hit {
                    img.set_pixel(x, y, [0, 0, 0, 0]);
                }
            }
        }
        Ok(true)
    }

    /// Clears pixels inside `document.selection` on the active unlocked pixel layer.
    pub fn delete_selection_pixels(&mut self) -> Result<bool, String> {
        self.delete_selection_pixels_with_mask(None)
    }
}

/// Exports the canvas as a standard OpenRaster (`.ora`) layered ZIP archive.
pub fn export_openraster(canvas: &PhotoCanvas) -> Result<Vec<u8>, String> {
    let mut archive = PackageArchive::new();
    archive
        .add("mimetype", b"image/openraster".to_vec())
        .map_err(|e| format!("ora mimetype: {e}"))?;

    let stack_xml = canvas.document.to_openraster_stack_xml();
    archive
        .add("stack.xml", stack_xml.into_bytes())
        .map_err(|e| format!("ora stack.xml: {e}"))?;

    let merged = canvas.composite()?;
    let merged_png = encode_png(&merged)?;
    archive
        .add("mergedimage.png", merged_png)
        .map_err(|e| format!("ora mergedimage.png: {e}"))?;

    for layer in &canvas.document.layers {
        if layer.kind == LayerKind::Adjustment || layer.kind == LayerKind::Filter {
            continue;
        }
        let mut single_layer = layer.clone();
        single_layer.opacity = 1.0;
        single_layer.blend_mode = BlendMode::Normal;
        single_layer.visible = true;
        let mut layer_out = RgbaImage::transparent(canvas.document.width, canvas.document.height)?;
        let mask = canvas.layer_mask(&layer.id).map(|m| m.to_vec());
        match layer.kind {
            LayerKind::Pixel => {
                if let Some(src) = canvas.layer_image(&layer.id) {
                    blend_transformed_image(
                        &mut layer_out,
                        src,
                        mask.as_ref(),
                        &single_layer,
                        &canvas.document.canvas_transform,
                    )?;
                }
            }
            LayerKind::Text => {
                if let Some(spec) = &layer.text_spec {
                    let src = rasterize_text_layer_cached(
                        spec,
                        canvas.document.width,
                        canvas.document.height,
                    )?;
                    blend_transformed_image(
                        &mut layer_out,
                        &src,
                        mask.as_ref(),
                        &single_layer,
                        &canvas.document.canvas_transform,
                    )?;
                }
            }
            LayerKind::Vector => {
                if let Some(spec) = &layer.vector_spec {
                    let src = rasterize_vector_layer_cached(
                        spec,
                        canvas.document.width,
                        canvas.document.height,
                    )?;
                    blend_transformed_image(
                        &mut layer_out,
                        &src,
                        mask.as_ref(),
                        &single_layer,
                        &canvas.document.canvas_transform,
                    )?;
                }
            }
            LayerKind::Adjustment | LayerKind::Filter => {}
        }
        let mut png_bytes = Vec::new();
        image::codecs::png::PngEncoder::new(&mut png_bytes)
            .write_image(
                &layer_out.pixels,
                layer_out.width,
                layer_out.height,
                image::ExtendedColorType::Rgba8,
            )
            .map_err(|e| format!("ora layer png: {e}"))?;
        archive
            .add(&format!("layers/{}.png", layer.id), png_bytes)
            .map_err(|e| format!("ora layer entry: {e}"))?;
    }

    archive.to_bytes().map_err(|e| format!("ora finish: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        erase_stroke, magic_wand_select, paint_mask_stroke, Layer, PhotoDocument, TextLayerSpec,
        VectorLayerSpec, VectorShapeKind,
    };

    #[test]
    fn text_and_vector_layers_rasterize_and_composite() {
        let mut doc = PhotoDocument::new("tv", "Text & Vector", 160, 120);
        doc.add_layer(Layer::new_text(
            "t1",
            "Title",
            TextLayerSpec {
                text: "Hi".into(),
                font_size: 28.0,
                color: [255, 255, 255, 255],
                bold: true,
                italic: false,
                x: 10.0,
                y: 12.0,
            },
        ));
        doc.add_layer(Layer::new_vector(
            "v1",
            "Badge",
            VectorLayerSpec {
                shape: VectorShapeKind::RoundedRect,
                rect: Rect::new(20.0, 50.0, 60.0, 40.0),
                fill: Some([220, 90, 60, 255]),
                stroke: Some([255, 255, 255, 255]),
                stroke_width: 2.0,
                corner_radius: 8.0,
            },
        ));
        let mut canvas = PhotoCanvas::new(doc).expect("canvas");
        canvas
            .set_layer_image(
                "layer-bg",
                RgbaImage::solid(160, 120, [20, 24, 30, 255]).unwrap(),
            )
            .unwrap();
        let out = canvas.composite().expect("composite");
        // Vector fill at center (50, 70)
        let px = out.pixel(50, 70).unwrap();
        assert!(px[0] > 180 && px[1] < 120);
        // Text region has bright pixels
        let mut bright = 0;
        for y in 12..48 {
            for x in 10..60 {
                if out.pixel(x, y).unwrap()[0] > 180 {
                    bright += 1;
                }
            }
        }
        assert!(bright > 10, "expected rasterized text pixels, got {bright}");
    }

    #[test]
    fn magic_wand_eraser_and_mask_paint_work() {
        let mut img = RgbaImage::solid(40, 40, [30, 40, 50, 255]).unwrap();
        for y in 10..20 {
            for x in 10..20 {
                img.set_pixel(x, y, [220, 120, 40, 255]);
            }
        }
        let (mask, bounds) = magic_wand_select(&img, 12, 12, 8);
        let bounds = bounds.expect("wand bounds");
        assert_eq!(bounds, Rect::new(10.0, 10.0, 10.0, 10.0));
        assert_eq!(mask[12 * 40 + 12], 255);
        assert_eq!(mask[0], 0);

        erase_stroke(&mut img, (15.0, 15.0), (15.0, 15.0), 1.0, 4.0, 1.0, 1.0);
        assert!(img.pixel(15, 15).unwrap()[3] < 50);

        let mut layer_mask = vec![255u8; 40 * 40];
        paint_mask_stroke(
            &mut layer_mask,
            40,
            40,
            (5.0, 5.0),
            (5.0, 5.0),
            1.0,
            3.0,
            1.0,
            1.0,
            0,
        );
        assert!(layer_mask[5 * 40 + 5] < 30);
    }

    #[test]
    fn resize_flatten_merge_delete_and_openraster_work() {
        let mut doc = PhotoDocument::new("ops", "Ops", 60, 40);
        doc.add_layer(Layer::new_pixel("layer-2", "Overlay"));
        let mut canvas = PhotoCanvas::new(doc).unwrap();
        canvas
            .set_layer_image(
                "layer-bg",
                RgbaImage::solid(60, 40, [40, 50, 60, 255]).unwrap(),
            )
            .unwrap();
        canvas
            .set_layer_image(
                "layer-2",
                RgbaImage::solid(60, 40, [200, 100, 50, 255]).unwrap(),
            )
            .unwrap();
        canvas.document.select_layer(1);
        assert!(canvas.merge_down(1).unwrap());
        assert_eq!(canvas.document.layers.len(), 1);

        canvas
            .document
            .set_selection(Some(Rect::new(0.0, 0.0, 10.0, 10.0)))
            .unwrap();
        assert!(canvas.delete_selection_pixels().unwrap());
        assert_eq!(
            canvas.layer_image("layer-bg").unwrap().pixel(5, 5).unwrap()[3],
            0
        );

        canvas.resize_document(30, 20).unwrap();
        assert_eq!(canvas.document.width, 30);
        assert_eq!(canvas.document.height, 20);

        let ora = export_openraster(&canvas).unwrap();
        assert!(ora.len() > 100);
        canvas.flatten_image().unwrap();
        assert_eq!(canvas.document.layers.len(), 1);
    }
}

/// Inspect PNG `pHYs` or JPEG JFIF APP0 resolution metadata, returning `None`
/// when absent, aspect-only, or malformed.
pub fn raster_dpi(bytes: &[u8]) -> Option<u32> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        let mut pos = 8usize;
        while pos + 12 <= bytes.len() {
            let len = u32::from_be_bytes(bytes[pos..pos + 4].try_into().ok()?) as usize;
            let chunk_type = &bytes[pos + 4..pos + 8];
            let data_start = pos + 8;
            let data_end = data_start.checked_add(len)?;
            let crc_end = data_end.checked_add(4)?;
            if crc_end > bytes.len() {
                break;
            }
            if chunk_type == b"pHYs" && len == 9 {
                let stored_crc = u32::from_be_bytes(bytes[data_end..crc_end].try_into().ok()?);
                if crc32_ieee_local(&bytes[pos + 4..data_end]) != stored_crc {
                    return None;
                }
                let ppu_x = u32::from_be_bytes(bytes[data_start..data_start + 4].try_into().ok()?);
                let unit = bytes[data_start + 8];
                if unit == 1 && ppu_x > 0 {
                    return Some(((ppu_x as f64) * 0.0254).round().clamp(1.0, 65535.0) as u32);
                }
                return None;
            }
            if chunk_type == b"IEND" {
                break;
            }
            pos = crc_end;
        }
        return None;
    }
    if bytes.starts_with(&[0xFF, 0xD8]) {
        let mut pos = 2usize;
        while pos + 4 <= bytes.len() {
            if bytes[pos] != 0xFF {
                break;
            }
            let marker = bytes[pos + 1];
            if marker == 0xD9 || marker == 0xDA {
                break;
            }
            if marker == 0x00 || (0xD0..=0xD7).contains(&marker) {
                pos += 2;
                continue;
            }
            let seg_len = u16::from_be_bytes(bytes[pos + 2..pos + 4].try_into().ok()?) as usize;
            if seg_len < 2 || pos + 2 + seg_len > bytes.len() {
                break;
            }
            if marker == 0xE0 && seg_len >= 16 && &bytes[pos + 4..pos + 9] == b"JFIF\0" {
                let units = bytes[pos + 11];
                let x_density =
                    u16::from_be_bytes(bytes[pos + 12..pos + 14].try_into().ok()?) as u32;
                if units == 1 && x_density > 0 {
                    return Some(x_density);
                }
                if units == 2 && x_density > 0 {
                    return Some(((x_density as f64) * 2.54).round().clamp(1.0, 65535.0) as u32);
                }
                return None;
            }
            pos += 2 + seg_len;
        }
    }
    None
}

/// Resolution in DPI for an imported raster image, defaulting to `72` when
/// no physical resolution metadata is present.
pub fn imported_raster_dpi(bytes: &[u8]) -> u32 {
    raster_dpi(bytes).unwrap_or(72)
}

fn crc32_ieee_local(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

#[cfg(test)]
mod raster_dpi_tests {
    use super::*;

    fn png_with_phys(phys_data: Option<[u8; 9]>, corrupt_crc: bool) -> Vec<u8> {
        let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
        if let Some(data) = phys_data {
            out.extend_from_slice(&(9u32).to_be_bytes());
            out.extend_from_slice(b"pHYs");
            out.extend_from_slice(&data);
            let mut crc_input = b"pHYs".to_vec();
            crc_input.extend_from_slice(&data);
            let mut crc = crc32_ieee_local(&crc_input);
            if corrupt_crc {
                crc ^= 1;
            }
            out.extend_from_slice(&crc.to_be_bytes());
        }
        out.extend_from_slice(&(0u32).to_be_bytes());
        out.extend_from_slice(b"IEND");
        out.extend_from_slice(&crc32_ieee_local(b"IEND").to_be_bytes());
        out
    }

    #[test]
    fn png_dpi_defaults_to_72_and_parses_phys() {
        assert_eq!(raster_dpi(&png_with_phys(None, false)), None);
        assert_eq!(imported_raster_dpi(&png_with_phys(None, false)), 72);

        let mut d300 = [0u8; 9];
        d300[0..4].copy_from_slice(&11811u32.to_be_bytes());
        d300[4..8].copy_from_slice(&11811u32.to_be_bytes());
        d300[8] = 1;
        assert_eq!(raster_dpi(&png_with_phys(Some(d300), false)), Some(300));

        let mut aspect_only = d300;
        aspect_only[8] = 0;
        assert_eq!(raster_dpi(&png_with_phys(Some(aspect_only), false)), None);
        assert_eq!(
            imported_raster_dpi(&png_with_phys(Some(aspect_only), false)),
            72
        );
        assert_eq!(raster_dpi(&png_with_phys(Some(d300), true)), None);
    }
}
