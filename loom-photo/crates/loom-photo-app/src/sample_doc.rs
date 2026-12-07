//! Document creation, sample raster generation, and project/image loading for Loom Photo.

use std::path::Path;

use loom_photo_core::{
    decode_raster, encode_png, load_photo, load_photo_canvas, Layer, PhotoCanvas, PhotoDocument,
    RgbaImage,
};

use super::Args;

pub(crate) fn blank_canvas() -> Result<PhotoCanvas, String> {
    let width = 1920;
    let height = 1080;
    let mut document = PhotoDocument::new("untitled-photo", "Untitled Photo", width, height);
    document.dpi = 144;
    let mut canvas = PhotoCanvas::new(document)?;
    canvas.set_layer_image("layer-bg", RgbaImage::transparent(width, height)?)?;
    Ok(canvas)
}

pub(crate) fn sample_canvas() -> Result<PhotoCanvas, String> {
    let source = sample_raster_payload()?;
    let image = decode_raster(&source)?;
    let width = image.width;
    let height = image.height;
    let mut document = PhotoDocument::new("photo-sample", "Copper Light Study", width, height);
    document.dpi = 144;
    document.add_layer(Layer::new_adjustment(
        "adjust-brightness",
        "Brightness",
        "brightness",
        0.0,
    ));
    document.add_layer(Layer::new_adjustment(
        "adjust-contrast",
        "Contrast",
        "contrast",
        0.0,
    ));
    document.add_layer(Layer::new_adjustment(
        "adjust-saturation",
        "Saturation",
        "saturation",
        0.0,
    ));
    document.active_layer_index = 0;
    let mut canvas = PhotoCanvas::new(document)?;
    canvas.set_layer_image("layer-bg", image)?;
    Ok(canvas)
}

/// Encodes the deterministic sample as an actual PNG payload, then exercises the same decode
/// path as an imported file.
pub(crate) fn sample_raster_payload() -> Result<Vec<u8>, String> {
    let width = 480;
    let height = 300;
    let mut image = RgbaImage::solid(width, height, [24, 29, 39, 255])?;
    for y in 34..266 {
        for x in 28..452 {
            let edge = !(40..440).contains(&x) || !(46..254).contains(&y);
            let band = ((x / 28 + y / 24) % 2) == 0;
            let color = if edge {
                [194, 113, 66, 255]
            } else if band {
                [53, 67, 79, 255]
            } else {
                [39, 49, 61, 255]
            };
            image.set_pixel(x, y, color);
        }
    }
    for y in 84..216 {
        for x in 148..332 {
            let dx = x as i32 - 240;
            let dy = y as i32 - 150;
            if dx * dx + dy * dy <= 66 * 66 {
                image.set_pixel(x, y, [224, 150, 72, 255]);
            }
        }
    }
    encode_png(&image)
}

pub(crate) fn load_project(path: &Path) -> Result<PhotoCanvas, String> {
    let bytes = std::fs::read(path)
        .map_err(|error| format!("failed to read photo project '{}': {error}", path.display()))?;
    load_photo_canvas(&bytes).or_else(|_| {
        let document = load_photo(&bytes).map_err(|error| {
            format!("failed to load photo project '{}': {error}", path.display())
        })?;
        PhotoCanvas::new(document)
    })
}

pub(crate) fn load_raster_canvas(path: &Path) -> Result<PhotoCanvas, String> {
    let bytes = std::fs::read(path)
        .map_err(|error| format!("failed to read image '{}': {error}", path.display()))?;
    let image = decode_raster(&bytes)?;
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("Imported Image");
    let digest = image.pixel_digest();
    let layer_id = format!("layer-imported-{digest:016x}");
    let mut document = PhotoDocument::new("imported-photo", name, image.width, image.height);
    document.dpi = 144;
    document.layers[0] = Layer::new_pixel(layer_id.clone(), format!("Imported · {name}"));
    document.layers[0].source_digest = Some(digest);
    let mut canvas = PhotoCanvas::new(document)?;
    canvas.set_layer_image(&layer_id, image)?;
    Ok(canvas)
}

pub(crate) fn initial_canvas(args: &Args) -> Result<PhotoCanvas, String> {
    match args.open.as_deref() {
        Some(path) => load_project(Path::new(path)),
        None => sample_canvas(),
    }
}
