//! Direct-manipulation canvas tools: Brush, Eraser, Clone Stamp, Magic Wand,
//! Marquee Select, Move, Corner Scale, Eyedropper, Mask Paint, and cursor readout.

use loom_photo_core::{
    magic_wand_select, paint_mask_stroke, BrushConfig, LayerKind, PhotoSession, Rect,
};

#[derive(Debug, Clone, Copy)]
pub(crate) struct StrokeToolSettings {
    pub brush_radius: f32,
    pub brush_hardness: f32,
    pub brush_opacity: f32,
    pub brush_color: [u8; 4],
    pub edit_mask: bool,
}

#[derive(Debug, Clone)]
pub(crate) struct CanvasInteractionState {
    pub active_gesture: Option<ActiveGesture>,
    pub brush_radius: f32,
    pub brush_hardness: f32,
    pub brush_opacity: f32,
    pub brush_color: [u8; 4],
    pub bg_color: [u8; 4],
    pub wand_tolerance: u8,
    pub edit_mask: bool,
    pub clone_source: Option<(f32, f32)>,
    pub wand_mask: Option<(Rect, Vec<u8>)>,
}

impl CanvasInteractionState {
    pub fn stroke_settings(&self) -> StrokeToolSettings {
        StrokeToolSettings {
            brush_radius: self.brush_radius,
            brush_hardness: self.brush_hardness,
            brush_opacity: self.brush_opacity,
            brush_color: self.brush_color,
            edit_mask: self.edit_mask,
        }
    }
}

impl Default for CanvasInteractionState {
    fn default() -> Self {
        Self {
            active_gesture: None,
            brush_radius: 10.0,
            brush_hardness: 0.75,
            brush_opacity: 0.9,
            brush_color: [248, 247, 244, 255],
            bg_color: [24, 24, 27, 255],
            wand_tolerance: 24,
            edit_mask: false,
            clone_source: None,
            wand_mask: None,
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) enum ActiveGesture {
    Brush {
        last_x: f32,
        last_y: f32,
    },
    Repair {
        last_x: f32,
        last_y: f32,
    },
    Eraser {
        last_x: f32,
        last_y: f32,
    },
    Clone {
        last_x: f32,
        last_y: f32,
        offset_x: f32,
        offset_y: f32,
        snapshot: std::rc::Rc<loom_photo_core::RgbaImage>,
    },
    Marquee {
        start_x: f32,
        start_y: f32,
        checkpointed: bool,
    },
    Move {
        start_x: f32,
        start_y: f32,
        orig_tx: f32,
        orig_ty: f32,
    },
    HandleScale {
        corner: i32,
        start_x: f32,
        start_y: f32,
        orig_sx: f32,
        orig_sy: f32,
        orig_rect: Option<Rect>,
        orig_font_size: Option<f32>,
    },
}

pub(crate) fn norm_to_doc(session: &PhotoSession, nx: f32, ny: f32) -> (f32, f32) {
    let w = session.canvas.document.width.max(1) as f32;
    let h = session.canvas.document.height.max(1) as f32;
    (nx.clamp(0.0, 1.0) * w, ny.clamp(0.0, 1.0) * h)
}

pub(crate) fn norm_to_doc_unclamped(session: &PhotoSession, nx: f32, ny: f32) -> (f32, f32) {
    let w = session.canvas.document.width.max(1) as f32;
    let h = session.canvas.document.height.max(1) as f32;
    (nx * w, ny * h)
}

pub(crate) fn doc_to_active_layer_point(
    session: &PhotoSession,
    dx: f32,
    dy: f32,
) -> Result<(f32, f32), String> {
    let active = session
        .canvas
        .document
        .active_layer()
        .ok_or_else(|| "no active layer".to_string())?;
    let composed = session
        .canvas
        .document
        .canvas_transform
        .compose(active.transform);
    let inverse = composed
        .inverse()
        .ok_or_else(|| "active layer transform is not invertible".to_string())?;
    Ok(inverse.transform_point(dx, dy))
}

pub(crate) fn paint_segment_on_active_layer(
    session: &mut PhotoSession,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    settings: StrokeToolSettings,
) -> Result<(), String> {
    let (locked, kind, layer_id) = {
        let active = session
            .canvas
            .document
            .active_layer()
            .ok_or_else(|| "no active layer".to_string())?;
        (active.locked, active.kind.clone(), active.id.clone())
    };
    if locked {
        return Err("Active layer is locked".into());
    }
    let (lx0, ly0) = doc_to_active_layer_point(session, x0, y0)?;
    let (lx1, ly1) = doc_to_active_layer_point(session, x1, y1)?;

    if settings.edit_mask {
        let w = session.canvas.document.width;
        let h = session.canvas.document.height;
        let mask = session
            .canvas
            .layer_mask_mut(&layer_id)
            .ok_or_else(|| "Active layer has no mask to paint on".to_string())?;
        let r = settings.brush_radius.clamp(1.0, 128.0);
        paint_mask_stroke(
            mask,
            w,
            h,
            (lx0, ly0),
            (lx1, ly1),
            (r * 0.25).max(1.0),
            r,
            settings.brush_hardness.clamp(0.0, 1.0),
            settings.brush_opacity.clamp(0.05, 1.0),
            255,
        );
        return Ok(());
    }

    if kind != LayerKind::Pixel {
        return Err("select a pixel layer to paint".into());
    }
    let cfg = BrushConfig {
        radius: settings.brush_radius.clamp(1.0, 128.0),
        hardness: settings.brush_hardness.clamp(0.0, 1.0),
        opacity: settings.brush_opacity.clamp(0.05, 1.0),
        color: settings.brush_color,
    };
    session.canvas.paint_stroke_on_layer(
        &layer_id,
        (lx0, ly0),
        (lx1, ly1),
        (cfg.radius * 0.25).max(1.0),
        &cfg,
    )
}

pub(crate) fn erase_segment_on_active_layer(
    session: &mut PhotoSession,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    settings: StrokeToolSettings,
) -> Result<(), String> {
    let (locked, kind, layer_id) = {
        let active = session
            .canvas
            .document
            .active_layer()
            .ok_or_else(|| "no active layer".to_string())?;
        (active.locked, active.kind.clone(), active.id.clone())
    };
    if locked {
        return Err("Active layer is locked".into());
    }
    let (lx0, ly0) = doc_to_active_layer_point(session, x0, y0)?;
    let (lx1, ly1) = doc_to_active_layer_point(session, x1, y1)?;

    if settings.edit_mask {
        let w = session.canvas.document.width;
        let h = session.canvas.document.height;
        let mask = session
            .canvas
            .layer_mask_mut(&layer_id)
            .ok_or_else(|| "Active layer has no mask to paint on".to_string())?;
        let r = settings.brush_radius.clamp(1.0, 128.0);
        paint_mask_stroke(
            mask,
            w,
            h,
            (lx0, ly0),
            (lx1, ly1),
            (r * 0.25).max(1.0),
            r,
            settings.brush_hardness.clamp(0.0, 1.0),
            settings.brush_opacity.clamp(0.05, 1.0),
            0,
        );
        return Ok(());
    }

    if kind != LayerKind::Pixel {
        return Err("select a pixel layer to erase".into());
    }
    let r = settings.brush_radius.clamp(1.0, 128.0);
    session.canvas.erase_stroke_on_layer(
        &layer_id,
        (lx0, ly0),
        (lx1, ly1),
        (r * 0.25).max(1.0),
        r,
        settings.brush_hardness.clamp(0.0, 1.0),
        settings.brush_opacity.clamp(0.05, 1.0),
    )
}

pub(crate) fn repair_segment_on_active_layer(
    session: &mut PhotoSession,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    settings: StrokeToolSettings,
) -> Result<(), String> {
    let (locked, kind, layer_id) = {
        let active = session
            .canvas
            .document
            .active_layer()
            .ok_or_else(|| "no active layer".to_string())?;
        (active.locked, active.kind.clone(), active.id.clone())
    };
    if locked {
        return Err("Active layer is locked".into());
    }
    if kind != LayerKind::Pixel {
        return Err("select a pixel layer to repair".into());
    }
    let (lx0, ly0) = doc_to_active_layer_point(session, x0, y0)?;
    let (lx1, ly1) = doc_to_active_layer_point(session, x1, y1)?;
    session.canvas.repair_stroke_on_layer(
        &layer_id,
        (lx0, ly0),
        (lx1, ly1),
        settings.brush_radius.clamp(1.0, 128.0),
        settings.brush_hardness.clamp(0.0, 1.0),
    )
}

pub(crate) fn clone_segment_from_snapshot(
    session: &mut PhotoSession,
    snapshot: &loom_photo_core::RgbaImage,
    seg: ((f32, f32), (f32, f32)),
    doc_offset: (f32, f32),
    settings: StrokeToolSettings,
) -> Result<(), String> {
    let (locked, kind, layer_id) = {
        let active = session
            .canvas
            .document
            .active_layer()
            .ok_or_else(|| "no active layer".to_string())?;
        (active.locked, active.kind.clone(), active.id.clone())
    };
    if locked {
        return Err("Active layer is locked".into());
    }
    if kind != LayerKind::Pixel {
        return Err("select a pixel layer to clone".into());
    }
    let ((x0, y0), (x1, y1)) = seg;
    let (lx0, ly0) = doc_to_active_layer_point(session, x0, y0)?;
    let (lx1, ly1) = doc_to_active_layer_point(session, x1, y1)?;
    let (lsx, lsy) = doc_to_active_layer_point(session, x0 + doc_offset.0, y0 + doc_offset.1)?;
    let local_offset = (lsx - lx0, lsy - ly0);
    let mut img = session
        .canvas
        .layer_image(&layer_id)
        .ok_or_else(|| "active layer has no pixel buffer".to_string())?
        .clone();
    loom_photo_core::clone_stamp_from_snapshot(
        &mut img,
        snapshot,
        ((lx0, ly0), (lx1, ly1)),
        local_offset,
        settings.brush_radius.clamp(1.0, 128.0),
        settings.brush_hardness.clamp(0.0, 1.0),
        settings.brush_opacity.clamp(0.05, 1.0),
    );
    session.canvas.set_layer_image(&layer_id, img)
}

pub(crate) fn run_magic_wand(
    session: &mut PhotoSession,
    dx: f32,
    dy: f32,
    tolerance: u8,
) -> Result<(Vec<u8>, Option<Rect>), String> {
    let composite = session.canvas.composite()?;
    let sx = (dx.floor() as u32).min(composite.width.saturating_sub(1));
    let sy = (dy.floor() as u32).min(composite.height.saturating_sub(1));
    let (mask, bounds) = magic_wand_select(&composite, sx, sy, tolerance);
    session.checkpoint();
    session.canvas.document.set_selection(bounds)?;
    Ok((mask, bounds))
}

pub(crate) fn marquee_rect(
    session: &PhotoSession,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
) -> Option<Rect> {
    let w = session.canvas.document.width as f32;
    let h = session.canvas.document.height as f32;
    let left = x0.min(x1).clamp(0.0, w);
    let top = y0.min(y1).clamp(0.0, h);
    let right = x0.max(x1).clamp(0.0, w);
    let bottom = y0.max(y1).clamp(0.0, h);
    let rw = right - left;
    let rh = bottom - top;
    if rw >= 2.0 && rh >= 2.0 {
        Some(Rect::new(left, top, rw, rh))
    } else {
        None
    }
}

pub(crate) fn sample_eyedropper(session: &PhotoSession, nx: f32, ny: f32) -> Option<[u8; 4]> {
    let composite = session.canvas.composite().ok()?;
    let px = ((nx.clamp(0.0, 0.9999)) * composite.width as f32) as u32;
    let py = ((ny.clamp(0.0, 0.9999)) * composite.height as f32) as u32;
    composite.pixel(px, py)
}

pub(crate) fn parse_hex_rgba(hex: &str) -> Option<[u8; 4]> {
    let hex = hex.trim().trim_start_matches('#');
    if hex.len() != 6 {
        return None;
    }
    let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
    let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
    let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
    Some([r, g, b, 255])
}
