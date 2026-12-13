//! Command line interface for Loom Photo.

use loom_photo_core::{
    load_photo, load_photo_canvas, save_photo, save_photo_canvas, BlendMode, Layer, PhotoCanvas,
    PhotoDocument, RgbaImage,
};
use std::env;

fn parse_dimension(value: &str, flag: &str) -> Result<u32, String> {
    let parsed: i64 = value
        .parse()
        .map_err(|_| format!("invalid {flag} '{value}': expected a positive integer"))?;
    u32::try_from(parsed)
        .ok()
        .filter(|dimension| *dimension > 0)
        .ok_or_else(|| format!("invalid {flag} '{value}': expected a positive integer"))
}

fn main() -> Result<(), String> {
    let args: Vec<String> = env::args().collect();
    if args.len() < 2 {
        println!("Loom Photo CLI");
        println!("Usage:");
        println!("  loom-photo-cli create <output.loomphoto> <name> [width] [height]");
        println!("  loom-photo-cli inspect <input.loomphoto>");
        println!("  loom-photo-cli render-demo <output.ppm> [width] [height]");
        println!("  loom-photo-cli import-image <input.psd|dng|png|...> <output.loomphoto>");
        println!("  loom-photo-cli export-psd <input.loomphoto> <output.psd>");
        return Ok(());
    }

    match args[1].as_str() {
        "create" => {
            let out_path = args.get(2).ok_or("missing output path")?;
            let name = args.get(3).map(|s| s.as_str()).unwrap_or("Untitled Image");
            let width: u32 = match args.get(4) {
                Some(value) => parse_dimension(value, "width")?,
                None => 1920,
            };
            let height: u32 = match args.get(5) {
                Some(value) => parse_dimension(value, "height")?,
                None => 1080,
            };
            let mut doc = PhotoDocument::new("cli-photo", name, width, height);
            doc.add_layer(Layer::new_adjustment("adj-1", "Curves", "Curves", 1.0));
            let bytes = save_photo(&doc)?;
            std::fs::write(out_path, bytes).map_err(|e| format!("write error: {e}"))?;
            println!("Created photo project: {out_path} ({width}x{height}, 2 layers)");
        }
        "render-demo" => {
            let out_path = args.get(2).ok_or("missing output path")?;
            let width: u32 = match args.get(3) {
                Some(value) => parse_dimension(value, "width")?,
                None => 640,
            };
            let height: u32 = match args.get(4) {
                Some(value) => parse_dimension(value, "height")?,
                None => 360,
            };
            let mut document =
                PhotoDocument::new("render-demo", "Reference Composite", width, height);
            document.layers[0].blend_mode = BlendMode::Normal;
            document.add_layer(Layer::new_pixel("overlay", "Copper Overlay"));
            document.layers[1].opacity = 0.55;
            document.layers[1].blend_mode = BlendMode::Screen;
            document.add_layer(Layer::new_adjustment(
                "contrast", "Contrast", "contrast", 0.35,
            ));
            let mut canvas = PhotoCanvas::new(document)?;
            canvas.set_layer_image(
                "layer-bg",
                RgbaImage::solid(width, height, [24, 28, 36, 255])?,
            )?;
            let mut overlay = RgbaImage::transparent(width, height)?;
            for y in 0..height {
                for x in 0..width {
                    let alpha = (((x as f32 / width.max(1) as f32) * 220.0) + 20.0) as u8;
                    overlay.set_pixel(x, y, [201, 131, 75, alpha]);
                }
            }
            canvas.set_layer_image("overlay", overlay)?;
            let image = canvas.composite()?;
            std::fs::write(out_path, image.to_ppm([255, 255, 255]))
                .map_err(|e| format!("write error: {e}"))?;
            println!("Rendered reference composite: {out_path} ({width}x{height})");
        }
        "inspect" => {
            let in_path = args.get(2).ok_or("missing input path")?;
            let bytes = std::fs::read(in_path).map_err(|e| format!("read error: {e}"))?;
            let doc = load_photo(&bytes)?;
            println!("Photo Project: {}", doc.name);
            println!("Canvas Dimensions: {}x{}", doc.width, doc.height);
            println!("Color Space: {}", doc.color_space);
            println!("Layers ({} total):", doc.len());
            for (idx, layer) in doc.layers.iter().enumerate() {
                println!(
                    "  Layer {}: {} [{:?}] (opacity: {:.0}%)",
                    idx + 1,
                    layer.name,
                    layer.kind,
                    layer.opacity * 100.0
                );
            }
        }
        "import-image" => {
            let in_path = args.get(2).ok_or("missing input path")?;
            let out_path = args.get(3).ok_or("missing output path")?;
            let bytes = std::fs::read(in_path).map_err(|e| format!("read error: {e}"))?;
            let path = std::path::Path::new(in_path);
            let name = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("Imported Image");
            let extension = path.extension().and_then(|ext| ext.to_str());
            let is_psd = bytes.starts_with(b"8BPS")
                || extension.is_some_and(|ext| ext.eq_ignore_ascii_case("psd"));
            let canvas = if is_psd {
                let import = loom_photo_core::psd::import_psd_named(&bytes, Some(name))?;
                for warning in &import.warnings {
                    println!("warning: {warning}");
                }
                import.canvas
            } else {
                let image = loom_photo_core::dng::decode_raster_any(&bytes, extension)?;
                let digest = image.pixel_digest();
                let layer_id = format!("layer-imported-{digest:016x}");
                let mut document =
                    PhotoDocument::new("imported-photo", name, image.width, image.height);
                document.dpi = loom_photo_core::imported_raster_dpi(&bytes);
                document.layers[0] =
                    Layer::new_pixel(layer_id.clone(), format!("Imported · {name}"));
                document.layers[0].source_digest = Some(digest);
                let mut canvas = PhotoCanvas::new(document)?;
                canvas.set_layer_image(&layer_id, image)?;
                canvas
            };
            let layers = canvas.document.layers.len();
            let saved = save_photo_canvas(&canvas)?;
            std::fs::write(out_path, saved).map_err(|e| format!("write error: {e}"))?;
            println!(
                "Imported {in_path} -> {out_path} ({layers} layers, {}x{})",
                canvas.document.width, canvas.document.height
            );
        }
        "export-psd" => {
            let in_path = args.get(2).ok_or("missing input path")?;
            let out_path = args.get(3).ok_or("missing output path")?;
            let bytes = std::fs::read(in_path).map_err(|e| format!("read error: {e}"))?;
            let canvas = load_photo_canvas(&bytes).or_else(|_| {
                let document = load_photo(&bytes)?;
                PhotoCanvas::new(document)
            })?;
            let exported = loom_photo_core::psd::export_psd_reported(&canvas)?;
            for warning in &exported.warnings {
                println!("warning: {warning}");
            }
            std::fs::write(out_path, &exported.bytes).map_err(|e| format!("write error: {e}"))?;
            println!(
                "Exported PSD: {out_path} ({} layers, {}x{}, {} bytes)",
                canvas.document.layers.len(),
                canvas.document.width,
                canvas.document.height,
                exported.bytes.len()
            );
        }
        cmd => return Err(format!("unknown command: {cmd}")),
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::parse_dimension;

    #[test]
    fn dimensions_reject_non_positive_and_non_numeric_values() {
        assert_eq!(parse_dimension("10", "width"), Ok(10));
        for value in ["-5", "0", "abc", "1.5"] {
            assert!(
                parse_dimension(value, "width").is_err(),
                "{value} must be rejected instead of falling back to a default"
            );
        }
    }
}
