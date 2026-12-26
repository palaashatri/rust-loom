//! Collision-proof layer management, masks, and layer thumbnail rendering.

use loom_photo_core::{
    generate_radial_gradient, rasterize_text_layer, rasterize_vector_layer, BlendMode, FilterKind,
    FilterSpec, Layer, LayerKind, PhotoDocument, PhotoSession, Rect, RgbaImage, TextLayerSpec,
    VectorLayerSpec, VectorShapeKind,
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

/// Creates a non-destructive filter stack entry, mirroring
/// `add_typed_adjustment`. The entry is inserted directly above the active
/// layer — above any filter entries already stacked on it, so successive
/// applies evaluate in application order — and the active layer stays
/// selected, where the destructive effects used to bake into it. One
/// checkpoint, so creation is a single undo step.
pub(crate) fn add_typed_filter(
    session: &mut PhotoSession,
    spec: FilterSpec,
    display_name: &str,
) -> String {
    let id = next_unique_layer_id(&session.canvas.document, "filter");
    let count = session
        .canvas
        .document
        .layers
        .iter()
        .filter(|l| l.kind == LayerKind::Filter)
        .count()
        + 1;
    let len = session.canvas.document.layers.len();
    let active_idx = session
        .canvas
        .document
        .active_layer_index
        .min(len.saturating_sub(1));
    let mut insert_idx = (active_idx + 1).min(len);
    while insert_idx < len && session.canvas.document.layers[insert_idx].kind == LayerKind::Filter {
        insert_idx += 1;
    }
    session.checkpoint();
    session.canvas.document.layers.insert(
        insert_idx,
        Layer::new_filter(id.clone(), format!("{display_name} {count}"), spec),
    );
    session.canvas.document.select_layer(active_idx);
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
    let mask: Vec<u8> = grad
        .pixels
        .as_chunks::<4>()
        .0
        .iter()
        .map(|px| px[0])
        .collect();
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

pub(crate) struct TextLayerParams<'a> {
    pub text: &'a str,
    pub font_size: f32,
    pub bold: bool,
    pub italic: bool,
    pub color: [u8; 4],
    pub x: f32,
    pub y: f32,
}

pub(crate) fn add_text_layer(session: &mut PhotoSession, params: TextLayerParams<'_>) -> String {
    let id = next_unique_layer_id(&session.canvas.document, "text");
    let trimmed_first = params.text.lines().next().unwrap_or("").trim();
    let label: String = if trimmed_first.is_empty() {
        "Text Layer".to_string()
    } else {
        trimmed_first.chars().take(18).collect()
    };
    let spec = TextLayerSpec {
        text: if params.text.trim().is_empty() {
            "Loom Photo".into()
        } else {
            params.text.into()
        },
        font_size: params.font_size.clamp(8.0, 256.0),
        color: params.color,
        bold: params.bold,
        italic: params.italic,
        x: params.x,
        y: params.y,
    };
    session.checkpoint();
    session
        .canvas
        .document
        .add_layer(Layer::new_text(id.clone(), label, spec));
    let idx = session.canvas.document.layers.len().saturating_sub(1);
    session.canvas.document.select_layer(idx);
    id
}

pub(crate) fn add_vector_layer(
    session: &mut PhotoSession,
    shape_idx: i32,
    rect: Rect,
    fill: [u8; 4],
    stroke: [u8; 4],
    stroke_width: f32,
) -> String {
    let shape = match shape_idx {
        0 => VectorShapeKind::Rectangle,
        2 => VectorShapeKind::Ellipse,
        3 => VectorShapeKind::Line,
        _ => VectorShapeKind::RoundedRect,
    };
    let id = next_unique_layer_id(&session.canvas.document, "shape");
    let spec = VectorLayerSpec {
        shape,
        rect,
        fill: Some(fill),
        stroke: if stroke_width > 0.0 {
            Some(stroke)
        } else {
            None
        },
        stroke_width,
        corner_radius: 12.0,
    };
    session.checkpoint();
    session
        .canvas
        .document
        .add_layer(Layer::new_vector(id.clone(), format!("{shape:?}"), spec));
    let idx = session.canvas.document.layers.len().saturating_sub(1);
    session.canvas.document.select_layer(idx);
    id
}

pub(crate) fn toggle_active_layer_lock(session: &mut PhotoSession) -> Result<bool, String> {
    if session.canvas.document.active_layer().is_none() {
        return Err("no active layer".into());
    }
    session.checkpoint();
    let layer = session
        .canvas
        .document
        .active_layer_mut()
        .ok_or_else(|| "no active layer".to_string())?;
    layer.locked = !layer.locked;
    Ok(layer.locked)
}

pub(crate) fn rename_active_layer(session: &mut PhotoSession, name: &str) -> Result<(), String> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err("layer name cannot be empty".into());
    }
    session.checkpoint();
    let layer = session
        .canvas
        .document
        .active_layer_mut()
        .ok_or_else(|| "no active layer".to_string())?;
    layer.name = trimmed.to_string();
    Ok(())
}

pub(crate) fn merge_down_active(session: &mut PhotoSession) -> Result<(), String> {
    let idx = session.canvas.document.active_layer_index;
    if idx == 0 {
        return Err("no layer below to merge into".into());
    }
    let upper = &session.canvas.document.layers[idx];
    let lower = &session.canvas.document.layers[idx - 1];
    if upper.locked || lower.locked {
        return Err("cannot merge locked layer".into());
    }
    if upper.kind != LayerKind::Pixel || lower.kind != LayerKind::Pixel {
        return Err("merge down requires two pixel layers".into());
    }
    // Mirror the compositor's backdrop-dependent rejection here, before
    // checkpointing, so a failed merge never pushes a phantom undo entry.
    if idx >= 2 && (upper.blend_mode != BlendMode::Normal || lower.blend_mode != BlendMode::Normal)
    {
        return Err(
            "cannot merge backdrop-dependent layer in isolation; flatten image instead".into(),
        );
    }
    session.checkpoint();
    session.canvas.merge_down(idx).map(|_| ())
}

pub(crate) fn flatten_all_layers(session: &mut PhotoSession) -> Result<(), String> {
    session.checkpoint();
    session.canvas.flatten_image()
}

pub(crate) fn mask_from_selection(
    session: &mut PhotoSession,
    wand_mask: Option<&(Rect, Vec<u8>)>,
) -> Result<(), String> {
    let active = session
        .canvas
        .document
        .active_layer()
        .ok_or_else(|| "no active layer".to_string())?;
    let id = active.id.clone();
    let w = session.canvas.document.width;
    let h = session.canvas.document.height;
    let mask = if let Some((wand_rect, wm)) = wand_mask.filter(|(wr, m)| {
        session.canvas.document.selection == Some(*wr) && m.len() == w as usize * h as usize
    }) {
        let _ = wand_rect;
        wm.clone()
    } else if let Some(sel) = session.canvas.document.selection {
        let mut m = vec![0u8; w as usize * h as usize];
        for y in 0..h {
            for x in 0..w {
                if sel.contains(x as f32 + 0.5, y as f32 + 0.5) {
                    m[y as usize * w as usize + x as usize] = 255;
                }
            }
        }
        m
    } else {
        return Err("create a selection first".into());
    };
    session.checkpoint();
    session.canvas.set_layer_mask(&id, mask)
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
pub(crate) fn render_layer_thumbnail(
    layer: &Layer,
    image: Option<&RgbaImage>,
    doc_w: u32,
    doc_h: u32,
    dark_theme: bool,
) -> Image {
    const TW: u32 = 36;
    const TH: u32 = 28;
    let mut buf = SharedPixelBuffer::<Rgba8Pixel>::new(TW, TH);
    let dst = buf.make_mut_slice();
    let sx = 120.0 / doc_w.max(1) as f32;
    let sy = 90.0 / doc_h.max(1) as f32;

    let raster_fallback = if image.is_none() {
        match layer.kind {
            LayerKind::Text => layer.text_spec.as_ref().and_then(|s| {
                let mut scaled = s.clone();
                scaled.x *= sx;
                scaled.y *= sy;
                scaled.font_size = (s.font_size * sy).max(8.0);
                rasterize_text_layer(&scaled, 120, 90).ok()
            }),
            LayerKind::Vector => layer.vector_spec.as_ref().and_then(|s| {
                let mut scaled = s.clone();
                scaled.rect = Rect::new(
                    s.rect.x * sx,
                    s.rect.y * sy,
                    (s.rect.width * sx).max(2.0),
                    (s.rect.height * sy).max(2.0),
                );
                scaled.stroke_width = (s.stroke_width * sy).max(1.0);
                rasterize_vector_layer(&scaled, 120, 90).ok()
            }),
            _ => None,
        }
    } else {
        None
    };
    let effective_image = image.or(raster_fallback.as_ref());

    if let Some(img) = effective_image {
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
        let accent = match layer.filter_spec.map(|spec| spec.kind) {
            Some(FilterKind::GaussianBlur) => [120, 190, 240, 255],
            Some(FilterKind::Sharpen) => [240, 160, 90, 255],
            Some(FilterKind::Vignette) => [105, 105, 125, 255],
            Some(FilterKind::Noise) => [205, 205, 205, 255],
            None => match layer.adjustment_type.as_deref() {
                Some("brightness") => [235, 175, 65, 255],
                Some("contrast") => [120, 175, 240, 255],
                Some("saturation") => [225, 105, 145, 255],
                Some("exposure") => [245, 200, 95, 255],
                Some("temperature") => [230, 130, 75, 255],
                _ => [145, 130, 220, 255],
            },
        };
        for ty in 0..TH {
            for tx in 0..TW {
                let (bg, edge) = if dark_theme {
                    ([42, 46, 54, 255], [70, 76, 88, 255])
                } else {
                    ([233, 233, 238, 255], [208, 208, 216, 255])
                };
                let border = tx == 0 || ty == 0 || tx == TW - 1 || ty == TH - 1;
                let center_dot = (tx as i32 - 18).abs() <= 5 && (ty as i32 - 14).abs() <= 5;
                let c = if border {
                    edge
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
