//! Pro-tier darkroom callbacks: duplicate layer, typed adjustments, masks, filters,
//! geometry transforms, before/after compare, and direct-manipulation canvas tools.

use std::rc::Rc;

use slint::{Color, ComponentHandle};

use crate::{
    canvas_tools::{self, ActiveGesture},
    effects, layer_ops, refresh_photo_with_state, set_status, GuiState, PhotoApp,
};

macro_rules! wire_session_op {
    ($app:expr, $state:expr, $cb:ident, $op:expr, $ok_msg:expr) => {{
        let state = $state.clone();
        let app_ref = $app.as_weak();
        $app.$cb(move || {
            if let Some(app) = app_ref.upgrade() {
                let res = {
                    let mut session = state.session.borrow_mut();
                    $op(&mut session)
                };
                match res {
                    Ok(_) => {
                        let _ = refresh_photo_with_state(&app, &state);
                        set_status(&app, $ok_msg);
                    }
                    Err(err) => set_status(&app, err),
                }
            }
        });
    }};
}

pub(crate) fn wire_pro_callbacks(app: &PhotoApp, state: &Rc<GuiState>) {
    wire_session_op!(
        app,
        state,
        on_duplicate_layer,
        layer_ops::duplicate_active_layer,
        "Duplicated active layer"
    );
    wire_session_op!(
        app,
        state,
        on_auto_enhance,
        effects::apply_auto_enhance,
        "Applied Auto Enhance"
    );
    wire_session_op!(
        app,
        state,
        on_flip_horizontal,
        effects::flip_active_horizontal,
        "Flipped layer horizontally"
    );
    wire_session_op!(
        app,
        state,
        on_flip_vertical,
        effects::flip_active_vertical,
        "Flipped layer vertically"
    );
    wire_session_op!(
        app,
        state,
        on_rotate_90_cw,
        effects::rotate_active_90_cw,
        "Rotated layer 90° CW"
    );
    wire_session_op!(
        app,
        state,
        on_apply_split_toning,
        effects::apply_split_toning_filter,
        "Applied Split Toning"
    );
    wire_session_op!(
        app,
        state,
        on_add_mask,
        layer_ops::add_full_mask,
        "Added layer mask"
    );
    wire_session_op!(
        app,
        state,
        on_add_radial_mask,
        layer_ops::add_radial_vignette_mask,
        "Added radial mask"
    );
    wire_session_op!(
        app,
        state,
        on_invert_mask,
        layer_ops::invert_active_mask,
        "Inverted layer mask"
    );
    wire_session_op!(
        app,
        state,
        on_remove_mask,
        layer_ops::remove_active_mask,
        "Removed layer mask"
    );

    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.on_add_typed_adjustment(move |kind| {
            if let Some(app) = app_ref.upgrade() {
                let display = match kind.as_str() {
                    "exposure" => "Exposure",
                    "temperature" => "Temperature",
                    "tint" => "Tint",
                    "gamma" => "Gamma",
                    "sepia" => "Sepia",
                    "invert" => "Invert",
                    "contrast" => "Contrast",
                    "saturation" => "Saturation",
                    _ => "Brightness",
                };
                {
                    let mut session = state.session.borrow_mut();
                    let _ =
                        layer_ops::add_typed_adjustment(&mut session, kind.as_str(), display, 0.0);
                }
                let _ = refresh_photo_with_state(&app, &state);
                set_status(&app, format!("Added {display} adjustment"));
            }
        });
    }

    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.on_toggle_compare(move || {
            if let Some(app) = app_ref.upgrade() {
                let next = !app.get_compare_original();
                app.set_compare_original(next);
                let _ = refresh_photo_with_state(&app, &state);
                set_status(
                    &app,
                    if next {
                        "Comparing Original"
                    } else {
                        "Showing Edited"
                    },
                );
            }
        });
    }

    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.on_brush_color_selected(move |hex| {
            if let Some(rgba) = canvas_tools::parse_hex_rgba(hex.as_str()) {
                state.interaction.borrow_mut().brush_color = rgba;
                if let Some(app) = app_ref.upgrade() {
                    app.set_brush_color(Color::from_argb_u8(rgba[3], rgba[0], rgba[1], rgba[2]));
                    set_status(&app, format!("Brush color {}", hex.as_str()));
                }
            }
        });
    }

    {
        let state = state.clone();
        app.on_brush_settings_changed(move |size, opacity| {
            let mut inter = state.interaction.borrow_mut();
            inter.brush_radius = size.clamp(1.0, 128.0);
            inter.brush_opacity = (opacity / 100.0).clamp(0.05, 1.0);
        });
    }

    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.on_apply_blur(move |radius| {
            if let Some(app) = app_ref.upgrade() {
                let res = effects::apply_gaussian_blur_filter(
                    &mut state.session.borrow_mut(),
                    radius.max(1) as u32,
                );
                match res {
                    Ok(()) => {
                        let _ = refresh_photo_with_state(&app, &state);
                        set_status(&app, format!("Applied Gaussian Blur ({radius} px)"));
                    }
                    Err(e) => set_status(&app, e),
                }
            }
        });
    }

    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.on_apply_sharpen(move |amount| {
            if let Some(app) = app_ref.upgrade() {
                let res = effects::apply_sharpen_filter(&mut state.session.borrow_mut(), amount);
                match res {
                    Ok(()) => {
                        let _ = refresh_photo_with_state(&app, &state);
                        set_status(&app, "Applied Unsharp Mask");
                    }
                    Err(e) => set_status(&app, e),
                }
            }
        });
    }

    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.on_apply_vignette(move |strength| {
            if let Some(app) = app_ref.upgrade() {
                let res = effects::apply_vignette_filter(&mut state.session.borrow_mut(), strength);
                match res {
                    Ok(()) => {
                        let _ = refresh_photo_with_state(&app, &state);
                        set_status(&app, "Applied Vignette");
                    }
                    Err(e) => set_status(&app, e),
                }
            }
        });
    }

    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.on_apply_grain(move |amount| {
            if let Some(app) = app_ref.upgrade() {
                let res = effects::apply_film_grain_filter(&mut state.session.borrow_mut(), amount);
                match res {
                    Ok(()) => {
                        let _ = refresh_photo_with_state(&app, &state);
                        set_status(&app, "Applied Film Grain");
                    }
                    Err(e) => set_status(&app, e),
                }
            }
        });
    }

    wire_canvas_pointer_callbacks(app, state);
}

fn wire_canvas_pointer_callbacks(app: &PhotoApp, state: &Rc<GuiState>) {
    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.on_canvas_hover(move |nx, ny| {
            if let Some(app) = app_ref.upgrade() {
                let session = state.session.borrow();
                let (dx, dy) = canvas_tools::norm_to_doc(&session, nx, ny);
                app.set_cursor_readout(format!("X: {:.0}  Y: {:.0}", dx, dy).into());
            }
        });
    }

    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.on_canvas_pointer_down(move |nx, ny| {
            let Some(app) = app_ref.upgrade() else {
                return;
            };
            let tool = app.get_active_tool();
            let mut session = state.session.borrow_mut();
            let (dx, dy) = canvas_tools::norm_to_doc(&session, nx, ny);
            match tool {
                1 => {
                    session.checkpoint();
                    let inter_snapshot = state.interaction.borrow().clone();
                    let _ = canvas_tools::paint_segment_on_active_layer(
                        &mut session,
                        dx,
                        dy,
                        dx,
                        dy,
                        &inter_snapshot,
                    );
                    state.interaction.borrow_mut().active_gesture = Some(ActiveGesture::Brush {
                        last_x: dx,
                        last_y: dy,
                    });
                    drop(session);
                    let _ = refresh_photo_with_state(&app, &state);
                }
                2 => {
                    state.interaction.borrow_mut().active_gesture = Some(ActiveGesture::Marquee {
                        start_x: dx,
                        start_y: dy,
                    });
                }
                3 => {
                    if let Some(rgba) = canvas_tools::sample_eyedropper(&session, nx, ny) {
                        state.interaction.borrow_mut().brush_color = rgba;
                        app.set_brush_color(Color::from_argb_u8(
                            rgba[3], rgba[0], rgba[1], rgba[2],
                        ));
                        app.set_cursor_readout(
                            format!(
                                "X: {:.0}  Y: {:.0} · #{:02X}{:02X}{:02X}",
                                dx, dy, rgba[0], rgba[1], rgba[2]
                            )
                            .into(),
                        );
                    }
                }
                _ => {
                    let (orig_tx, orig_ty) = session
                        .canvas
                        .document
                        .active_layer()
                        .map(|l| (l.transform.tx, l.transform.ty))
                        .unwrap_or((0.0, 0.0));
                    session.checkpoint();
                    state.interaction.borrow_mut().active_gesture = Some(ActiveGesture::Move {
                        start_x: dx,
                        start_y: dy,
                        orig_tx,
                        orig_ty,
                    });
                }
            }
        });
    }

    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.on_canvas_pointer_move(move |nx, ny| {
            let Some(app) = app_ref.upgrade() else {
                return;
            };
            let gesture = state.interaction.borrow().active_gesture.clone();
            let Some(gesture) = gesture else {
                return;
            };
            let mut session = state.session.borrow_mut();
            let (dx, dy) = canvas_tools::norm_to_doc(&session, nx, ny);
            app.set_cursor_readout(format!("X: {:.0}  Y: {:.0}", dx, dy).into());
            match gesture {
                ActiveGesture::Brush { last_x, last_y } => {
                    let inter_snapshot = state.interaction.borrow().clone();
                    let _ = canvas_tools::paint_segment_on_active_layer(
                        &mut session,
                        last_x,
                        last_y,
                        dx,
                        dy,
                        &inter_snapshot,
                    );
                    state.interaction.borrow_mut().active_gesture = Some(ActiveGesture::Brush {
                        last_x: dx,
                        last_y: dy,
                    });
                    drop(session);
                    let _ = refresh_photo_with_state(&app, &state);
                }
                ActiveGesture::Marquee { start_x, start_y } => {
                    if let Some(rect) =
                        canvas_tools::marquee_rect(&session, start_x, start_y, dx, dy)
                    {
                        let _ = session.canvas.document.set_selection(Some(rect));
                        drop(session);
                        let _ = refresh_photo_with_state(&app, &state);
                    }
                }
                ActiveGesture::Move {
                    start_x,
                    start_y,
                    orig_tx,
                    orig_ty,
                } => {
                    if let Some(active) = session.canvas.document.active_layer_mut() {
                        active.transform.tx = orig_tx + (dx - start_x);
                        active.transform.ty = orig_ty + (dy - start_y);
                    }
                    drop(session);
                    let _ = refresh_photo_with_state(&app, &state);
                }
            }
        });
    }

    {
        let state = state.clone();
        app.on_canvas_pointer_up(move |_nx, _ny| {
            state.interaction.borrow_mut().active_gesture = None;
        });
    }
}
