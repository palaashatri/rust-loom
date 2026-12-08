//! Pro-tier darkroom callbacks: typed adjustments, tone curve, levels, 3-way grading,
//! optical filters, masks, text/vector layers, direct-manipulation canvas tools, and context menus.

use std::rc::Rc;

use loom_photo_core::{
    export_openraster, CropAspectRatio, LayerKind, PhotoDocument, PhotoSession, Rect, ToneCurveLUT,
};
use slint::{Color, ComponentHandle};

use crate::{
    canvas_tools::{self, ActiveGesture},
    desktop_polish, effects, histogram, layer_ops, mark_clean, mark_mutated, refresh_photo_mode,
    refresh_photo_with_state, set_status, should_checkpoint_slider, GuiState, PhotoApp,
    RefreshMode, Theme,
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
                        mark_mutated(&state);
                        let _ = refresh_photo_with_state(&app, &state);
                        set_status(&app, $ok_msg);
                        desktop_polish::push_toast(&app, $ok_msg, "success");
                    }
                    Err(err) => {
                        set_status(&app, err.clone());
                        desktop_polish::push_toast(&app, err, "warning");
                    }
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
        on_auto_levels,
        effects::apply_auto_levels,
        "Applied Auto Levels"
    );
    wire_session_op!(
        app,
        state,
        on_apply_invert_curve,
        effects::apply_invert_curve_filter,
        "Inverted Tone Curve"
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
    wire_session_op!(
        app,
        state,
        on_toggle_layer_lock,
        layer_ops::toggle_active_layer_lock,
        "Toggled layer lock"
    );
    wire_session_op!(
        app,
        state,
        on_merge_down,
        layer_ops::merge_down_active,
        "Merged layer down"
    );
    wire_session_op!(
        app,
        state,
        on_flatten_image,
        layer_ops::flatten_all_layers,
        "Flattened image"
    );

    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.on_mask_from_selection(move || {
            if let Some(app) = app_ref.upgrade() {
                let wand = state.interaction.borrow().wand_mask.clone();
                let res = {
                    let mut session = state.session.borrow_mut();
                    layer_ops::mask_from_selection(&mut session, wand.as_ref())
                };
                match res {
                    Ok(()) => {
                        mark_mutated(&state);
                        let _ = refresh_photo_with_state(&app, &state);
                        desktop_polish::push_toast(&app, "Created mask from selection", "success");
                    }
                    Err(e) => desktop_polish::push_toast(&app, e, "warning"),
                }
            }
        });
    }

    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.on_add_typed_adjustment(move |kind| {
            if let Some(app) = app_ref.upgrade() {
                let (display, default_val) = match kind.as_str() {
                    "exposure" => ("Exposure", 0.25),
                    "temperature" => ("Temperature", 0.20),
                    "tint" => ("Tint", 0.15),
                    "gamma" => ("Gamma", 1.15),
                    "sepia" => ("Sepia", 0.65),
                    "invert" => ("Invert", 1.0),
                    "contrast" => ("Contrast", 0.0),
                    "saturation" => ("Saturation", 0.0),
                    _ => ("Brightness", 0.0),
                };
                let selected_existing = {
                    let mut session = state.session.borrow_mut();
                    if matches!(kind.as_str(), "brightness" | "contrast" | "saturation") {
                        if let Some(idx) = session.canvas.document.layers.iter().position(|l| {
                            l.kind == LayerKind::Adjustment
                                && l.adjustment_type.as_deref() == Some(kind.as_str())
                        }) {
                            session.canvas.document.select_layer(idx);
                            true
                        } else {
                            let _ = layer_ops::add_typed_adjustment(
                                &mut session,
                                kind.as_str(),
                                display,
                                default_val,
                            );
                            false
                        }
                    } else {
                        let _ = layer_ops::add_typed_adjustment(
                            &mut session,
                            kind.as_str(),
                            display,
                            default_val,
                        );
                        false
                    }
                };
                if !selected_existing {
                    mark_mutated(&state);
                }
                let _ = refresh_photo_with_state(&app, &state);
                set_status(
                    &app,
                    if selected_existing {
                        format!("Selected {display} adjustment")
                    } else {
                        format!("Added {display} adjustment")
                    },
                );
            }
        });
    }

    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.on_active_adjustment_changed(move |ui_val| {
            if let Some(app) = app_ref.upgrade() {
                {
                    let mut session = state.session.borrow_mut();
                    let kind = {
                        let active = session.canvas.document.active_layer();
                        if active.map_or(true, |l| l.locked || l.kind != LayerKind::Adjustment) {
                            None
                        } else {
                            active.and_then(|l| l.adjustment_type.clone())
                        }
                    };
                    let Some(kind) = kind else {
                        return;
                    };
                    let core_val = match kind.as_str() {
                        "exposure" => ui_val.clamp(-4.0, 4.0),
                        "temperature" | "tint" => (ui_val / 100.0).clamp(-1.0, 1.0),
                        "gamma" => (ui_val / 100.0).clamp(0.2, 3.0),
                        "sepia" | "invert" => (ui_val / 100.0).clamp(0.0, 1.0),
                        _ => (ui_val / 100.0).clamp(-1.0, 1.0),
                    };
                    if should_checkpoint_slider(&state) {
                        session.checkpoint();
                    }
                    if let Some(layer) = session.canvas.document.active_layer_mut() {
                        layer.adjustment_value = core_val;
                    }
                }
                mark_mutated(&state);
                let mode = if state.in_slider_drag.get() {
                    RefreshMode::InteractiveCanvas
                } else {
                    RefreshMode::Full
                };
                let _ = refresh_photo_mode(&app, &state, mode);
            }
        });
    }

    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.on_curve_preview_changed(move |strength| {
            if let Some(app) = app_ref.upgrade() {
                let lut = ToneCurveLUT::s_curve((strength / 100.0).clamp(0.0, 2.0));
                let dark = app.global::<Theme>().get_is_dark();
                if let Some(bins) = state.cached_histogram_bins.borrow().as_ref() {
                    app.set_histogram_image(histogram::render_histogram_from_bins(
                        bins,
                        Some(&lut),
                        dark,
                    ));
                } else if let Ok(comp) = state.session.borrow().canvas.composite() {
                    app.set_histogram_image(histogram::render_histogram_with_curve(
                        &comp,
                        Some(&lut),
                        dark,
                    ));
                }
            }
        });
    }

    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.on_apply_tone_curve(move |strength| {
            if let Some(app) = app_ref.upgrade() {
                let res =
                    { effects::apply_tone_curve_filter(&mut state.session.borrow_mut(), strength) };
                match res {
                    Ok(()) => {
                        mark_mutated(&state);
                        let _ = refresh_photo_with_state(&app, &state);
                        desktop_polish::push_toast(&app, "Applied Tone Curve", "success");
                    }
                    Err(e) => desktop_polish::push_toast(&app, e, "warning"),
                }
            }
        });
    }

    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.on_apply_levels(move |b, g, w| {
            if let Some(app) = app_ref.upgrade() {
                let res =
                    { effects::apply_levels_filter(&mut state.session.borrow_mut(), b, g, w) };
                match res {
                    Ok(()) => {
                        mark_mutated(&state);
                        let _ = refresh_photo_with_state(&app, &state);
                        desktop_polish::push_toast(&app, "Applied Levels", "success");
                    }
                    Err(e) => desktop_polish::push_toast(&app, e, "warning"),
                }
            }
        });
    }

    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.on_apply_color_grade(move |l, g, gn| {
            if let Some(app) = app_ref.upgrade() {
                let res = {
                    effects::apply_color_grade_filter(&mut state.session.borrow_mut(), l, g, gn)
                };
                match res {
                    Ok(()) => {
                        mark_mutated(&state);
                        let _ = refresh_photo_with_state(&app, &state);
                        desktop_polish::push_toast(&app, "Applied 3-Way Color Grade", "success");
                    }
                    Err(e) => desktop_polish::push_toast(&app, e, "warning"),
                }
            }
        });
    }

    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.on_apply_grade_preset(move |preset| {
            if let Some(app) = app_ref.upgrade() {
                let res = {
                    effects::apply_grade_preset(&mut state.session.borrow_mut(), preset.as_str())
                };
                match res {
                    Ok(()) => {
                        mark_mutated(&state);
                        let _ = refresh_photo_with_state(&app, &state);
                        desktop_polish::push_toast(
                            &app,
                            format!("Applied {preset} grade"),
                            "success",
                        );
                    }
                    Err(e) => desktop_polish::push_toast(&app, e, "warning"),
                }
            }
        });
    }

    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.on_apply_aspect_preset(move |preset| {
            if let Some(app) = app_ref.upgrade() {
                let ratio = match preset.as_str() {
                    "1:1" => CropAspectRatio::Square1x1,
                    "4:3" => CropAspectRatio::Standard4x3,
                    "3:2" => CropAspectRatio::Photo3x2,
                    "16:9" => CropAspectRatio::Widescreen16x9,
                    _ => CropAspectRatio::Free,
                };
                {
                    let mut session = state.session.borrow_mut();
                    let w = session.canvas.document.width;
                    let h = session.canvas.document.height;
                    let (x, y, cw, ch) = loom_photo_core::aspect_crop_bounds_for_size(w, h, ratio);
                    let _ = session
                        .set_selection(Some(Rect::new(x as f32, y as f32, cw as f32, ch as f32)));
                }
                state.interaction.borrow_mut().wand_mask = None;
                mark_mutated(&state);
                let _ = refresh_photo_with_state(&app, &state);
                set_status(&app, format!("Applied {preset} selection"));
            }
        });
    }

    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.on_delete_selection(move || {
            if let Some(app) = app_ref.upgrade() {
                let wand = state
                    .interaction
                    .borrow()
                    .wand_mask
                    .as_ref()
                    .map(|(_, m)| m.clone());
                let res = {
                    let mut session = state.session.borrow_mut();
                    let can_delete = session.canvas.document.selection.is_some()
                        && session
                            .canvas
                            .document
                            .active_layer()
                            .is_some_and(|l| !l.locked && l.kind == LayerKind::Pixel);
                    if !can_delete {
                        Ok(false)
                    } else {
                        session.checkpoint();
                        match session
                            .canvas
                            .delete_selection_pixels_with_mask(wand.as_deref())
                        {
                            Ok(true) => Ok(true),
                            Ok(false) => {
                                let _ = session.undo();
                                Ok(false)
                            }
                            Err(e) => {
                                let _ = session.undo();
                                Err(e)
                            }
                        }
                    }
                };
                match res {
                    Ok(true) => {
                        state.interaction.borrow_mut().wand_mask = None;
                        mark_mutated(&state);
                        let _ = refresh_photo_with_state(&app, &state);
                        desktop_polish::push_toast(&app, "Cleared selected pixels", "info");
                    }
                    Ok(false) => {}
                    Err(e) => desktop_polish::push_toast(&app, e, "warning"),
                }
            }
        });
    }

    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.on_select_all_canvas(move || {
            if let Some(app) = app_ref.upgrade() {
                let changed = {
                    let mut session = state.session.borrow_mut();
                    let w = session.canvas.document.width as f32;
                    let h = session.canvas.document.height as f32;
                    let target = Some(Rect::new(0.0, 0.0, w, h));
                    if session.canvas.document.selection == target {
                        false
                    } else {
                        let _ = session.set_selection(target);
                        true
                    }
                };
                state.interaction.borrow_mut().wand_mask = None;
                if changed {
                    mark_mutated(&state);
                }
                let _ = refresh_photo_with_state(&app, &state);
            }
        });
    }

    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.on_commit_rename_layer(move |name| {
            if let Some(app) = app_ref.upgrade() {
                let res = {
                    layer_ops::rename_active_layer(&mut state.session.borrow_mut(), name.as_str())
                };
                match res {
                    Ok(()) => {
                        mark_mutated(&state);
                        let _ = refresh_photo_with_state(&app, &state);
                        desktop_polish::push_toast(
                            &app,
                            format!("Renamed layer to {}", name.as_str()),
                            "info",
                        );
                    }
                    Err(e) => desktop_polish::push_toast(&app, e, "warning"),
                }
            }
        });
    }

    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.on_add_text_layer(move |text, size, bold, italic| {
            if let Some(app) = app_ref.upgrade() {
                let fg = state.interaction.borrow().brush_color;
                {
                    let mut session = state.session.borrow_mut();
                    let x = (session.canvas.document.width as f32 * 0.1).round();
                    let y = (session.canvas.document.height as f32 * 0.15).round();
                    let _ = layer_ops::add_text_layer(
                        &mut session,
                        layer_ops::TextLayerParams {
                            text: text.as_str(),
                            font_size: size,
                            bold,
                            italic,
                            color: fg,
                            x,
                            y,
                        },
                    );
                }
                mark_mutated(&state);
                let _ = refresh_photo_with_state(&app, &state);
                desktop_polish::push_toast(&app, "Added Text layer", "success");
            }
        });
    }

    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.on_add_vector_layer(move |shape_idx, stroke| {
            if let Some(app) = app_ref.upgrade() {
                let (fg, bg) = {
                    let inter = state.interaction.borrow();
                    (inter.brush_color, inter.bg_color)
                };
                {
                    let mut session = state.session.borrow_mut();
                    let w = session.canvas.document.width as f32;
                    let h = session.canvas.document.height as f32;
                    let rect = Rect::new(w * 0.25, h * 0.25, w * 0.5, h * 0.45);
                    let _ =
                        layer_ops::add_vector_layer(&mut session, shape_idx, rect, fg, bg, stroke);
                }
                mark_mutated(&state);
                let _ = refresh_photo_with_state(&app, &state);
                desktop_polish::push_toast(&app, "Added Shape layer", "success");
            }
        });
    }

    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.on_create_new_document(move |w, h, dpi, bg_kind| {
            if let Some(app) = app_ref.upgrade() {
                if w <= 0 || h <= 0 || w > 8192 || h > 8192 {
                    desktop_polish::push_toast(
                        &app,
                        "Document width and height must be between 1 and 8192 px",
                        "warning",
                    );
                    return;
                }
                let w = w as u32;
                let h = h as u32;
                let dpi = (dpi.max(72) as u32).min(600);
                let mut doc = PhotoDocument::new("untitled-photo", "Untitled Photo", w, h);
                doc.dpi = dpi;
                if let Ok(mut canvas) = loom_photo_core::PhotoCanvas::new(doc) {
                    let img = match bg_kind {
                        1 => loom_photo_core::RgbaImage::solid(w, h, [255, 255, 255, 255]),
                        2 => loom_photo_core::RgbaImage::solid(w, h, [24, 26, 32, 255]),
                        _ => loom_photo_core::RgbaImage::transparent(w, h),
                    };
                    if let Ok(img) = img {
                        let _ = canvas.set_layer_image("layer-bg", img);
                    }
                    *state.session.borrow_mut() = PhotoSession::new(canvas);
                    *state.save_path.borrow_mut() = None;
                    state.interaction.borrow_mut().wand_mask = None;
                    mark_clean(&state);
                    let _ = refresh_photo_with_state(&app, &state);
                    desktop_polish::push_toast(
                        &app,
                        format!("Created {w}×{h} document"),
                        "success",
                    );
                }
            }
        });
    }

    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.on_commit_resize_document(move |w, h| {
            if let Some(app) = app_ref.upgrade() {
                if w <= 0 || h <= 0 || w > 8192 || h > 8192 {
                    desktop_polish::push_toast(
                        &app,
                        "Canvas width and height must be between 1 and 8192 px",
                        "warning",
                    );
                    return;
                }
                let w = w as u32;
                let h = h as u32;
                state.interaction.borrow_mut().wand_mask = None;
                let res = {
                    let mut session = state.session.borrow_mut();
                    session.checkpoint();
                    match session.canvas.resize_document(w, h) {
                        Ok(()) => Ok(()),
                        Err(e) => {
                            let _ = session.undo();
                            Err(e)
                        }
                    }
                };
                match res {
                    Ok(()) => {
                        mark_mutated(&state);
                        let _ = refresh_photo_with_state(&app, &state);
                        desktop_polish::push_toast(
                            &app,
                            format!("Resized canvas to {w}×{h}"),
                            "success",
                        );
                    }
                    Err(e) => desktop_polish::push_toast(&app, e, "warning"),
                }
            }
        });
    }

    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.on_export_ora(move || {
            if let Some(app) = app_ref.upgrade() {
                let req = loom_desktop::SaveFileRequest {
                    title: "Export OpenRaster (.ora)".into(),
                    suggested_name: Some("loom-photo-export.ora".into()),
                    initial_directory: None,
                    filters: vec![loom_desktop::FileFilter {
                        name: "OpenRaster".into(),
                        extensions: vec!["ora".into()],
                    }],
                };
                match state.dialogs.save_file(&req) {
                    Ok(Some(path)) => {
                        let bytes = export_openraster(&state.session.borrow().canvas);
                        match bytes.and_then(|b| {
                            loom_storage::atomic_write(&path, &b).map_err(|e| e.to_string())
                        }) {
                            Ok(()) => desktop_polish::push_toast(
                                &app,
                                format!("Exported {}", path.display()),
                                "success",
                            ),
                            Err(e) => desktop_polish::push_toast(&app, e, "error"),
                        }
                    }
                    Ok(None) => {}
                    Err(e) => desktop_polish::push_toast(
                        &app,
                        format!("Export dialog failed: {e}"),
                        "warning",
                    ),
                }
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
        let app_ref = app.as_weak();
        app.on_swap_colors(move || {
            if let Some(app) = app_ref.upgrade() {
                let (fg, bg) = {
                    let mut inter = state.interaction.borrow_mut();
                    let fg = inter.brush_color;
                    inter.brush_color = inter.bg_color;
                    inter.bg_color = fg;
                    (inter.brush_color, inter.bg_color)
                };
                app.set_brush_color(Color::from_argb_u8(fg[3], fg[0], fg[1], fg[2]));
                app.set_bg_color(Color::from_argb_u8(bg[3], bg[0], bg[1], bg[2]));
            }
        });
    }

    {
        let state = state.clone();
        app.on_brush_settings_changed(move |size, hardness, opacity| {
            let mut inter = state.interaction.borrow_mut();
            inter.brush_radius = size.clamp(1.0, 128.0);
            inter.brush_hardness = (hardness / 100.0).clamp(0.0, 1.0);
            inter.brush_opacity = (opacity / 100.0).clamp(0.05, 1.0);
        });
    }

    {
        let state = state.clone();
        app.on_wand_tolerance_changed(move |tol| {
            state.interaction.borrow_mut().wand_tolerance = tol.clamp(0.0, 255.0) as u8;
        });
    }

    macro_rules! wire_filter_arg {
        ($cb:ident, $op:expr, $msg:expr) => {{
            let state = state.clone();
            let app_ref = app.as_weak();
            app.$cb(move |arg| {
                if let Some(app) = app_ref.upgrade() {
                    let res = { $op(&mut state.session.borrow_mut(), arg) };
                    match res {
                        Ok(()) => {
                            mark_mutated(&state);
                            let _ = refresh_photo_with_state(&app, &state);
                            desktop_polish::push_toast(&app, $msg, "success");
                        }
                        Err(e) => desktop_polish::push_toast(&app, e, "warning"),
                    }
                }
            });
        }};
    }

    wire_filter_arg!(
        on_rotate_arbitrary,
        effects::rotate_arbitrary_filter,
        "Rotated layer"
    );
    wire_filter_arg!(
        on_apply_blur,
        |s, r: i32| effects::apply_gaussian_blur_filter(s, r.max(1) as u32),
        "Applied Gaussian Blur"
    );
    wire_filter_arg!(
        on_apply_sharpen,
        effects::apply_sharpen_filter,
        "Applied Unsharp Mask"
    );
    wire_filter_arg!(
        on_apply_high_pass,
        |s, r: i32| effects::apply_high_pass_filter(s, r.max(1) as u32),
        "Applied High Pass"
    );
    wire_filter_arg!(
        on_apply_vignette,
        effects::apply_vignette_filter,
        "Applied Vignette"
    );
    wire_filter_arg!(
        on_apply_lens_distortion,
        effects::apply_lens_distortion_filter,
        "Applied Lens Distortion"
    );
    wire_filter_arg!(
        on_apply_chromatic_aberration,
        effects::apply_chromatic_aberration_filter,
        "Applied Chromatic Aberration"
    );

    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.on_apply_grain(move |amount, colored| {
            if let Some(app) = app_ref.upgrade() {
                let res = {
                    effects::apply_film_grain_filter(
                        &mut state.session.borrow_mut(),
                        amount,
                        colored,
                    )
                };
                match res {
                    Ok(()) => {
                        mark_mutated(&state);
                        let _ = refresh_photo_with_state(&app, &state);
                        desktop_polish::push_toast(&app, "Applied Film Grain", "success");
                    }
                    Err(e) => desktop_polish::push_toast(&app, e, "warning"),
                }
            }
        });
    }

    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.on_apply_split_toning(move |preset| {
            if let Some(app) = app_ref.upgrade() {
                let res = {
                    effects::apply_split_toning_filter(
                        &mut state.session.borrow_mut(),
                        preset.as_str(),
                    )
                };
                match res {
                    Ok(()) => {
                        mark_mutated(&state);
                        let _ = refresh_photo_with_state(&app, &state);
                        desktop_polish::push_toast(&app, "Applied Split Toning", "success");
                    }
                    Err(e) => desktop_polish::push_toast(&app, e, "warning"),
                }
            }
        });
    }

    wire_canvas_pointer_callbacks(app, state);
    wire_context_menus(app, state);
}

fn wire_context_menus(app: &PhotoApp, state: &Rc<GuiState>) {
    let state_l = state.clone();
    let app_l = app.as_weak();
    app.on_layer_context_menu(move |idx, x, y| {
        if let Some(app) = app_l.upgrade() {
            state_l
                .session
                .borrow_mut()
                .canvas
                .document
                .select_layer(idx.max(0) as usize);
            let _ = refresh_photo_with_state(&app, &state_l);
            let items = vec![
                loom_desktop::MenuItem::action("layer.duplicate", "Duplicate Layer"),
                loom_desktop::MenuItem::action("layer.rename", "Rename Layer..."),
                loom_desktop::MenuItem::action("layer.lock", "Toggle Lock"),
                loom_desktop::MenuItem::Separator,
                loom_desktop::MenuItem::action("layer.merge_down", "Merge Down"),
                loom_desktop::MenuItem::action("layer.delete", "Delete Layer"),
            ];
            let weak = app.as_weak();
            let _ = loom_desktop::macos_menu::show_native_context_menu_with_handler(
                &app.window().window_handle(),
                &items,
                f64::from(x),
                f64::from(y),
                move |id| {
                    let id = id.to_string();
                    let _ = weak.upgrade_in_event_loop(move |app| {
                        let _ = crate::menus::dispatch_command(&app, &id);
                    });
                },
            );
        }
    });

    let app_c = app.as_weak();
    app.on_canvas_context_menu(move |x, y| {
        if let Some(app) = app_c.upgrade() {
            let items = vec![
                loom_desktop::MenuItem::action("image.auto_enhance", "Auto Enhance"),
                loom_desktop::MenuItem::action("view.compare", "Compare Original"),
                loom_desktop::MenuItem::Separator,
                loom_desktop::MenuItem::action("edit.select_all", "Select All"),
                loom_desktop::MenuItem::action("edit.deselect", "Deselect"),
            ];
            let weak = app.as_weak();
            let _ = loom_desktop::macos_menu::show_native_context_menu_with_handler(
                &app.window().window_handle(),
                &items,
                f64::from(x),
                f64::from(y),
                move |id| {
                    let id = id.to_string();
                    let _ = weak.upgrade_in_event_loop(move |app| {
                        let _ = crate::menus::dispatch_command(&app, &id);
                    });
                },
            );
        }
    });
}

fn validate_stroke_target(
    session: &PhotoSession,
    edit_mask: bool,
    op_name: &str,
) -> Result<(), String> {
    let active = session
        .canvas
        .document
        .active_layer()
        .ok_or_else(|| "no active layer".to_string())?;
    if active.locked {
        return Err("Active layer is locked".into());
    }
    if edit_mask {
        if session.canvas.layer_mask(&active.id).is_none() {
            return Err("Active layer has no mask to paint on".into());
        }
        return Ok(());
    }
    if active.kind != LayerKind::Pixel {
        return Err(format!("select a pixel layer to {op_name}"));
    }
    Ok(())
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
        app.on_canvas_pointer_down(move |nx, ny, alt| {
            let Some(app) = app_ref.upgrade() else {
                return;
            };
            let tool = app.get_active_tool();
            state.interaction.borrow_mut().edit_mask = app.get_edit_mask();
            let (dx, dy) = {
                let session = state.session.borrow();
                canvas_tools::norm_to_doc(&session, nx, ny)
            };
            if crate::photo_features::pointer_down(&app, &state, tool, dx, dy) {
                return;
            }
            match tool {
                1 => {
                    let settings = state.interaction.borrow().stroke_settings();
                    let err_opt = {
                        let mut session = state.session.borrow_mut();
                        if let Err(e) =
                            validate_stroke_target(&session, settings.edit_mask, "paint")
                        {
                            Some(e)
                        } else {
                            session.checkpoint();
                            match canvas_tools::paint_segment_on_active_layer(
                                &mut session,
                                dx,
                                dy,
                                dx,
                                dy,
                                settings,
                            ) {
                                Ok(()) => None,
                                Err(e) => {
                                    let _ = session.undo();
                                    Some(e)
                                }
                            }
                        }
                    };
                    if let Some(e) = err_opt {
                        set_status(&app, e);
                        return;
                    }
                    state.interaction.borrow_mut().active_gesture = Some(ActiveGesture::Brush {
                        last_x: dx,
                        last_y: dy,
                    });
                    mark_mutated(&state);
                    let _ = refresh_photo_mode(&app, &state, RefreshMode::InteractiveCanvas);
                }
                2 => {
                    let tol = state.interaction.borrow().wand_tolerance;
                    let wand_res = {
                        let mut session = state.session.borrow_mut();
                        canvas_tools::run_magic_wand(&mut session, dx, dy, tol)
                    };
                    if let Ok((mask, rect)) = wand_res {
                        state.interaction.borrow_mut().wand_mask = rect.map(|r| (r, mask));
                        mark_mutated(&state);
                        let _ = refresh_photo_mode(&app, &state, RefreshMode::SelectionOnly);
                        if let Some(menu_service) = &state.menu_service {
                            crate::menus::sync_menu_state(menu_service, &app, &state);
                        }
                        set_status(&app, format!("Magic Wand selected (tol {tol})"));
                    }
                }
                3 => {
                    let sampled = {
                        let session = state.session.borrow();
                        canvas_tools::sample_eyedropper(&session, nx, ny)
                    };
                    if let Some(rgba) = sampled {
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
                4 => {
                    let settings = state.interaction.borrow().stroke_settings();
                    let err_opt = {
                        let mut session = state.session.borrow_mut();
                        if let Err(e) =
                            validate_stroke_target(&session, settings.edit_mask, "erase")
                        {
                            Some(e)
                        } else {
                            session.checkpoint();
                            match canvas_tools::erase_segment_on_active_layer(
                                &mut session,
                                dx,
                                dy,
                                dx,
                                dy,
                                settings,
                            ) {
                                Ok(()) => None,
                                Err(e) => {
                                    let _ = session.undo();
                                    Some(e)
                                }
                            }
                        }
                    };
                    if let Some(e) = err_opt {
                        set_status(&app, e);
                        return;
                    }
                    state.interaction.borrow_mut().active_gesture = Some(ActiveGesture::Eraser {
                        last_x: dx,
                        last_y: dy,
                    });
                    mark_mutated(&state);
                    let _ = refresh_photo_mode(&app, &state, RefreshMode::InteractiveCanvas);
                }
                5 => {
                    if alt {
                        state.interaction.borrow_mut().clone_source = Some((dx, dy));
                        app.set_has_clone_source(true);
                        app.set_clone_src_norm_x(nx);
                        app.set_clone_src_norm_y(ny);
                        set_status(&app, format!("Clone source set at ({:.0}, {:.0})", dx, dy));
                    } else {
                        let clone_source = state.interaction.borrow().clone_source;
                        if let Some((sx, sy)) = clone_source {
                            let settings = state.interaction.borrow().stroke_settings();
                            let offset = (sx - dx, sy - dy);
                            let err_or_snap = {
                                let mut session = state.session.borrow_mut();
                                if let Err(e) = validate_stroke_target(&session, false, "clone") {
                                    Err(e)
                                } else {
                                    let snap = session
                                        .canvas
                                        .document
                                        .active_layer()
                                        .and_then(|l| session.canvas.layer_image(&l.id).cloned())
                                        .ok_or_else(|| {
                                            "active layer has no pixel buffer".to_string()
                                        });
                                    match snap {
                                        Ok(snapshot) => {
                                            session.checkpoint();
                                            match canvas_tools::clone_segment_from_snapshot(
                                                &mut session,
                                                &snapshot,
                                                ((dx, dy), (dx, dy)),
                                                offset,
                                                settings,
                                            ) {
                                                Ok(()) => Ok(snapshot),
                                                Err(e) => {
                                                    let _ = session.undo();
                                                    Err(e)
                                                }
                                            }
                                        }
                                        Err(e) => Err(e),
                                    }
                                }
                            };
                            let snapshot = match err_or_snap {
                                Ok(s) => s,
                                Err(e) => {
                                    set_status(&app, e);
                                    return;
                                }
                            };
                            state.interaction.borrow_mut().active_gesture =
                                Some(ActiveGesture::Clone {
                                    last_x: dx,
                                    last_y: dy,
                                    offset_x: offset.0,
                                    offset_y: offset.1,
                                    snapshot: std::rc::Rc::new(snapshot),
                                });
                            mark_mutated(&state);
                            let _ =
                                refresh_photo_mode(&app, &state, RefreshMode::InteractiveCanvas);
                        } else {
                            set_status(&app, "Alt+Click to set Clone Stamp source");
                        }
                    }
                }
                6 => {
                    state.interaction.borrow_mut().active_gesture = Some(ActiveGesture::Marquee {
                        start_x: dx,
                        start_y: dy,
                        checkpointed: false,
                    });
                }
                7 => {
                    let fg = state.interaction.borrow().brush_color;
                    let studio = app.global::<crate::PhotoStudioState>();
                    let draft = studio.get_text_draft().to_string();
                    let text = if draft.trim().is_empty() {
                        "Loom Photo"
                    } else {
                        draft.as_str()
                    };
                    let font_size = studio.get_text_size().clamp(6.0, 512.0);
                    let bold = studio.get_text_bold();
                    let italic = studio.get_text_italic();
                    {
                        let mut session = state.session.borrow_mut();
                        let _ = layer_ops::add_text_layer(
                            &mut session,
                            layer_ops::TextLayerParams {
                                text,
                                font_size,
                                bold,
                                italic,
                                color: fg,
                                x: dx,
                                y: dy,
                            },
                        );
                    }
                    mark_mutated(&state);
                    let _ = refresh_photo_with_state(&app, &state);
                }
                8 => {
                    let (fg, bg) = {
                        let i = state.interaction.borrow();
                        (i.brush_color, i.bg_color)
                    };
                    let studio = app.global::<crate::PhotoStudioState>();
                    let shape_kind = studio.get_shape_kind();
                    let stroke = studio.get_shape_stroke();
                    {
                        let mut session = state.session.borrow_mut();
                        let rect = Rect::new(dx - 60.0, dy - 40.0, 120.0, 80.0);
                        let _ = layer_ops::add_vector_layer(
                            &mut session,
                            shape_kind,
                            rect,
                            fg,
                            bg,
                            stroke,
                        );
                    }
                    mark_mutated(&state);
                    let _ = refresh_photo_with_state(&app, &state);
                }
                9 => {
                    let settings = state.interaction.borrow().stroke_settings();
                    let err_opt = {
                        let mut session = state.session.borrow_mut();
                        if let Err(e) = validate_stroke_target(&session, false, "repair") {
                            Some(e)
                        } else {
                            session.checkpoint();
                            match canvas_tools::repair_segment_on_active_layer(
                                &mut session,
                                dx,
                                dy,
                                dx,
                                dy,
                                settings,
                            ) {
                                Ok(()) => None,
                                Err(e) => {
                                    let _ = session.undo();
                                    Some(e)
                                }
                            }
                        }
                    };
                    if let Some(e) = err_opt {
                        set_status(&app, e);
                        return;
                    }
                    state.interaction.borrow_mut().active_gesture = Some(ActiveGesture::Repair {
                        last_x: dx,
                        last_y: dy,
                    });
                    mark_mutated(&state);
                    let _ = refresh_photo_mode(&app, &state, RefreshMode::InteractiveCanvas);
                }
                _ => {
                    let lock_or_orig = {
                        let mut session = state.session.borrow_mut();
                        if session
                            .canvas
                            .document
                            .active_layer()
                            .is_some_and(|l| l.locked)
                        {
                            Err("Active layer is locked")
                        } else {
                            let (orig_tx, orig_ty) = session
                                .canvas
                                .document
                                .active_layer()
                                .map(|l| match l.kind {
                                    LayerKind::Text => l
                                        .text_spec
                                        .as_ref()
                                        .map(|s| (s.x, s.y))
                                        .unwrap_or((0.0, 0.0)),
                                    LayerKind::Vector => l
                                        .vector_spec
                                        .as_ref()
                                        .map(|s| (s.rect.x, s.rect.y))
                                        .unwrap_or((0.0, 0.0)),
                                    _ => (l.transform.tx, l.transform.ty),
                                })
                                .unwrap_or((0.0, 0.0));
                            session.checkpoint();
                            Ok((orig_tx, orig_ty))
                        }
                    };
                    match lock_or_orig {
                        Err(msg) => set_status(&app, msg),
                        Ok((orig_tx, orig_ty)) => {
                            state.interaction.borrow_mut().active_gesture =
                                Some(ActiveGesture::Move {
                                    start_x: dx,
                                    start_y: dy,
                                    orig_tx,
                                    orig_ty,
                                });
                        }
                    }
                }
            }
        });
    }

    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.on_canvas_pointer_move(move |nx, ny| {
            if let Some(app) = app_ref.upgrade() {
                handle_canvas_drag_move(&app, &state, nx, ny);
            }
        });
    }

    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.on_canvas_pointer_up(move |nx, ny| {
            if let Some(a) = app_ref.upgrade() {
                if crate::photo_features::pointer_up(&a, &state, nx, ny) {
                    return;
                }
            }
            let taken = state.interaction.borrow_mut().active_gesture.take();
            let did_mutate = match taken {
                Some(ActiveGesture::Marquee { checkpointed, .. }) => checkpointed,
                Some(_) => true,
                None => false,
            };
            if did_mutate {
                if let Some(app) = app_ref.upgrade() {
                    mark_mutated(&state);
                    let _ = refresh_photo_with_state(&app, &state);
                }
            }
        });
    }

    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.on_layer_handle_drag_start(move |corner, nx, ny| {
            let Some(app) = app_ref.upgrade() else {
                return;
            };
            let lock_or_scale = {
                let mut session = state.session.borrow_mut();
                if session
                    .canvas
                    .document
                    .active_layer()
                    .is_some_and(|l| l.locked)
                {
                    Err("Active layer is locked")
                } else if session
                    .canvas
                    .document
                    .active_layer()
                    .is_some_and(|l| l.kind == LayerKind::Adjustment)
                {
                    Err("Adjustment layers cannot be scaled")
                } else {
                    let (dx, dy) = canvas_tools::norm_to_doc_unclamped(&session, nx, ny);
                    let (sx, sy, orig_rect, orig_font_size) = session
                        .canvas
                        .document
                        .active_layer()
                        .map(|l| {
                            let (_, _, sx, sy, _) = crate::transform_components(l.transform);
                            (
                                sx / 100.0,
                                sy / 100.0,
                                l.vector_spec.as_ref().map(|v| v.rect),
                                l.text_spec.as_ref().map(|t| t.font_size),
                            )
                        })
                        .unwrap_or((1.0, 1.0, None, None));
                    session.checkpoint();
                    Ok((dx, dy, sx, sy, orig_rect, orig_font_size))
                }
            };
            match lock_or_scale {
                Err(msg) => set_status(&app, msg),
                Ok((dx, dy, sx, sy, orig_rect, orig_font_size)) => {
                    state.interaction.borrow_mut().active_gesture =
                        Some(ActiveGesture::HandleScale {
                            corner,
                            start_x: dx,
                            start_y: dy,
                            orig_sx: sx,
                            orig_sy: sy,
                            orig_rect,
                            orig_font_size,
                        });
                }
            }
        });
    }
    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.on_layer_handle_drag_move(move |_corner, nx, ny| {
            if let Some(app) = app_ref.upgrade() {
                handle_canvas_drag_move(&app, &state, nx, ny);
            }
        });
    }
    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.on_layer_handle_drag_end(move || {
            let had_gesture = state
                .interaction
                .borrow_mut()
                .active_gesture
                .take()
                .is_some();
            if had_gesture {
                if let Some(app) = app_ref.upgrade() {
                    mark_mutated(&state);
                    let _ = refresh_photo_with_state(&app, &state);
                }
            }
        });
    }
}

fn handle_canvas_drag_move(app: &PhotoApp, state: &Rc<GuiState>, nx: f32, ny: f32) {
    let Some(gesture) = state.interaction.borrow().active_gesture.clone() else {
        return;
    };
    let (dx, dy) = {
        let session = state.session.borrow();
        match gesture {
            ActiveGesture::Move { .. } | ActiveGesture::HandleScale { .. } => {
                canvas_tools::norm_to_doc_unclamped(&session, nx, ny)
            }
            _ => canvas_tools::norm_to_doc(&session, nx, ny),
        }
    };
    app.set_cursor_readout(format!("X: {:.0}  Y: {:.0}", dx, dy).into());
    match gesture {
        ActiveGesture::Brush { last_x, last_y } => {
            let settings = state.interaction.borrow().stroke_settings();
            {
                let mut session = state.session.borrow_mut();
                let _ = canvas_tools::paint_segment_on_active_layer(
                    &mut session,
                    last_x,
                    last_y,
                    dx,
                    dy,
                    settings,
                );
            }
            state.interaction.borrow_mut().active_gesture = Some(ActiveGesture::Brush {
                last_x: dx,
                last_y: dy,
            });
            mark_mutated(state);
            let _ = refresh_photo_mode(app, state, RefreshMode::InteractiveCanvas);
        }
        ActiveGesture::Repair { last_x, last_y } => {
            let settings = state.interaction.borrow().stroke_settings();
            {
                let mut session = state.session.borrow_mut();
                let _ = canvas_tools::repair_segment_on_active_layer(
                    &mut session,
                    last_x,
                    last_y,
                    dx,
                    dy,
                    settings,
                );
            }
            state.interaction.borrow_mut().active_gesture = Some(ActiveGesture::Repair {
                last_x: dx,
                last_y: dy,
            });
            mark_mutated(state);
            let _ = refresh_photo_mode(app, state, RefreshMode::InteractiveCanvas);
        }
        ActiveGesture::Eraser { last_x, last_y } => {
            let settings = state.interaction.borrow().stroke_settings();
            {
                let mut session = state.session.borrow_mut();
                let _ = canvas_tools::erase_segment_on_active_layer(
                    &mut session,
                    last_x,
                    last_y,
                    dx,
                    dy,
                    settings,
                );
            }
            state.interaction.borrow_mut().active_gesture = Some(ActiveGesture::Eraser {
                last_x: dx,
                last_y: dy,
            });
            mark_mutated(state);
            let _ = refresh_photo_mode(app, state, RefreshMode::InteractiveCanvas);
        }
        ActiveGesture::Clone {
            last_x,
            last_y,
            offset_x,
            offset_y,
            snapshot,
        } => {
            let settings = state.interaction.borrow().stroke_settings();
            {
                let mut session = state.session.borrow_mut();
                let _ = canvas_tools::clone_segment_from_snapshot(
                    &mut session,
                    &snapshot,
                    ((last_x, last_y), (dx, dy)),
                    (offset_x, offset_y),
                    settings,
                );
            }
            state.interaction.borrow_mut().active_gesture = Some(ActiveGesture::Clone {
                last_x: dx,
                last_y: dy,
                offset_x,
                offset_y,
                snapshot,
            });
            mark_mutated(state);
            let _ = refresh_photo_mode(app, state, RefreshMode::InteractiveCanvas);
        }
        ActiveGesture::Marquee {
            start_x,
            start_y,
            checkpointed,
        } => {
            let (updated, now_checkpointed) = {
                let mut session = state.session.borrow_mut();
                if let Some(rect) = canvas_tools::marquee_rect(&session, start_x, start_y, dx, dy) {
                    if session.canvas.document.selection == Some(rect) {
                        (false, checkpointed)
                    } else {
                        if !checkpointed {
                            session.checkpoint();
                        }
                        let _ = session.canvas.document.set_selection(Some(rect));
                        (true, true)
                    }
                } else {
                    (false, checkpointed)
                }
            };
            if updated {
                let mut inter = state.interaction.borrow_mut();
                inter.wand_mask = None;
                inter.active_gesture = Some(ActiveGesture::Marquee {
                    start_x,
                    start_y,
                    checkpointed: now_checkpointed,
                });
                drop(inter);
                mark_mutated(state);
                let _ = refresh_photo_mode(app, state, RefreshMode::SelectionOnly);
            }
        }
        ActiveGesture::Move {
            start_x,
            start_y,
            orig_tx,
            orig_ty,
        } => {
            let delta_x = dx - start_x;
            let delta_y = dy - start_y;
            {
                let mut session = state.session.borrow_mut();
                if let Some(active) = session.canvas.document.active_layer_mut() {
                    match active.kind {
                        LayerKind::Text => {
                            if let Some(spec) = active.text_spec.as_mut() {
                                spec.x = orig_tx + delta_x;
                                spec.y = orig_ty + delta_y;
                            }
                        }
                        LayerKind::Vector => {
                            if let Some(spec) = active.vector_spec.as_mut() {
                                spec.rect.x = orig_tx + delta_x;
                                spec.rect.y = orig_ty + delta_y;
                            }
                        }
                        _ => {
                            active.transform.tx = orig_tx + delta_x;
                            active.transform.ty = orig_ty + delta_y;
                        }
                    }
                }
            }
            mark_mutated(state);
            let _ = refresh_photo_mode(app, state, RefreshMode::InteractiveCanvas);
        }
        ActiveGesture::HandleScale {
            corner,
            start_x,
            start_y,
            orig_sx,
            orig_sy,
            orig_rect,
            orig_font_size,
        } => {
            let sign_x = if corner == 0 || corner == 2 {
                -1.0
            } else {
                1.0
            };
            let sign_y = if corner == 0 || corner == 1 {
                -1.0
            } else {
                1.0
            };
            let sx = (orig_sx + sign_x * (dx - start_x) * 0.005).clamp(0.01, 8.0);
            let sy = (orig_sy + sign_y * (dy - start_y) * 0.005).clamp(0.01, 8.0);
            {
                let mut session = state.session.borrow_mut();
                if let Some(active) = session.canvas.document.active_layer_mut() {
                    match active.kind {
                        LayerKind::Vector => {
                            if let (Some(spec), Some(base)) =
                                (active.vector_spec.as_mut(), orig_rect)
                            {
                                let ratio_x = if orig_sx.abs() > 1e-4 {
                                    sx / orig_sx
                                } else {
                                    1.0
                                };
                                let ratio_y = if orig_sy.abs() > 1e-4 {
                                    sy / orig_sy
                                } else {
                                    1.0
                                };
                                spec.rect.width = (base.width * ratio_x).max(2.0);
                                spec.rect.height = (base.height * ratio_y).max(2.0);
                            }
                        }
                        LayerKind::Text => {
                            if let (Some(spec), Some(base_size)) =
                                (active.text_spec.as_mut(), orig_font_size)
                            {
                                let ratio = if orig_sy.abs() > 1e-4 {
                                    sy / orig_sy
                                } else {
                                    1.0
                                };
                                spec.font_size = (base_size * ratio).clamp(6.0, 512.0);
                            }
                        }
                        _ => {
                            let (tx, ty, _, _, rot) = crate::transform_components(active.transform);
                            active.transform = crate::transform_from_components(
                                tx,
                                ty,
                                sx * 100.0,
                                sy * 100.0,
                                rot,
                            );
                        }
                    }
                }
            }
            mark_mutated(state);
            let _ = refresh_photo_mode(app, state, RefreshMode::InteractiveCanvas);
        }
    }
}
