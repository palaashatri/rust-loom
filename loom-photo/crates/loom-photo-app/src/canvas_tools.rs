//! Direct-manipulation canvas tools: Brush, Marquee Select, Move, Eyedropper, and cursor readout.

use loom_photo_core::{paint_stroke, BrushConfig, LayerKind, PhotoSession, Rect};

#[derive(Debug, Clone)]
pub(crate) struct CanvasInteractionState {
    pub active_gesture: Option<ActiveGesture>,
    pub brush_radius: f32,
    pub brush_hardness: f32,
    pub brush_opacity: f32,
    pub brush_color: [u8; 4],
}

impl Default for CanvasInteractionState {
    fn default() -> Self {
        Self {
            active_gesture: None,
            brush_radius: 10.0,
            brush_hardness: 0.75,
            brush_opacity: 0.9,
            brush_color: [248, 247, 244, 255],
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) enum ActiveGesture {
    Brush {
        last_x: f32,
        last_y: f32,
    },
    Marquee {
        start_x: f32,
        start_y: f32,
    },
    Move {
        start_x: f32,
        start_y: f32,
        orig_tx: f32,
        orig_ty: f32,
    },
}

pub(crate) fn norm_to_doc(session: &PhotoSession, nx: f32, ny: f32) -> (f32, f32) {
    let w = session.canvas.document.width.max(1) as f32;
    let h = session.canvas.document.height.max(1) as f32;
    (nx.clamp(0.0, 1.0) * w, ny.clamp(0.0, 1.0) * h)
}

pub(crate) fn paint_segment_on_active_layer(
    session: &mut PhotoSession,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    state: &CanvasInteractionState,
) -> Result<(), String> {
    let active = session
        .canvas
        .document
        .active_layer()
        .ok_or_else(|| "no active layer".to_string())?;
    if active.kind != LayerKind::Pixel {
        return Err("select a pixel layer to paint".into());
    }
    let layer_id = active.id.clone();
    let mut img = session
        .canvas
        .layer_image(&layer_id)
        .ok_or_else(|| "active pixel layer has no raster payload".to_string())?
        .clone();
    let cfg = BrushConfig {
        radius: state.brush_radius.clamp(1.0, 128.0),
        hardness: state.brush_hardness.clamp(0.0, 1.0),
        opacity: state.brush_opacity.clamp(0.05, 1.0),
        color: state.brush_color,
    };
    paint_stroke(
        &mut img,
        (x0, y0),
        (x1, y1),
        (cfg.radius * 0.25).max(1.0),
        &cfg,
    );
    session.canvas.set_layer_image(&layer_id, img)?;
    Ok(())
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
