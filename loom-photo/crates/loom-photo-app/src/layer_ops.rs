//! Collision-proof layer management, masks, and layer thumbnail rendering.

use loom_photo_core::{
    generate_radial_gradient, Layer, LayerKind, PhotoDocument, PhotoSession, RgbaImage,
};
use slint::{Image, Rgba8Pixel, SharedPixelBuffer};

/// Generates a unique layer ID that never collides even after deleting and re-adding layers.
pub(crate) fn next_unique_layer_id(doc: &PhotoDocument, prefix: &str) -> String {
    let mut seq = doc.layers.len() + 1;
    loop {
        let candidate = format!("{prefix}-{seq}");
        if !doc.layers.iter().any(|l| l.id == candidate) {
            return candidate;
        }
        seq += 1;
    }
}

pub(crate) fn add_pixel_layer(session: &mut PhotoSession) -> String {
    let id = next_unique_layer_id(&session.canvas.document, "layer");
    let count = session.canvas.document.layers.len() + 1;
    session.add_pixel_layer(id.clone(), format!("Pixel Layer {count}"));
    let idx = session.canvas.document.layers.len().saturating_sub(1);
    session.canvas.document.select_layer(idx);
    if let Ok(image) = RgbaImage::transparent(
        session.canvas.document.width,
        session.canvas.document.height,
    ) {
        let _ = session.canvas.set_layer_image(&id, image);
    }
    id
}

pub(crate) fn add_typed_adjustment(
    session: &mut PhotoSession,
    kind: &str,
    display_name: &str,
    default_value: f32,
) -> String {
    let id = next_unique_layer_id(&session.canvas.document, &format!("adjust-{kind}"));
    let count = session
        .canvas
        .document
        .layers
        .iter()
        .filter(|l| l.kind == LayerKind::Adjustment)
        .count()
        + 1;
    session.add_adjustment(
        id.clone(),
        format!("{display_name} {count}"),
        kind,
        default_value,
    );
    let idx = session.canvas.document.layers.len().saturating_sub(1);
    session.canvas.document.select_layer(idx);
    id
}

pub(crate) fn duplicate_active_layer(session: &mut PhotoSession) -> Result<String, String> {
    let active = session
        .canvas
        .document
        .active_layer()
        .cloned()
        .ok_or_else(|| "no active layer to duplicate".to_string())?;
    let new_id = next_unique_layer_id(&session.canvas.document, "layer-copy");
    let mut copy = active.clone();
    copy.id = new_id.clone();
    copy.name = format!("{} Copy", active.name);

    let pixel_payload = session.canvas.layer_image(&active.id).cloned();
    let mask_payload = session.canvas.layer_mask(&active.id).map(|m| m.to_vec());

    session.checkpoint();
    let insert_idx =
        (session.canvas.document.active_layer_index + 1).min(session.canvas.document.layers.len());
    session.canvas.document.layers.insert(insert_idx, copy);
    session.canvas.document.select_layer(insert_idx);
    if let Some(img) = pixel_payload {
        session.canvas.set_layer_image(&new_id, img)?;
    }
    if let Some(mask) = mask_payload {
        session.canvas.set_layer_mask(&new_id, mask)?;
    }
    Ok(new_id)
}

pub(crate) fn add_full_mask(session: &mut PhotoSession) -> Result<(), String> {
    let active = session
        .canvas
        .document
        .active_layer()
        .ok_or_else(|| "no active layer".to_string())?;
    let id = active.id.clone();
    let len = session.canvas.document.width as usize * session.canvas.document.height as usize;
    session.checkpoint();
    session.canvas.set_layer_mask(&id, vec![255u8; len])
}

pub(crate) fn add_radial_vignette_mask(session: &mut PhotoSession) -> Result<(), String> {
    let active = session
        .canvas
        .document
        .active_layer()
        .ok_or_else(|| "no active layer".to_string())?;
    let id = active.id.clone();
    let w = session.canvas.document.width;
    let h = session.canvas.document.height;
    let grad = generate_radial_gradient(
        w,
        h,
        w as f32 * 0.5,
        h as f32 * 0.5,
        (w.min(h) as f32 * 0.48).max(1.0),
        [255, 255, 255, 255],
        [0, 0, 0, 255],
    )?;
    let mask: Vec<u8> = grad.pixels.chunks_exact(4).map(|px| px[0]).collect();
    session.checkpoint();
    session.canvas.set_layer_mask(&id, mask)
}

pub(crate) fn invert_active_mask(session: &mut PhotoSession) -> Result<(), String> {
    let active = session
        .canvas
        .document
        .active_layer()
        .ok_or_else(|| "no active layer".to_string())?;
    let id = active.id.clone();
    if session.canvas.layer_mask(&id).is_none() {
        return Err("active layer has no mask to invert".into());
    }
    session.checkpoint();
    session.canvas.invert_layer_mask(&id)
}

pub(crate) fn remove_active_mask(session: &mut PhotoSession) -> Result<(), String> {
    let active = session
        .canvas
        .document
        .active_layer()
        .ok_or_else(|| "no active layer".to_string())?;
    let id = active.id.clone();
    if session.canvas.layer_mask(&id).is_none() {
        return Err("active layer has no mask to remove".into());
    }
    session.checkpoint();
    session.canvas.remove_layer_mask(&id);
    Ok(())
}

/// Renders a crisp 36x28 thumbnail for a layer row.
pub(crate) fn render_layer_thumbnail(layer: &Layer, image: Option<&RgbaImage>) -> Image {
    const TW: u32 = 36;
    const TH: u32 = 28;
    let mut buf = SharedPixelBuffer::<Rgba8Pixel>::new(TW, TH);
    let dst = buf.make_mut_slice();

    if let Some(img) = image {
        for ty in 0..TH {
            let sy = ((ty as f32 + 0.5) / TH as f32 * img.height as f32) as u32;
            let sy = sy.min(img.height.saturating_sub(1));
            for tx in 0..TW {
                let sx = ((tx as f32 + 0.5) / TW as f32 * img.width as f32) as u32;
                let sx = sx.min(img.width.saturating_sub(1));
                let px = img.pixel(sx, sy).unwrap_or([0, 0, 0, 0]);
                let checker = if ((tx / 4) + (ty / 4)) % 2 == 0 {
                    210u8
                } else {
                    175u8
                };
                let a = px[3] as f32 / 255.0;
                let r = (px[0] as f32 * a + checker as f32 * (1.0 - a)).round() as u8;
                let g = (px[1] as f32 * a + checker as f32 * (1.0 - a)).round() as u8;
                let b = (px[2] as f32 * a + checker as f32 * (1.0 - a)).round() as u8;
                dst[(ty * TW + tx) as usize] = Rgba8Pixel::new(r, g, b, 255);
            }
        }
    } else {
        let accent = match layer.adjustment_type.as_deref() {
            Some("brightness") => [235, 175, 65, 255],
            Some("contrast") => [120, 175, 240, 255],
            Some("saturation") => [225, 105, 145, 255],
            Some("exposure") => [245, 200, 95, 255],
            Some("temperature") => [230, 130, 75, 255],
            _ => [145, 130, 220, 255],
        };
        for ty in 0..TH {
            for tx in 0..TW {
                let bg = [42, 46, 54, 255];
                let border = tx == 0 || ty == 0 || tx == TW - 1 || ty == TH - 1;
                let center_dot = (tx as i32 - 18).abs() <= 5 && (ty as i32 - 14).abs() <= 5;
                let c = if border {
                    [70, 76, 88, 255]
                } else if center_dot {
                    accent
                } else {
                    bg
                };
                dst[(ty * TW + tx) as usize] = Rgba8Pixel::new(c[0], c[1], c[2], c[3]);
            }
        }
    }
    Image::from_rgba8(buf)
}
