//! Pixelmator Pro parity callbacks and PhotoStudioState synchronization.

use std::rc::Rc;

use slint::{ComponentHandle, SharedString};

use loom_photo_core::{
    invert_selection_mask, FilterKind, Layer, LayerKind, PhotoSession, VectorShapeKind,
};

use crate::{
    desktop_polish, histogram, mark_mutated, refresh_photo_mode, refresh_photo_with_state,
    set_status, should_checkpoint_slider, GuiState, PhotoApp, PhotoStudioState, RefreshMode,
};

/// Peek (without consuming) whether the next changed filter-slider tick
/// must take the drag's one checkpoint. Unlike `should_checkpoint_slider`,
/// this does not set the flag: a no-op first tick (e.g. pointer-down
/// emitting the already-stored value) must leave checkpoint eligibility
/// intact for the first tick that actually changes the spec, so
/// `mark_filter_slider_checkpointed` runs only after a changed edit.
fn filter_slider_checkpoint(state: &GuiState) -> bool {
    !state.in_slider_drag.get() || !state.slider_drag_checkpointed.get()
}

fn mark_filter_slider_checkpointed(state: &GuiState) {
    if state.in_slider_drag.get() {
        state.slider_drag_checkpointed.set(true);
    }
}

fn wire_tool_options(app: &PhotoApp, state: &Rc<GuiState>) {
    let studio = app.global::<PhotoStudioState>();
    macro_rules! forward {
        ($on:ident, $invoke:ident) => {{
            let app_ref = app.as_weak();
            studio.$on(move || {
                if let Some(app) = app_ref.upgrade() {
                    app.$invoke();
                }
            });
        }};
    }
    forward!(on_flip_horizontal, invoke_flip_horizontal);
    forward!(on_flip_vertical, invoke_flip_vertical);
    forward!(on_rotate_90_cw, invoke_rotate_90_cw);
    forward!(on_crop_to_selection, invoke_crop_to_selection);
    forward!(on_clear_selection, invoke_clear_selection);
    forward!(on_mask_from_selection, invoke_mask_from_selection);
    let app_ref = app.as_weak();
    studio.on_brush_size_changed(move |size| {
        if let Some(app) = app_ref.upgrade() {
            app.set_brush_size(size);
            app.invoke_brush_settings_changed(
                size,
                app.get_brush_hardness(),
                app.get_brush_opacity(),
            );
        }
    });
    let app_ref = app.as_weak();
    studio.on_wand_tolerance_changed(move |tol| {
        if let Some(app) = app_ref.upgrade() {
            app.set_wand_tolerance(tol);
            app.global::<PhotoStudioState>().set_wand_tolerance(tol);
            app.invoke_wand_tolerance_changed(tol);
        }
    });
    let _ = state;
}

pub(crate) fn wire(app: &PhotoApp, state: &Rc<GuiState>) {
    let studio = app.global::<PhotoStudioState>();
    studio.set_header_title(app.get_project_name());
    studio.set_header_meta(app.get_dimensions_text());
    wire_tool_options(app, state);

    {
        let state = state.clone();
        let app_ref = app.as_weak();
        studio.on_toggle_split_compare(move || {
            if let Some(app) = app_ref.upgrade() {
                let s = app.global::<PhotoStudioState>();
                let next = !s.get_split_compare();
                s.set_split_compare(next);
                if next {
                    app.set_compare_original(false);
                }
                let _ = refresh_photo_with_state(&app, &state);
            }
        });
    }

    {
        let state = state.clone();
        let app_ref = app.as_weak();
        studio.on_named_adjustment_changed(move |kind, ui_val| {
            if let Some(app) = app_ref.upgrade() {
                let kind_str = kind.as_str().to_string();
                let core_val = match kind_str.as_str() {
                    "fade" | "monochrome" => (ui_val / 100.0).clamp(0.0, 1.0),
                    "hue" => (ui_val / 180.0).clamp(-1.0, 1.0),
                    _ => (ui_val / 100.0).clamp(-1.0, 1.0),
                };
                {
                    let mut session = state.session.borrow_mut();
                    let existing_idx = session.canvas.document.layers.iter().position(|l| {
                        l.kind == LayerKind::Adjustment
                            && l.adjustment_type.as_deref() == Some(kind_str.as_str())
                    });
                    if let Some(idx) = existing_idx {
                        if session.canvas.document.layers[idx].locked
                            || (session.canvas.document.layers[idx].adjustment_value - core_val)
                                .abs()
                                < f32::EPSILON
                        {
                            return;
                        }
                    }
                    if should_checkpoint_slider(&state) {
                        session.checkpoint();
                    }
                    if let Some(idx) = existing_idx {
                        session.canvas.document.layers[idx].adjustment_value = core_val;
                    } else {
                        let id = (1..)
                            .map(|n| format!("adj-{kind_str}-{n}"))
                            .find(|id| !session.canvas.document.layers.iter().any(|l| l.id == *id))
                            .unwrap();
                        let mut layer = Layer::new_adjustment(id, &kind_str, &kind_str, core_val);
                        layer.visible = true;
                        let insert_idx = (session.canvas.document.active_layer_index + 1)
                            .min(session.canvas.document.layers.len());
                        session.canvas.document.layers.insert(insert_idx, layer);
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

    // Effects-panel live edit of the selected filter entry. Sliders call
    // these only while a matching filter layer is active; the checkpoint
    // verdict mirrors the adjustment sliders (one undo step per drag).
    {
        let state = state.clone();
        let app_ref = app.as_weak();
        studio.on_filter_blur_changed(move |v| {
            if let Some(app) = app_ref.upgrade() {
                let changed = {
                    let checkpoint = filter_slider_checkpoint(&state);
                    crate::effects::edit_active_filter_blur(
                        &mut state.session.borrow_mut(),
                        v.round().clamp(0.0, 24.0) as u32,
                        checkpoint,
                    )
                    .unwrap_or(false)
                };
                if changed {
                    mark_filter_slider_checkpointed(&state);
                    mark_mutated(&state);
                    let mode = if state.in_slider_drag.get() {
                        RefreshMode::InteractiveCanvas
                    } else {
                        RefreshMode::Full
                    };
                    let _ = refresh_photo_mode(&app, &state, mode);
                }
            }
        });
    }
    {
        let state = state.clone();
        let app_ref = app.as_weak();
        studio.on_filter_sharpen_changed(move |v| {
            if let Some(app) = app_ref.upgrade() {
                let changed = {
                    let checkpoint = filter_slider_checkpoint(&state);
                    crate::effects::edit_active_filter_sharpen(
                        &mut state.session.borrow_mut(),
                        v,
                        checkpoint,
                    )
                    .unwrap_or(false)
                };
                if changed {
                    mark_filter_slider_checkpointed(&state);
                    mark_mutated(&state);
                    let mode = if state.in_slider_drag.get() {
                        RefreshMode::InteractiveCanvas
                    } else {
                        RefreshMode::Full
                    };
                    let _ = refresh_photo_mode(&app, &state, mode);
                }
            }
        });
    }
    {
        let state = state.clone();
        let app_ref = app.as_weak();
        studio.on_filter_sharpen_radius_changed(move |v| {
            if let Some(app) = app_ref.upgrade() {
                let changed = {
                    let checkpoint = filter_slider_checkpoint(&state);
                    crate::effects::edit_active_filter_sharpen_radius(
                        &mut state.session.borrow_mut(),
                        v.round().clamp(1.0, 64.0) as u32,
                        checkpoint,
                    )
                    .unwrap_or(false)
                };
                if changed {
                    mark_filter_slider_checkpointed(&state);
                    mark_mutated(&state);
                    let mode = if state.in_slider_drag.get() {
                        RefreshMode::InteractiveCanvas
                    } else {
                        RefreshMode::Full
                    };
                    let _ = refresh_photo_mode(&app, &state, mode);
                }
            }
        });
    }
    {
        let state = state.clone();
        let app_ref = app.as_weak();
        studio.on_filter_vignette_changed(move |strength_pct, midpoint_pct, feather_pct| {
            if let Some(app) = app_ref.upgrade() {
                let changed = {
                    let checkpoint = filter_slider_checkpoint(&state);
                    crate::effects::edit_active_filter_vignette(
                        &mut state.session.borrow_mut(),
                        strength_pct / 100.0,
                        midpoint_pct / 100.0,
                        feather_pct / 100.0,
                        checkpoint,
                    )
                    .unwrap_or(false)
                };
                if changed {
                    mark_filter_slider_checkpointed(&state);
                    mark_mutated(&state);
                    let mode = if state.in_slider_drag.get() {
                        RefreshMode::InteractiveCanvas
                    } else {
                        RefreshMode::Full
                    };
                    let _ = refresh_photo_mode(&app, &state, mode);
                }
            }
        });
    }
    {
        let state = state.clone();
        let app_ref = app.as_weak();
        studio.on_filter_grain_changed(move |amount_pct, colored| {
            if let Some(app) = app_ref.upgrade() {
                let changed = {
                    let checkpoint = filter_slider_checkpoint(&state);
                    crate::effects::edit_active_filter_noise(
                        &mut state.session.borrow_mut(),
                        amount_pct / 100.0,
                        colored,
                        checkpoint,
                    )
                    .unwrap_or(false)
                };
                if changed {
                    mark_filter_slider_checkpointed(&state);
                    mark_mutated(&state);
                    let mode = if state.in_slider_drag.get() {
                        RefreshMode::InteractiveCanvas
                    } else {
                        RefreshMode::Full
                    };
                    let _ = refresh_photo_mode(&app, &state, mode);
                }
            }
        });
    }

    {
        // Seed commits on Enter (the numeric field's `accepted`), never
        // per keystroke: one commit is one undo step. Unparseable text, an
        // unchanged seed, or a non-editable entry reverts the field to the
        // stored seed; a successful commit refreshes and sync normalizes
        // the display (e.g. leading zeros dropped).
        let state = state.clone();
        let app_ref = app.as_weak();
        studio.on_filter_grain_seed_changed(move |text| {
            if let Some(app) = app_ref.upgrade() {
                let seed = text.trim().parse::<u64>().ok();
                let (changed, stored_seed_text) = {
                    let mut session = state.session.borrow_mut();
                    let stored = match session.canvas.document.active_layer() {
                        Some(l)
                            if l.kind == LayerKind::Filter
                                && l.filter_spec.is_some_and(|s| s.kind == FilterKind::Noise) =>
                        {
                            Some(l.filter_spec.expect("checked above").seed.to_string())
                        }
                        _ => None,
                    };
                    let changed = match seed {
                        Some(seed) => {
                            crate::effects::edit_active_filter_noise_seed(&mut session, seed, true)
                                .unwrap_or(false)
                        }
                        None => false,
                    };
                    (changed, stored)
                };
                if changed {
                    mark_mutated(&state);
                    let _ = refresh_photo_mode(&app, &state, RefreshMode::Full);
                } else if let Some(stored) = stored_seed_text {
                    app.global::<PhotoStudioState>()
                        .set_grain_seed_text(stored.as_str().into());
                }
            }
        });
    }

    {
        // Escape in the seed field: restore the stored seed's text without
        // mutating the spec or recording history (the two-way-bound field
        // has already overwritten the displayed text while typing).
        let state = state.clone();
        let app_ref = app.as_weak();
        studio.on_filter_grain_seed_cancelled(move || {
            if let Some(app) = app_ref.upgrade() {
                let stored = {
                    let session = state.session.borrow();
                    match session.canvas.document.active_layer() {
                        Some(l)
                            if l.kind == LayerKind::Filter
                                && l.filter_spec.is_some_and(|s| s.kind == FilterKind::Noise) =>
                        {
                            Some(l.filter_spec.expect("checked above").seed.to_string())
                        }
                        _ => None,
                    }
                };
                if let Some(stored) = stored {
                    app.global::<PhotoStudioState>()
                        .set_grain_seed_text(stored.as_str().into());
                }
            }
        });
    }

    {
        let state = state.clone();
        let app_ref = app.as_weak();
        studio.on_apply_photo_preset(move |preset| {
            if let Some(app) = app_ref.upgrade() {
                let pairs: &[(&str, f32)] = match preset.as_str() {
                    "vivid" => &[
                        ("vibrance", 0.55),
                        ("contrast", 0.18),
                        ("highlights", -0.15),
                    ],
                    "cinematic" => &[
                        ("contrast", 0.25),
                        ("shadows", 0.2),
                        ("fade", 0.22),
                        ("saturation", -0.15),
                    ],
                    "matte" => &[("fade", 0.45), ("contrast", -0.1), ("shadows", 0.25)],
                    "bw" => &[("monochrome", 1.0), ("contrast", 0.22)],
                    _ => &[("vibrance", 0.2)],
                };
                {
                    let mut session = state.session.borrow_mut();
                    session.checkpoint();
                    for &(kind, val) in pairs {
                        if let Some(l) = session.canvas.document.layers.iter_mut().find(|l| {
                            l.kind == LayerKind::Adjustment
                                && l.adjustment_type.as_deref() == Some(kind)
                        }) {
                            if !l.locked {
                                l.adjustment_value = val;
                            }
                        } else {
                            let id = (1..)
                                .map(|n| format!("adj-{kind}-{n}"))
                                .find(|id| {
                                    !session.canvas.document.layers.iter().any(|l| l.id == *id)
                                })
                                .unwrap();
                            session
                                .canvas
                                .document
                                .layers
                                .push(Layer::new_adjustment(id, kind, kind, val));
                        }
                    }
                }
                mark_mutated(&state);
                let _ = refresh_photo_with_state(&app, &state);
                desktop_polish::push_toast(&app, format!("Applied {preset} preset"), "success");
            }
        });
    }

    {
        let state = state.clone();
        let app_ref = app.as_weak();
        studio.on_reset_all_adjustments(move || {
            if let Some(app) = app_ref.upgrade() {
                {
                    let mut session = state.session.borrow_mut();
                    session.checkpoint();
                    for layer in &mut session.canvas.document.layers {
                        if layer.kind == LayerKind::Adjustment && !layer.locked {
                            layer.adjustment_value =
                                if layer.adjustment_type.as_deref() == Some("gamma") {
                                    1.0
                                } else {
                                    0.0
                                };
                        }
                    }
                }
                mark_mutated(&state);
                let _ = refresh_photo_with_state(&app, &state);
                desktop_polish::push_toast(&app, "Reset all adjustments", "info");
            }
        });
    }

    {
        let state = state.clone();
        let app_ref = app.as_weak();
        studio.on_update_selected_text(move |text, size, bold, italic| {
            if let Some(app) = app_ref.upgrade() {
                let updated = {
                    let mut session = state.session.borrow_mut();
                    if session
                        .canvas
                        .document
                        .active_layer()
                        .is_some_and(|l| !l.locked && l.kind == LayerKind::Text)
                    {
                        session.checkpoint();
                        if let Some(layer) = session.canvas.document.active_layer_mut() {
                            if let Some(spec) = layer.text_spec.as_mut() {
                                spec.text = text.to_string();
                                spec.font_size = size.clamp(6.0, 512.0);
                                spec.bold = bold;
                                spec.italic = italic;
                            }
                        }
                        true
                    } else {
                        false
                    }
                };
                if updated {
                    mark_mutated(&state);
                    let _ = refresh_photo_with_state(&app, &state);
                }
            }
        });
    }

    {
        let state = state.clone();
        let app_ref = app.as_weak();
        studio.on_update_selected_shape(move |kind, stroke, radius| {
            if let Some(app) = app_ref.upgrade() {
                let updated = {
                    let mut session = state.session.borrow_mut();
                    if session
                        .canvas
                        .document
                        .active_layer()
                        .is_some_and(|l| !l.locked && l.kind == LayerKind::Vector)
                    {
                        session.checkpoint();
                        if let Some(layer) = session.canvas.document.active_layer_mut() {
                            if let Some(spec) = layer.vector_spec.as_mut() {
                                spec.shape = match kind {
                                    0 => VectorShapeKind::Rectangle,
                                    1 => VectorShapeKind::RoundedRect,
                                    2 => VectorShapeKind::Ellipse,
                                    _ => VectorShapeKind::Line,
                                };
                                spec.stroke_width = stroke.clamp(0.0, 64.0);
                                spec.corner_radius = radius.clamp(0.0, 256.0);
                            }
                        }
                        true
                    } else {
                        false
                    }
                };
                if updated {
                    mark_mutated(&state);
                    let _ = refresh_photo_with_state(&app, &state);
                }
            }
        });
    }

    {
        let state = state.clone();
        let app_ref = app.as_weak();
        studio.on_feather_mask(move |radius| {
            if let Some(app) = app_ref.upgrade() {
                let res = {
                    let mut session = state.session.borrow_mut();
                    let active = session.canvas.document.active_layer().cloned();
                    if let Some(l) =
                        active.filter(|l| !l.locked && session.canvas.layer_mask(&l.id).is_some())
                    {
                        session.checkpoint();
                        session
                            .canvas
                            .feather_layer_mask(&l.id, radius.max(1) as u32)
                    } else {
                        Err("active unlocked layer with mask required".into())
                    }
                };
                match res {
                    Ok(()) => {
                        mark_mutated(&state);
                        let _ = refresh_photo_with_state(&app, &state);
                    }
                    Err(e) => set_status(&app, e),
                }
            }
        });
    }

    {
        let state = state.clone();
        let app_ref = app.as_weak();
        studio.on_invert_selection(move || {
            if let Some(app) = app_ref.upgrade() {
                let wand = state
                    .interaction
                    .borrow()
                    .wand_mask
                    .as_ref()
                    .map(|(_, m)| m.clone());
                let (rect, mask) = {
                    let mut session = state.session.borrow_mut();
                    session.checkpoint();
                    let (r, m) = invert_selection_mask(
                        session.canvas.document.width,
                        session.canvas.document.height,
                        session.canvas.document.selection,
                        wand.as_deref(),
                    );
                    let _ = session.canvas.document.set_selection(Some(r));
                    (r, m)
                };
                state.interaction.borrow_mut().wand_mask = Some((rect, mask));
                mark_mutated(&state);
                let _ = refresh_photo_mode(&app, &state, RefreshMode::SelectionOnly);
            }
        });
    }

    {
        let state = state.clone();
        let app_ref = app.as_weak();
        studio.on_duplicate_selection_to_layer(move || {
            if let Some(app) = app_ref.upgrade() {
                let wand = state
                    .interaction
                    .borrow()
                    .wand_mask
                    .as_ref()
                    .map(|(_, m)| m.clone());
                let has_selection = state.session.borrow().canvas.document.selection.is_some();
                if !has_selection {
                    app.invoke_duplicate_layer();
                    return;
                }
                let res = {
                    let mut session = state.session.borrow_mut();
                    if session.canvas.document.selection.is_some()
                        && session
                            .canvas
                            .document
                            .active_layer()
                            .is_some_and(|l| l.kind == LayerKind::Pixel)
                    {
                        session.checkpoint();
                        session.canvas.duplicate_selection_to_layer(wand.as_deref())
                    } else {
                        Err("select a region on a pixel layer first".into())
                    }
                };
                match res {
                    Ok(_) => {
                        mark_mutated(&state);
                        let _ = refresh_photo_with_state(&app, &state);
                        desktop_polish::push_toast(
                            &app,
                            "Duplicated selection to new layer",
                            "success",
                        );
                    }
                    Err(e) => set_status(&app, e),
                }
            }
        });
    }

    {
        let app_ref = app.as_weak();
        studio.on_sidebar_blend_mode_changed(move |m| {
            if let Some(app) = app_ref.upgrade() {
                app.invoke_blend_mode_changed(m);
            }
        });
    }
    {
        let app_ref = app.as_weak();
        studio.on_sidebar_opacity_changed(move |v| {
            if let Some(app) = app_ref.upgrade() {
                app.invoke_opacity_changed(v);
            }
        });
    }
    {
        let app_ref = app.as_weak();
        studio.on_sidebar_toggle_lock(move || {
            if let Some(app) = app_ref.upgrade() {
                app.invoke_toggle_layer_lock();
            }
        });
    }
    {
        let app_ref = app.as_weak();
        studio.on_sidebar_rename_layer(move || {
            if let Some(app) = app_ref.upgrade() {
                app.set_rename_layer_open(true);
            }
        });
    }
    {
        let state = state.clone();
        let app_ref = app.as_weak();
        studio.on_toggle_mask_overlay(move || {
            if let Some(app) = app_ref.upgrade() {
                let s = app.global::<PhotoStudioState>();
                s.set_show_mask_overlay(!s.get_show_mask_overlay());
                let _ = refresh_photo_with_state(&app, &state);
            }
        });
    }
    {
        let app_ref = app.as_weak();
        studio.on_slider_drag_started(move || {
            if let Some(app) = app_ref.upgrade() {
                app.invoke_slider_drag_started();
            }
        });
    }
    {
        let app_ref = app.as_weak();
        studio.on_slider_drag_ended(move || {
            if let Some(app) = app_ref.upgrade() {
                app.invoke_slider_drag_ended();
            }
        });
    }
    {
        let state = state.clone();
        let app_ref = app.as_weak();
        studio.on_sidebar_toggle_edit_mask(move || {
            if let Some(app) = app_ref.upgrade() {
                let s = app.global::<PhotoStudioState>();
                let next = !app.get_edit_mask();
                app.set_edit_mask(next);
                s.set_show_mask_overlay(next);
                let _ = refresh_photo_with_state(&app, &state);
            }
        });
    }
}

pub(crate) fn sync_studio_state(
    app: &PhotoApp,
    session: &PhotoSession,
    dark_theme: bool,
    mode: RefreshMode,
) {
    let studio = app.global::<PhotoStudioState>();
    crate::photo_features::sync_export_estimate(app, session);
    studio.set_header_title(app.get_project_name());
    studio.set_header_meta(app.get_dimensions_text());
    if let Some(active) = session.canvas.document.active_layer() {
        studio.set_sidebar_blend_mode(app.get_active_blend_mode());
        studio.set_sidebar_opacity((active.opacity * 100.0).clamp(0.0, 100.0));
        studio.set_sidebar_locked(active.locked);
        studio.set_active_layer_kind(app.get_active_layer_kind());
        if mode == RefreshMode::Full {
            if let Some(spec) = &active.text_spec {
                studio.set_text_draft(SharedString::from(spec.text.as_str()));
                studio.set_text_size(spec.font_size);
                studio.set_text_bold(spec.bold);
                studio.set_text_italic(spec.italic);
            }
        }
        if let Some(spec) = &active.vector_spec {
            studio.set_shape_kind(match spec.shape {
                VectorShapeKind::Rectangle => 0,
                VectorShapeKind::RoundedRect => 1,
                VectorShapeKind::Ellipse => 2,
                VectorShapeKind::Line => 3,
            });
            studio.set_shape_stroke(spec.stroke_width);
            studio.set_shape_corner_radius(spec.corner_radius);
        }
        // Effects-panel read-back: mirror only the active filter kind's own
        // fields, so the presets a pixel layer would Apply with stay put.
        // Display values are clamped to the panel slider ranges in
        // `effects_panel.slint` (blur radius 1..=24, sharpen amount
        // 0..=3, sharpen radius 1..=64, vignette/grain 0..=100%): a
        // loaded spec can legitimately sit outside them (validate()
        // allows sharpen up to 10 and blur radius 0), and the slider
        // thumb already clamps visually while the backing property --
        // and its numeric readout -- would otherwise keep the raw
        // out-of-range value until the first drag. This sync only ever
        // reads the session, so the stored spec stays untouched until
        // the user actually edits it.
        match (&active.kind, active.filter_spec) {
            (LayerKind::Filter, Some(spec)) => {
                studio.set_active_filter_kind(spec.label().into());
                match spec.kind {
                    FilterKind::GaussianBlur => {
                        studio.set_blur_radius((spec.radius as f32).clamp(1.0, 24.0));
                    }
                    FilterKind::Sharpen => {
                        studio.set_sharpen_amount(spec.strength.clamp(0.0, 3.0));
                        studio.set_sharpen_radius((spec.radius as f32).clamp(1.0, 64.0));
                    }
                    FilterKind::Vignette => {
                        studio.set_vignette_strength(spec.strength.clamp(0.0, 1.0) * 100.0);
                        studio.set_vignette_midpoint(spec.midpoint.clamp(0.0, 1.0) * 100.0);
                        studio.set_vignette_feather(spec.feather.clamp(0.0, 1.0) * 100.0);
                    }
                    FilterKind::Noise => {
                        studio.set_grain_amount(spec.strength.clamp(0.0, 1.0) * 100.0);
                        studio.set_grain_colored(spec.colored);
                        studio.set_grain_seed_text(spec.seed.to_string().as_str().into());
                    }
                }
            }
            _ => studio.set_active_filter_kind("".into()),
        }
    }
    let adj_val = |kind: &str| {
        session
            .canvas
            .document
            .layers
            .iter()
            .find(|l| l.kind == LayerKind::Adjustment && l.adjustment_type.as_deref() == Some(kind))
            .map_or(0.0, |l| l.adjustment_value * 100.0)
    };
    studio.set_highlights_value(adj_val("highlights"));
    studio.set_shadows_value(adj_val("shadows"));
    studio.set_black_point_value(adj_val("black_point"));
    studio.set_vibrance_value(adj_val("vibrance"));
    studio.set_fade_value(adj_val("fade"));
    studio.set_hue_value(adj_val("hue") * 1.8);
    studio.set_monochrome_value(adj_val("monochrome"));
    if studio.get_split_compare() && mode != RefreshMode::SelectionOnly {
        if let Ok(orig) = session.canvas.composite_without_adjustments() {
            studio.set_original_preview_image(histogram::preview_with_checkerboard(
                &orig, dark_theme,
            ));
        }
    }
    if studio.get_show_mask_overlay() {
        let mut set_overlay = false;
        if let Some(active) = session.canvas.document.active_layer() {
            if let Some(overlay) = session.canvas.render_mask_overlay(&active.id, 960, 640) {
                studio.set_mask_overlay_image(slint::Image::from_rgba8(
                    slint::SharedPixelBuffer::<slint::Rgba8Pixel>::clone_from_slice(
                        &overlay.pixels,
                        overlay.width,
                        overlay.height,
                    ),
                ));
                set_overlay = true;
            }
        }
        if !set_overlay {
            studio.set_mask_overlay_image(slint::Image::default());
        }
    }
}
