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
    let mut document = PhotoDocument::new("photo-sample", "Alpine Golden Hour", width, height);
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

/// Encodes a deterministic 960x600 "Alpine Golden Hour" landscape as a real PNG payload.
pub(crate) fn sample_raster_payload() -> Result<Vec<u8>, String> {
    let width = 960u32;
    let height = 600u32;
    let mut image = RgbaImage::solid(width, height, [18, 22, 34, 255])?;
    let horizon_y = 372.0f32;
    let sun_x = 640.0f32;
    let sun_y = 264.0f32;
    let lerp = |a: f32, b: f32, t: f32| a + (b - a) * t.clamp(0.0, 1.0);
    let lerp_rgb = |c0: [f32; 3], c1: [f32; 3], t: f32| -> [f32; 3] {
        [
            lerp(c0[0], c1[0], t),
            lerp(c0[1], c1[1], t),
            lerp(c0[2], c1[2], t),
        ]
    };

    for y in 0..height {
        let fy = y as f32;
        for x in 0..width {
            let fx = x as f32;
            let nx = fx / width as f32;
            let sky_t = (fy / horizon_y).clamp(0.0, 1.0);
            let mut rgb = if fy <= horizon_y {
                if sky_t < 0.45 {
                    lerp_rgb([22.0, 28.0, 58.0], [92.0, 56.0, 108.0], sky_t / 0.45)
                } else if sky_t < 0.8 {
                    lerp_rgb(
                        [92.0, 56.0, 108.0],
                        [214.0, 108.0, 74.0],
                        (sky_t - 0.45) / 0.35,
                    )
                } else {
                    lerp_rgb(
                        [214.0, 108.0, 74.0],
                        [248.0, 192.0, 104.0],
                        (sky_t - 0.8) / 0.2,
                    )
                }
            } else {
                let water_t = ((fy - horizon_y) / (height as f32 - horizon_y)).clamp(0.0, 1.0);
                let shimmer = ((fx * 0.045 + fy * 0.35).sin() * 0.5 + 0.5) * 14.0 * (1.0 - water_t);
                let base = lerp_rgb([168.0, 102.0, 72.0], [18.0, 26.0, 44.0], water_t.powf(0.65));
                [
                    base[0] + shimmer,
                    base[1] + shimmer * 0.7,
                    base[2] + shimmer * 0.4,
                ]
            };

            // Sun disc and warm atmospheric halo
            let ref_y = if fy <= horizon_y {
                fy
            } else {
                horizon_y - (fy - horizon_y) * 0.85
            };
            let dist = ((fx - sun_x).powi(2) + (ref_y - sun_y).powi(2)).sqrt();
            let halo = (-dist / 135.0).exp() * 0.55;
            let disc = if fy <= horizon_y && dist < 34.0 {
                ((34.0 - dist) / 8.0).clamp(0.0, 1.0)
            } else {
                0.0
            };
            rgb = lerp_rgb(rgb, [255.0, 224.0, 156.0], halo.min(0.65));
            rgb = lerp_rgb(rgb, [255.0, 246.0, 214.0], disc);

            // Three layered alpine mountain ridges above horizon
            if fy <= horizon_y {
                let r1 =
                    horizon_y - 115.0 - (nx * 7.2).sin().abs() * 58.0 - (nx * 19.0).cos() * 14.0;
                let r2 = horizon_y
                    - 68.0
                    - (nx * 5.4 + 1.1).sin().abs() * 44.0
                    - (nx * 23.0).sin() * 10.0;
                let r3 = horizon_y
                    - 26.0
                    - (nx * 9.0 + 2.3).cos().abs() * 24.0
                    - (nx * 31.0).sin() * 6.0;
                if fy >= r3 {
                    rgb = [22.0, 26.0, 38.0];
                } else if fy >= r2 {
                    rgb = lerp_rgb([46.0, 44.0, 68.0], [120.0, 78.0, 96.0], halo * 0.5);
                } else if fy >= r1 {
                    rgb = lerp_rgb([74.0, 62.0, 92.0], [176.0, 108.0, 104.0], halo * 0.65);
                }
            }

            image.set_pixel(
                x,
                y,
                [
                    rgb[0].round().clamp(0.0, 255.0) as u8,
                    rgb[1].round().clamp(0.0, 255.0) as u8,
                    rgb[2].round().clamp(0.0, 255.0) as u8,
                    255,
                ],
            );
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

/// The canvas plus anything the user has to be told about how it was imported.
pub(crate) fn load_raster_canvas(path: &Path) -> Result<(PhotoCanvas, Option<String>), String> {
    let bytes = std::fs::read(path)
        .map_err(|error| format!("failed to read image '{}': {error}", path.display()))?;
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("Imported Image");
    let extension = path.extension().and_then(|ext| ext.to_str());
    // PSD imports as a multi-layer canvas; DNG and the ordinary raster
    // formats flatten to one layer through the sniffing decoder (which
    // also rejects proprietary CR2/CR3/NEF/ARW with DNG guidance).
    let is_psd =
        bytes.starts_with(b"8BPS") || extension.is_some_and(|ext| ext.eq_ignore_ascii_case("psd"));
    if is_psd {
        let import = loom_photo_core::psd::import_psd_named(&bytes, Some(name))?;
        let notice = import
            .warnings
            .into_iter()
            .find(|w| w == loom_photo_core::psd::FLATTENED_WARNING);
        return Ok((import.canvas, notice));
    }
    let image = loom_photo_core::dng::decode_raster_any(&bytes, extension)?;
    let digest = image.pixel_digest();
    let layer_id = format!("layer-imported-{digest:016x}");
    let mut document = PhotoDocument::new("imported-photo", name, image.width, image.height);
    document.dpi = loom_photo_core::imported_raster_dpi(&bytes);
    document.layers[0] = Layer::new_pixel(layer_id.clone(), format!("Imported · {name}"));
    document.layers[0].source_digest = Some(digest);
    let mut canvas = PhotoCanvas::new(document)?;
    canvas.set_layer_image(&layer_id, image)?;
    Ok((canvas, None))
}

pub(crate) fn initial_canvas(args: &Args) -> Result<(PhotoCanvas, Option<String>), String> {
    match args.open.as_deref() {
        Some(path) => {
            let path = Path::new(path);
            if super::is_native_project(path) {
                load_project(path).map(|canvas| (canvas, None))
            } else {
                // A raster handed over at launch (file manager "Open With",
                // dock drop, `--open photo.png`) goes through the same image
                // import path as the Start Hub's Import Image action.
                load_raster_canvas(path)
            }
        }
        None => sample_canvas().map(|canvas| (canvas, None)),
    }
}
