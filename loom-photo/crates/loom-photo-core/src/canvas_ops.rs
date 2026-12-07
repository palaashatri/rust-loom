//! Document resize, bilinear resampling, flatten, merge down, delete selection, and OpenRaster export.

use image::ImageEncoder;
use loom_package::zip::PackageArchive;

use crate::compositing::bilinear_sample;
use crate::{
    encode_png, rasterize_text_layer, rasterize_vector_layer, Layer, LayerKind, PhotoCanvas, Rect,
    RgbaImage,
};

/// Smoothly resamples `image` to `width x height` using bilinear interpolation.
pub fn resize_bilinear(image: &RgbaImage, width: u32, height: u32) -> Result<RgbaImage, String> {
    image.validate()?;
    if width == 0 || height == 0 {
        return Err("target dimensions must be positive".into());
    }
    let mut out = RgbaImage::transparent(width, height)?;
    let sx_scale = image.width as f64 / width as f64;
    let sy_scale = image.height as f64 / height as f64;
    for y in 0..height {
        let sy = (y as f64 + 0.5) * sy_scale;
        for x in 0..width {
            let sx = (x as f64 + 0.5) * sx_scale;
            out.set_pixel(x, y, bilinear_sample(image, sx, sy));
        }
    }
    Ok(out)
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
    /// Resizes the document, bilinear-resampling all pixel payloads and masks.
    pub fn resize_document(&mut self, width: u32, height: u32) -> Result<(), String> {
        if width == 0 || height == 0 {
            return Err("document dimensions must be positive".into());
        }
        let old_w = self.document.width.max(1);
        let old_h = self.document.height.max(1);
        let sx = width as f32 / old_w as f32;
        let sy = height as f32 / old_h as f32;

        self.document.width = width;
        self.document.height = height;
        if let Some(sel) = self.document.selection.as_mut() {
            sel.x *= sx;
            sel.y *= sy;
            sel.width *= sx;
            sel.height *= sy;
        }
        if let Some(crop) = self.document.crop.as_mut() {
            crop.x *= sx;
            crop.y *= sy;
            crop.width *= sx;
            crop.height *= sy;
        }
        for layer in &mut self.document.layers {
            layer.transform.tx *= sx;
            layer.transform.ty *= sy;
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
        let ids: Vec<String> = self.document.layers.iter().map(|l| l.id.clone()).collect();
        for id in ids {
            if let Some(img) = self.layer_image(&id).cloned() {
                let resized = resize_bilinear(&img, width, height)?;
                self.set_layer_image(&id, resized)?;
            }
            if let Some(mask) = self.layer_mask(&id).map(|m| m.to_vec()) {
                let resized_mask = resample_mask(&mask, old_w, old_h, width, height);
                self.set_layer_mask(&id, resized_mask)?;
            }
        }
        Ok(())
    }

    /// Flattens all visible layers into a single `"layer-bg"` pixel layer.
    pub fn flatten_image(&mut self) -> Result<(), String> {
        let composited = self.composite()?;
        let bg = Layer::new_pixel("layer-bg", "Background");
        self.document.layers = vec![bg];
        self.document.active_layer_index = 0;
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
        let mut temp_doc = self.document.clone();
        temp_doc.layers = vec![lower.clone(), upper.clone()];
        temp_doc.active_layer_index = 0;
        temp_doc.crop = None;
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
        self.document.layers.remove(index);
        self.document.layers[index - 1].kind = LayerKind::Pixel;
        self.document.layers[index - 1].opacity = 1.0;
        self.document.layers[index - 1].text_spec = None;
        self.document.layers[index - 1].vector_spec = None;
        self.set_layer_image(&lower.id, merged)?;
        self.document.active_layer_index = index - 1;
        Ok(true)
    }

    /// Clears pixels inside `document.selection` on the active unlocked pixel layer.
    pub fn delete_selection_pixels(&mut self) -> Result<bool, String> {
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
        let mut img = self
            .layer_image(&id)
            .ok_or_else(|| "active pixel layer has no raster payload".to_string())?
            .clone();
        let min_x = (sel.x.floor() as i32).max(0) as u32;
        let min_y = (sel.y.floor() as i32).max(0) as u32;
        let max_x = (sel.right().ceil() as u32).min(img.width);
        let max_y = (sel.bottom().ceil() as u32).min(img.height);
        for y in min_y..max_y {
            for x in min_x..max_x {
                img.set_pixel(x, y, [0, 0, 0, 0]);
            }
        }
        self.set_layer_image(&id, img)?;
        Ok(true)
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
        let img_opt = match layer.kind {
            LayerKind::Pixel => canvas.layer_image(&layer.id).cloned(),
            LayerKind::Text => layer.text_spec.as_ref().and_then(|s| {
                rasterize_text_layer(s, canvas.document.width, canvas.document.height).ok()
            }),
            LayerKind::Vector => layer.vector_spec.as_ref().and_then(|s| {
                rasterize_vector_layer(s, canvas.document.width, canvas.document.height).ok()
            }),
            LayerKind::Adjustment => None,
        };
        if let Some(img) = img_opt {
            let mut png_bytes = Vec::new();
            image::codecs::png::PngEncoder::new(&mut png_bytes)
                .write_image(
                    &img.pixels,
                    img.width,
                    img.height,
                    image::ExtendedColorType::Rgba8,
                )
                .map_err(|e| format!("ora layer png: {e}"))?;
            archive
                .add(&format!("data/{}.png", layer.id), png_bytes)
                .map_err(|e| format!("ora layer entry: {e}"))?;
        }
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
