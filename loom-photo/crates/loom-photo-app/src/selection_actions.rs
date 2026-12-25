//! Selecting layer bounds and cropping to the selection.

use super::*;

pub(crate) fn clamp_rect_to_canvas(rect: Rect, width: u32, height: u32) -> Option<Rect> {
    let x0 = rect.x.max(0.0);
    let y0 = rect.y.max(0.0);
    let x1 = rect.right().min(width as f32);
    let y1 = rect.bottom().min(height as f32);
    (x1 > x0 && y1 > y0).then(|| Rect::new(x0, y0, x1 - x0, y1 - y0))
}
pub(crate) fn select_active_layer_bounds(
    state: &Rc<GuiState>,
    app: &PhotoApp,
) -> Result<bool, String> {
    let selection = {
        let session = state.session.borrow();
        let bounds = session.canvas.active_layer_bounds();
        bounds.and_then(|bounds| {
            clamp_rect_to_canvas(
                bounds,
                session.canvas.document.width,
                session.canvas.document.height,
            )
        })
    };
    let Some(selection) = selection else {
        return Err("selected layer has no visible bounds".into());
    };
    let changed = state.session.borrow_mut().set_selection(Some(selection))?;
    if changed {
        mark_mutated(state);
        refresh_photo_with_state(app, state)?;
    }
    Ok(changed)
}
pub(crate) fn crop_to_selection(state: &Rc<GuiState>, app: &PhotoApp) -> Result<bool, String> {
    let selection = state.session.borrow().canvas.document.selection;
    let Some(selection) = selection else {
        return Err("select a layer region before cropping".into());
    };
    let changed = state.session.borrow_mut().set_crop(Some(selection))?;
    if changed {
        mark_mutated(state);
        refresh_photo_with_state(app, state)?;
    }
    Ok(changed)
}
pub(crate) fn layer_crop_for_document_selection(
    session: &PhotoSession,
    index: usize,
    selection: Rect,
) -> Result<Rect, String> {
    let document = &session.canvas.document;
    let selection = selection.within(document.width, document.height)?;
    let layer = document
        .layers
        .get(index)
        .ok_or_else(|| format!("unknown layer index {index}"))?;
    if layer.kind != loom_photo_core::LayerKind::Pixel {
        return Err(format!("layer {index} does not support crops"));
    }
    let image = session
        .canvas
        .layer_image(&layer.id)
        .ok_or_else(|| format!("layer '{}' has no pixel payload", layer.id))?;
    let transform = document.canvas_transform.compose(layer.transform);
    let inverse = transform
        .inverse()
        .ok_or_else(|| format!("layer '{}' transform has no finite inverse", layer.id))?;
    let local_selection = selection
        .transformed_bounds(inverse)
        .ok_or_else(|| "selection does not map to finite layer coordinates".to_string())?;
    clamp_rect_to_canvas(local_selection, image.width, image.height)
        .ok_or_else(|| "selection does not intersect the active layer pixels".to_string())
}
pub(crate) fn crop_active_layer_to_selection(
    state: &Rc<GuiState>,
    app: &PhotoApp,
) -> Result<bool, String> {
    let (index, crop) = {
        let session = state.session.borrow();
        let Some(selection) = session.canvas.document.selection else {
            return Err("select a layer region before cropping the active layer".into());
        };
        let index = session.canvas.document.active_layer_index;
        let crop = layer_crop_for_document_selection(&session, index, selection)?;
        (index, crop)
    };
    let changed = state
        .session
        .borrow_mut()
        .set_layer_crop(index, Some(crop))?;
    if changed {
        mark_mutated(state);
        refresh_photo_with_state(app, state)?;
    }
    Ok(changed)
}
pub(crate) fn clear_active_layer_crop(
    state: &Rc<GuiState>,
    app: &PhotoApp,
) -> Result<bool, String> {
    let index = state.session.borrow().canvas.document.active_layer_index;
    let changed = state.session.borrow_mut().set_layer_crop(index, None)?;
    if changed {
        mark_mutated(state);
        refresh_photo_with_state(app, state)?;
    }
    Ok(changed)
}
pub(crate) fn clear_selection(state: &Rc<GuiState>, app: &PhotoApp) -> Result<bool, String> {
    let changed = state.session.borrow_mut().set_selection(None)?;
    if changed {
        mark_mutated(state);
        refresh_photo_with_state(app, state)?;
    }
    Ok(changed)
}
pub(crate) fn clear_crop(state: &Rc<GuiState>, app: &PhotoApp) -> Result<bool, String> {
    let changed = state.session.borrow_mut().set_crop(None)?;
    if changed {
        mark_mutated(state);
        refresh_photo_with_state(app, state)?;
    }
    Ok(changed)
}
