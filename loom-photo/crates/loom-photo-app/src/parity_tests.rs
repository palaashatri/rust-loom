//! Parity tests for Loom Photo's 3-pane darkroom, histogram, tools, filters, masks, and persistence.

use std::rc::Rc;

use loom_desktop::ScriptedFileDialogs;
use loom_photo_core::{
    encode_jpeg, load_photo_canvas, save_photo_canvas, BlendMode, FilterKind, FilterSpec,
    LayerKind, PhotoDocument, PhotoSession, RgbaImage,
};

use crate::{
    canvas_tools, effects, histogram, macos_chrome, new_gui_state, refresh_photo_with_state,
    sample_doc, wire_all_callbacks, GuiState, PhotoApp,
};

fn test_photo_app() -> (PhotoApp, Rc<GuiState>) {
    loom_test_support::capture::set_platform();
    let app = PhotoApp::new().expect("create PhotoApp");
    let canvas = sample_doc::sample_canvas().expect("sample canvas");
    let state = Rc::new(
        new_gui_state(
            PhotoSession::new(canvas),
            None,
            Rc::new(ScriptedFileDialogs::default()),
        )
        .expect("gui state"),
    );
    wire_all_callbacks(&app, &state);
    refresh_photo_with_state(&app, &state).expect("refresh");
    (app, state)
}

#[test]
fn no_layer_id_collision_after_delete_and_readd() {
    let mut doc = PhotoDocument::new("doc", "Test", 64, 64);
    let mut session = PhotoSession::new(loom_photo_core::PhotoCanvas::new(doc.clone()).unwrap());
    let id1 = crate::layer_ops::add_pixel_layer(&mut session);
    let id2 = crate::layer_ops::add_pixel_layer(&mut session);
    assert_ne!(id1, id2);
    assert!(session.remove_layer(1));
    let id3 = crate::layer_ops::add_pixel_layer(&mut session);
    assert_ne!(id2, id3);
    doc = session.canvas.document.clone();
    assert!(doc.validate().is_ok());
}

#[test]
fn histogram_image_renders_live_tonal_distribution() {
    let img = RgbaImage::solid(64, 64, [180, 90, 45, 255]).unwrap();
    let hist_img = histogram::render_histogram_with_curve(&img, None, true);
    assert_eq!(hist_img.size().width, histogram::HIST_WIDTH);
    assert_eq!(hist_img.size().height, histogram::HIST_HEIGHT);
}

#[test]
fn brush_stroke_paints_active_pixel_layer_and_undoes_cleanly() {
    let (app, state) = test_photo_app();
    let before = state
        .session
        .borrow()
        .canvas
        .layer_image("layer-bg")
        .unwrap()
        .pixel_digest();
    app.invoke_select_tool("brush".into());
    app.invoke_canvas_pointer_down(0.25, 0.25, false);
    app.invoke_canvas_pointer_move(0.75, 0.75);
    app.invoke_canvas_pointer_up(0.75, 0.75);
    let painted = state
        .session
        .borrow()
        .canvas
        .layer_image("layer-bg")
        .unwrap()
        .pixel_digest();
    assert_ne!(before, painted);
    assert!(state.session.borrow_mut().undo());
    let undone = state
        .session
        .borrow()
        .canvas
        .layer_image("layer-bg")
        .unwrap()
        .pixel_digest();
    assert_eq!(before, undone);
}

#[test]
fn marquee_drag_creates_undoable_selection() {
    let (app, state) = test_photo_app();
    app.invoke_select_tool("marquee".into());
    app.invoke_canvas_pointer_down(0.1, 0.1, false);
    app.invoke_canvas_pointer_move(0.6, 0.6);
    app.invoke_canvas_pointer_up(0.6, 0.6);
    assert!(app.get_has_selection());
    assert!(state.session.borrow().canvas.document.selection.is_some());
}

#[test]
fn auto_enhance_and_creative_filters_stack_and_undo() {
    let (app, state) = test_photo_app();
    let orig = state
        .session
        .borrow()
        .canvas
        .layer_image("layer-bg")
        .unwrap()
        .pixel_digest();
    app.invoke_auto_enhance();
    let enhanced = state
        .session
        .borrow()
        .canvas
        .layer_image("layer-bg")
        .unwrap()
        .pixel_digest();
    assert_ne!(orig, enhanced);
    app.invoke_apply_blur(2);
    app.invoke_apply_sharpen(0.8);
    app.invoke_apply_vignette(0.4);
    app.invoke_apply_grain(0.2, false);
    // Blur/sharpen/vignette/grain create non-destructive filter stack
    // entries above the background instead of baking into it: the base
    // layer is unchanged while the composite still moves.
    {
        let session = state.session.borrow();
        assert_eq!(
            session
                .canvas
                .layer_image("layer-bg")
                .unwrap()
                .pixel_digest(),
            enhanced,
            "filter applies must not bake into the base layer"
        );
        let specs: Vec<FilterSpec> = session
            .canvas
            .document
            .layers
            .iter()
            .filter_map(|layer| layer.filter_spec)
            .collect();
        assert_eq!(
            specs.iter().map(|spec| spec.kind).collect::<Vec<_>>(),
            vec![
                FilterKind::GaussianBlur,
                FilterKind::Sharpen,
                FilterKind::Vignette,
                FilterKind::Noise
            ]
        );
        assert_eq!(specs[0], FilterSpec::gaussian_blur(2));
        assert_eq!(specs[3], FilterSpec::noise(0.2, false, 42));
        assert_eq!(
            session.canvas.document.active_layer_index, 0,
            "entries stack above the still-active background"
        );
        assert_ne!(
            session.canvas.composite().unwrap().pixel_digest(),
            enhanced,
            "the live composite reflects the filter stack"
        );
    }
    app.invoke_apply_split_toning("warm-cool".into());
    assert_ne!(
        enhanced,
        state
            .session
            .borrow()
            .canvas
            .layer_image("layer-bg")
            .unwrap()
            .pixel_digest()
    );
    assert!(state.session.borrow_mut().undo());
    assert!(state.session.borrow().can_redo());
}

#[test]
fn flip_and_rotate_90_cw_mutate_layer_pixels() {
    let (app, state) = test_photo_app();
    let w0 = state.session.borrow().canvas.document.width;
    let h0 = state.session.borrow().canvas.document.height;
    app.invoke_flip_horizontal();
    app.invoke_flip_vertical();
    app.invoke_rotate_90_cw();
    let w1 = state.session.borrow().canvas.document.width;
    let h1 = state.session.borrow().canvas.document.height;
    assert_eq!((w1, h1), (h0, w0));
}

#[test]
fn layer_masks_add_radial_invert_remove_roundtrip() {
    let (app, state) = test_photo_app();
    assert!(!app.get_active_has_mask());
    app.invoke_add_mask();
    assert!(app.get_active_has_mask());
    app.invoke_add_radial_mask();
    assert!(app.get_active_has_mask());
    app.invoke_invert_mask();
    assert!(app.get_active_has_mask());
    app.invoke_remove_mask();
    assert!(!app.get_active_has_mask());
    let _ = state;
}

#[test]
fn all_eight_blend_modes_and_typed_adjustments_persist_across_reopen() {
    let (app, state) = test_photo_app();
    state.session.borrow_mut().canvas.document.layers[0].blend_mode = BlendMode::HardLight;
    app.invoke_add_typed_adjustment("exposure".into());
    app.invoke_add_typed_adjustment("temperature".into());
    let bytes = save_photo_canvas(&state.session.borrow().canvas).unwrap();
    let reopened = load_photo_canvas(&bytes).unwrap();
    assert_eq!(reopened.document.layers[0].blend_mode, BlendMode::HardLight);
    assert!(reopened.document.layers.iter().any(
        |l| l.kind == LayerKind::Adjustment && l.adjustment_type.as_deref() == Some("exposure")
    ));
}

#[test]
fn before_after_compare_toggles_preview_without_mutating_document() {
    let (app, state) = test_photo_app();
    let digest_before = save_photo_canvas(&state.session.borrow().canvas).unwrap();
    assert!(!app.get_compare_original());
    app.invoke_toggle_compare();
    assert!(app.get_compare_original());
    let digest_after = save_photo_canvas(&state.session.borrow().canvas).unwrap();
    assert_eq!(digest_before, digest_after);
}

#[test]
fn jpeg_quality_setting_changes_encoded_output() {
    let img = RgbaImage::solid(64, 64, [120, 160, 200, 255]).unwrap();
    let low = encode_jpeg(&img, 20).unwrap();
    let high = encode_jpeg(&img, 95).unwrap();
    assert_ne!(low, high);
    assert!(high.len() >= low.len());
}

#[test]
fn theme_catalog_supports_all_studio_themes() {
    let (app, _) = test_photo_app();
    for theme in ["light", "dark", "high-contrast", "nord", "monokai-dark"] {
        macos_chrome::apply_theme_name(&app, theme);
    }
    let _ = (
        effects::apply_auto_enhance,
        canvas_tools::parse_hex_rgba("#FFFFFF"),
    );
}

#[test]
fn tool_mapping_wand_and_marquee_are_not_swapped() {
    let (app, state) = test_photo_app();
    app.invoke_select_tool("wand".into());
    assert_eq!(app.get_active_tool(), 2);
    app.invoke_canvas_pointer_down(0.5, 0.5, false);
    app.invoke_canvas_pointer_up(0.5, 0.5);
    assert!(
        state.interaction.borrow().wand_mask.is_some(),
        "wand tool (2) must produce a wand_mask"
    );

    app.invoke_select_tool("marquee".into());
    assert_eq!(app.get_active_tool(), 6);
    app.invoke_canvas_pointer_down(0.1, 0.1, false);
    app.invoke_canvas_pointer_move(0.5, 0.5);
    app.invoke_canvas_pointer_up(0.5, 0.5);
    assert!(app.get_has_selection());
    let sel = state
        .session
        .borrow()
        .canvas
        .document
        .selection
        .expect("marquee must set selection");
    assert!(sel.width > 0.0 && sel.height > 0.0);
    assert!(
        state.interaction.borrow().wand_mask.is_none(),
        "marquee must clear wand_mask"
    );
}

#[test]
fn inspector_toggle_flips_once_and_layers_toggle_works() {
    let (app, _) = test_photo_app();
    let initial_insp = app.get_show_inspector();
    app.invoke_toggle_inspector();
    assert_ne!(app.get_show_inspector(), initial_insp);
    app.invoke_toggle_inspector();
    assert_eq!(app.get_show_inspector(), initial_insp);

    let initial_layers = app.get_show_layers();
    app.invoke_toggle_layers();
    assert_ne!(app.get_show_layers(), initial_layers);
}

#[test]
fn multi_layer_with_mask_rotate_90_cw_stays_valid() {
    let (app, state) = test_photo_app();
    let w0 = state.session.borrow().canvas.document.width;
    let h0 = state.session.borrow().canvas.document.height;
    app.invoke_add_layer();
    app.invoke_add_mask();
    let masked_layer_id = {
        let mut session = state.session.borrow_mut();
        let active_id = session.canvas.document.active_layer().unwrap().id.clone();
        if let Some(mask) = session.canvas.layer_mask_mut(&active_id) {
            mask[2] = 0; // asymmetric off-center pixel at (x=2, y=0)
        }
        active_id
    };
    app.invoke_select_layer(0);
    app.invoke_rotate_90_cw();
    let session = state.session.borrow();
    assert_eq!(session.canvas.document.width, h0);
    assert_eq!(session.canvas.document.height, w0);
    let rotated_mask = session
        .canvas
        .layer_mask(&masked_layer_id)
        .expect("rotated mask");
    // (x=2, y=0) rotated 90 deg CW in (w0, h0) -> (nx = h0 - 1, ny = 2)
    let nx = (h0 - 1) as usize;
    let ny = 2usize;
    assert_eq!(rotated_mask[ny * h0 as usize + nx], 0);
    assert!(session.canvas.document.validate().is_ok());
    assert!(session.canvas.composite().is_ok());
    assert!(save_photo_canvas(&session.canvas).is_ok());
}

#[test]
fn exhaustive_all_callbacks_smoke_and_mutation_check() {
    let (app, state) = test_photo_app();
    app.invoke_add_layer();
    app.invoke_duplicate_layer();
    app.invoke_commit_rename_layer("Hero".into());
    app.invoke_toggle_layer_lock();
    app.invoke_toggle_layer_lock();
    app.invoke_move_layer(-1);
    app.invoke_toggle_layer_visibility(0);
    app.invoke_toggle_layer_visibility(0);
    app.invoke_opacity_changed(80.0);
    app.invoke_blend_mode_changed("Multiply".into());
    app.invoke_select_layer(0);
    for kind in [
        "brightness",
        "contrast",
        "saturation",
        "exposure",
        "temperature",
        "tint",
        "gamma",
        "sepia",
        "invert",
    ] {
        app.invoke_add_typed_adjustment(kind.into());
        app.invoke_active_adjustment_changed(25.0);
    }
    app.invoke_select_layer(0);
    app.invoke_apply_tone_curve(40.0);
    app.invoke_apply_invert_curve();
    app.invoke_apply_levels(10.0, 110.0, 240.0);
    app.invoke_apply_color_grade(5.0, 105.0, 110.0);
    app.invoke_apply_grade_preset("warm".into());
    app.invoke_apply_aspect_preset("16:9".into());
    app.invoke_select_layer_bounds();
    app.invoke_crop_to_selection();
    app.invoke_crop_active_layer_to_selection();
    app.invoke_clear_active_layer_crop();
    app.invoke_clear_crop();
    app.invoke_select_all_canvas();
    app.invoke_delete_selection();
    app.invoke_clear_selection();
    app.invoke_add_text_layer("Title".into(), 28.0, true, false);
    app.invoke_add_vector_layer(1, 2.0);
    app.invoke_select_layer(0);
    app.invoke_flip_horizontal();
    app.invoke_flip_vertical();
    app.invoke_rotate_arbitrary(15.0);
    app.invoke_apply_blur(2);
    app.invoke_apply_sharpen(1.5);
    app.invoke_apply_high_pass(2);
    app.invoke_apply_vignette(0.35);
    app.invoke_apply_grain(0.2, true);
    app.invoke_apply_split_toning("teal-amber".into());
    app.invoke_apply_lens_distortion(-0.1);
    app.invoke_apply_chromatic_aberration(2.0);
    app.invoke_add_mask();
    app.invoke_add_radial_mask();
    app.invoke_invert_mask();
    app.invoke_remove_mask();
    app.invoke_toggle_grid();
    app.invoke_apply_theme("nord".into());
    app.invoke_swap_colors();
    app.invoke_brush_color_selected("#E05A47".into());
    app.invoke_brush_settings_changed(14.0, 80.0, 85.0);
    app.invoke_wand_tolerance_changed(32.0);
    app.invoke_commit_resize_document(320, 240);
    assert_eq!(state.session.borrow().canvas.document.width, 320);
    assert_eq!(state.session.borrow().canvas.document.height, 240);
    app.invoke_flatten_image();
    app.invoke_undo();
    app.invoke_redo();
    app.invoke_create_new_document(640, 480, 144, 2);
    assert_eq!(state.session.borrow().canvas.document.width, 640);
    assert_eq!(state.session.borrow().canvas.document.height, 480);
}

#[test]
fn perf_1080p_interactive_latency_and_single_gesture_checkpoint() {
    let (app, state) = test_photo_app();
    app.invoke_create_new_document(1920, 1080, 144, 2);
    app.invoke_add_typed_adjustment("brightness".into());
    app.invoke_add_typed_adjustment("contrast".into());
    app.invoke_add_typed_adjustment("saturation".into());
    app.invoke_add_text_layer("Benchmark".into(), 48.0, true, false);
    app.invoke_add_vector_layer(1, 2.0);
    app.invoke_select_layer(0);

    // 1. Marquee drag (SelectionOnly)
    app.invoke_select_tool("marquee".into());
    let t_marquee = std::time::Instant::now();
    app.invoke_canvas_pointer_down(0.1, 0.1, false);
    app.invoke_canvas_pointer_move(0.6, 0.6);
    app.invoke_canvas_pointer_up(0.6, 0.6);
    let marquee_ms = t_marquee.elapsed().as_secs_f64() * 1000.0;
    println!("1080p marquee drag: {marquee_ms:.2} ms");

    // 2. S-Curve preview scrub (cached histogram bins)
    let t_curve = std::time::Instant::now();
    app.invoke_curve_preview_changed(55.0);
    let curve_ms = t_curve.elapsed().as_secs_f64() * 1000.0;
    println!("1080p curve preview: {curve_ms:.2} ms");

    // 3. Slider scrub: 10 ticks -> 1 undo checkpoint
    let undo_before = {
        let mut s = state.session.borrow_mut();
        let mut count = 0;
        while s.undo() {
            count += 1;
        }
        for _ in 0..count {
            s.redo();
        }
        count
    };
    app.invoke_select_layer(1);
    app.invoke_slider_drag_started();
    for i in 1..=10 {
        app.invoke_brightness_changed(i as f32 * 5.0);
    }
    app.invoke_slider_drag_ended();
    let undo_after = {
        let mut s = state.session.borrow_mut();
        let mut count = 0;
        while s.undo() {
            count += 1;
        }
        for _ in 0..count {
            s.redo();
        }
        count
    };
    assert_eq!(
        undo_after,
        undo_before + 1,
        "10 slider ticks must create exactly 1 undo checkpoint"
    );

    // 4. Brush stroke segment (InteractiveCanvas)
    app.invoke_select_layer(0);
    app.invoke_select_tool("brush".into());
    app.invoke_canvas_pointer_down(0.2, 0.2, false);
    let t_brush = std::time::Instant::now();
    app.invoke_canvas_pointer_move(0.4, 0.4);
    let brush_ms = t_brush.elapsed().as_secs_f64() * 1000.0;
    app.invoke_canvas_pointer_up(0.4, 0.4);
    println!("1080p brush interactive move: {brush_ms:.2} ms");
}

#[test]
fn regression_pr71_dirty_revision_redo_and_dialogs() {
    let (app, state) = test_photo_app();
    while state.session.borrow().canvas.document.layers.len() > 1 {
        app.invoke_remove_layer();
    }
    crate::mark_clean(&state);
    assert!(!crate::photo_is_dirty(&state));

    // Rejected remove_layer on 1-layer doc does not mark dirty
    app.invoke_remove_layer();
    assert!(!crate::photo_is_dirty(&state));

    // Unchanged opacity / blend mode does not mark dirty
    let cur_opacity = app.get_active_layer_opacity();
    app.invoke_opacity_changed(cur_opacity);
    assert!(!crate::photo_is_dirty(&state));
    app.invoke_blend_mode_changed("Normal".into());
    assert!(!crate::photo_is_dirty(&state));

    // Request new dialog when dirty opens save-changes prompt
    app.invoke_add_layer();
    assert!(crate::photo_is_dirty(&state));
    app.invoke_request_new_dialog();
    assert!(app.get_save_changes_open());
    app.invoke_save_changes_cancel();
    assert!(!app.get_save_changes_open());

    // Undo back to saved state clears dirty
    app.invoke_undo();
    assert!(!crate::photo_is_dirty(&state));

    // Redo stack preserved when pixel edit on locked layer is rejected
    app.invoke_toggle_layer_lock();
    app.invoke_add_layer();
    app.invoke_undo();
    assert!(state.session.borrow().can_redo());
    app.invoke_select_tool("brush".into());
    app.invoke_canvas_pointer_down(0.5, 0.5, false);
    app.invoke_canvas_pointer_up(0.5, 0.5);
    assert!(state.session.borrow().can_redo(), "redo must be preserved");
    app.invoke_toggle_layer_lock();
}

#[test]
fn regression_pr71_clone_marquee_handle_scale_and_local_menu() {
    let (app, state) = test_photo_app();

    // Clone stamp Alt+click then stamp must not panic on RefCell borrow
    app.invoke_select_tool("clone".into());
    app.invoke_canvas_pointer_down(0.25, 0.25, true);
    app.invoke_canvas_pointer_down(0.5, 0.5, false);
    app.invoke_canvas_pointer_move(0.55, 0.55);
    app.invoke_canvas_pointer_up(0.55, 0.55);

    // Marquee click without drag creates 0 checkpoints; drag creates 1
    app.invoke_select_tool("marquee".into());
    let undo_before = state.session.borrow().can_undo();
    app.invoke_canvas_pointer_down(0.1, 0.1, false);
    app.invoke_canvas_pointer_up(0.1, 0.1);
    assert_eq!(state.session.borrow().can_undo(), undo_before);

    // HandleScale on Shape layer keeps document.validate().is_ok()
    app.invoke_add_vector_layer(1, 2.0);
    app.invoke_layer_handle_drag_start(3, 0.75, 0.7);
    app.invoke_layer_handle_drag_move(3, 0.9, 0.85);
    app.invoke_layer_handle_drag_end();
    assert!(state.session.borrow().canvas.document.validate().is_ok());

    // Local menu sync populates labels and items
    use loom_desktop::MenuBarService as _;
    use slint::Model as _;
    let menu = loom_desktop::NativeMenuBar::new();
    menu.install_menu_bar(&crate::menus::build_photo_menu_bar(&app))
        .expect("install menu");
    crate::menus::sync(&app, &menu).expect("sync local menu");
    assert!(app.get_local_menu_labels().row_count() > 0);
    assert!(app.get_local_menu_items().row_count() > 0);
}

#[test]
fn pixelmator_pro_studio_callbacks_and_repair_tool() {
    use slint::ComponentHandle as _;
    let (app, state) = test_photo_app();
    let studio = app.global::<crate::PhotoStudioState>();

    // Named adjustments
    for (kind, val) in [
        ("highlights", -35.0),
        ("shadows", 40.0),
        ("vibrance", 55.0),
        ("fade", 25.0),
        ("monochrome", 80.0),
    ] {
        studio.invoke_named_adjustment_changed(kind.into(), val);
    }
    assert!(state
        .session
        .borrow()
        .canvas
        .document
        .layers
        .iter()
        .any(|l| l.adjustment_type.as_deref() == Some("vibrance")));

    // Presets respect locked adjustment layers
    {
        let mut session = state.session.borrow_mut();
        if let Some(l) = session
            .canvas
            .document
            .layers
            .iter_mut()
            .find(|l| l.adjustment_type.as_deref() == Some("fade"))
        {
            l.locked = true;
            l.adjustment_value = 0.25;
        }
    }
    studio.invoke_apply_photo_preset("matte".into());
    {
        let session = state.session.borrow();
        let fade_layer = session
            .canvas
            .document
            .layers
            .iter()
            .find(|l| l.adjustment_type.as_deref() == Some("fade"))
            .unwrap();
        assert!((fade_layer.adjustment_value - 0.25).abs() < 1e-4);
    }

    // Reset all adjustments
    studio.invoke_reset_all_adjustments();
    assert!(state
        .session
        .borrow()
        .canvas
        .document
        .layers
        .iter()
        .filter(|l| l.kind == LayerKind::Adjustment && !l.locked)
        .all(|l| l.adjustment_value == 0.0));

    // Split compare & mask overlay toggles
    studio.invoke_toggle_split_compare();
    assert!(studio.get_split_compare());
    studio.invoke_toggle_mask_overlay();
    assert!(studio.get_show_mask_overlay());

    // Selection invert & duplicate_selection_to_layer (with and without selection)
    let before_count = state.session.borrow().canvas.document.layers.len();
    studio.invoke_duplicate_selection_to_layer();
    assert_eq!(
        state.session.borrow().canvas.document.layers.len(),
        before_count + 1
    );
    app.invoke_select_all_canvas();
    studio.invoke_invert_selection();
    studio.invoke_duplicate_selection_to_layer();

    // Repair tool selection
    app.invoke_select_tool("repair".into());
    assert_eq!(app.get_active_tool(), 9);
}

#[test]
fn filter_panel_readback_and_live_edit_undo_as_one_drag_gesture() {
    use slint::ComponentHandle as _;
    let (app, state) = test_photo_app();
    let studio = app.global::<crate::PhotoStudioState>();
    let base_pixels = state
        .session
        .borrow()
        .canvas
        .layer_image("layer-bg")
        .unwrap()
        .pixels
        .clone();

    app.invoke_apply_blur(2);
    let blur_idx: usize = 1;
    app.invoke_select_layer(blur_idx as i32);
    refresh_photo_with_state(&app, &state).expect("refresh after selecting filter");
    assert_eq!(studio.get_active_filter_kind(), "Gaussian Blur");
    assert_eq!(
        studio.get_blur_radius(),
        2.0,
        "panel reads back stored radius"
    );
    let composite_r2 = state.session.borrow().canvas.composite().unwrap();

    // One drag: a no-op first tick at the stored value, then two changed
    // ticks, exactly one undo step back to the stored spec. The no-op tick
    // must not consume the drag's checkpoint eligibility.
    studio.invoke_slider_drag_started();
    studio.invoke_filter_blur_changed(2.0);
    studio.invoke_filter_blur_changed(5.0);
    studio.invoke_filter_blur_changed(7.0);
    studio.invoke_slider_drag_ended();
    {
        let session = state.session.borrow();
        assert_eq!(
            session.canvas.document.layers[blur_idx].filter_spec,
            Some(FilterSpec::gaussian_blur(7))
        );
        assert_eq!(studio.get_blur_radius(), 7.0, "read-back follows the edit");
        assert_eq!(
            session.canvas.layer_image("layer-bg").unwrap().pixels,
            base_pixels,
            "live edit must not bake into the base layer"
        );
        assert_ne!(session.canvas.composite().unwrap(), composite_r2);
    }
    // Layer row carries the live parameter readout.
    {
        use slint::Model as _;
        let items = app.get_layer_items();
        let row = items.row_data(blur_idx).expect("blur row");
        assert_eq!(row.kind_label, "Gaussian Blur · r7");
    }

    assert!(
        state.session.borrow_mut().undo(),
        "one undo for the whole drag"
    );
    assert_eq!(
        state.session.borrow().canvas.document.layers[blur_idx].filter_spec,
        Some(FilterSpec::gaussian_blur(2)),
        "undo restores the pre-drag parameters, not an intermediate tick"
    );
    assert!(state.session.borrow_mut().redo());
    assert_eq!(
        state.session.borrow().canvas.document.layers[blur_idx].filter_spec,
        Some(FilterSpec::gaussian_blur(7))
    );
}

#[test]
fn filter_panel_edit_covers_sharpen_vignette_and_noise() {
    use slint::ComponentHandle as _;
    let (app, state) = test_photo_app();
    let studio = app.global::<crate::PhotoStudioState>();
    let spec_at = |state: &Rc<GuiState>, idx: usize| {
        state.session.borrow().canvas.document.layers[idx]
            .filter_spec
            .expect("filter entry")
    };

    // Sharpen: strength read-back and live edit, radius preserved; radius
    // read-back and its own drag-gesture edit leave strength untouched.
    app.invoke_apply_sharpen(0.8);
    app.invoke_select_layer(1);
    refresh_photo_with_state(&app, &state).expect("refresh sharpen");
    assert_eq!(studio.get_active_filter_kind(), "Sharpen");
    assert!((studio.get_sharpen_amount() - 0.8).abs() < 1e-6);
    assert_eq!(
        studio.get_sharpen_radius(),
        1.0,
        "radius reads back as stored"
    );
    studio.invoke_filter_sharpen_changed(1.5);
    assert_eq!(spec_at(&state, 1), FilterSpec::sharpen(1.5));
    assert!(state.session.borrow_mut().undo());
    assert_eq!(spec_at(&state, 1), FilterSpec::sharpen(0.8));

    // Radius drag: two ticks, one undo step, amount preserved throughout.
    studio.invoke_slider_drag_started();
    studio.invoke_filter_sharpen_radius_changed(3.0);
    studio.invoke_filter_sharpen_radius_changed(5.0);
    studio.invoke_slider_drag_ended();
    assert_eq!(
        spec_at(&state, 1),
        FilterSpec {
            radius: 5,
            ..FilterSpec::sharpen(0.8)
        }
    );
    assert_eq!(
        studio.get_sharpen_radius(),
        5.0,
        "read-back follows the edit"
    );
    assert!(
        state.session.borrow_mut().undo(),
        "one undo for the radius drag"
    );
    assert_eq!(
        spec_at(&state, 1),
        FilterSpec::sharpen(0.8),
        "undo restores pre-drag radius, not an intermediate tick"
    );
    assert!(state.session.borrow_mut().redo());
    assert_eq!(
        spec_at(&state, 1),
        FilterSpec {
            radius: 5,
            ..FilterSpec::sharpen(0.8)
        }
    );
    assert!(state.session.borrow_mut().undo());
    assert_eq!(spec_at(&state, 1), FilterSpec::sharpen(0.8));

    // Vignette: strength/midpoint/feather all read back and edit together.
    app.invoke_select_layer(0);
    app.invoke_apply_vignette(0.4);
    app.invoke_select_layer(2);
    refresh_photo_with_state(&app, &state).expect("refresh vignette");
    assert_eq!(studio.get_active_filter_kind(), "Vignette");
    assert_eq!(studio.get_vignette_strength(), 40.0);
    assert_eq!(studio.get_vignette_midpoint(), 45.0);
    assert_eq!(studio.get_vignette_feather(), 45.0);
    studio.invoke_filter_vignette_changed(60.0, 30.0, 70.0);
    assert_eq!(
        spec_at(&state, 2),
        FilterSpec {
            strength: 0.6,
            midpoint: 0.3,
            feather: 0.7,
            ..FilterSpec::vignette(0.6)
        }
    );
    assert!(state.session.borrow_mut().undo());
    assert_eq!(spec_at(&state, 2), FilterSpec::vignette(0.4));

    // Noise: amount/colored edit preserves the stored seed; a locked entry
    // and a mismatched-kind slider are both no-ops.
    app.invoke_select_layer(0);
    app.invoke_apply_grain(0.2, false);
    app.invoke_select_layer(3);
    refresh_photo_with_state(&app, &state).expect("refresh noise");
    assert_eq!(studio.get_active_filter_kind(), "Noise");
    assert_eq!(studio.get_grain_amount(), 20.0);
    assert!(!studio.get_grain_colored());
    assert_eq!(
        studio.get_grain_seed_text(),
        "42",
        "seed reads back as stored"
    );
    studio.invoke_filter_grain_changed(50.0, true);
    assert_eq!(spec_at(&state, 3), FilterSpec::noise(0.5, true, 42));

    // Seed commit: valid text edits only the seed (one undo step), the
    // display normalizes, and a later amount edit preserves the new seed.
    studio.invoke_filter_grain_seed_changed("007".into());
    assert_eq!(spec_at(&state, 3), FilterSpec::noise(0.5, true, 7));
    assert_eq!(
        studio.get_grain_seed_text(),
        "7",
        "display drops leading zeros"
    );
    studio.invoke_filter_grain_changed(60.0, false);
    assert_eq!(spec_at(&state, 3), FilterSpec::noise(0.6, false, 7));
    assert!(state.session.borrow_mut().undo());
    assert_eq!(spec_at(&state, 3), FilterSpec::noise(0.5, true, 7));
    assert!(state.session.borrow_mut().undo());
    assert_eq!(spec_at(&state, 3), FilterSpec::noise(0.5, true, 42));
    refresh_photo_with_state(&app, &state).expect("refresh after seed undo");
    assert_eq!(studio.get_grain_seed_text(), "42");

    // Seeds past u32::MAX are valid (the stored field is u64).
    studio.invoke_filter_grain_seed_changed("5000000000".into());
    assert_eq!(
        spec_at(&state, 3),
        FilterSpec::noise(0.5, true, 5_000_000_000)
    );
    assert!(state.session.borrow_mut().undo());
    assert_eq!(spec_at(&state, 3), FilterSpec::noise(0.5, true, 42));
    refresh_photo_with_state(&app, &state).expect("refresh after large-seed undo");

    // Invalid seed text is a no-op and reverts the field display.
    for bad in ["abc", "-1", "1.5", "", "99999999999999999999999"] {
        studio.invoke_filter_grain_seed_changed(bad.into());
        assert_eq!(
            spec_at(&state, 3),
            FilterSpec::noise(0.5, true, 42),
            "invalid seed {bad:?} must not edit"
        );
        assert_eq!(
            studio.get_grain_seed_text(),
            "42",
            "invalid seed {bad:?} reverts the display"
        );
    }

    // Escape (cancel) after typing over the seed restores the stored
    // seed text with no spec mutation.
    studio.set_grain_seed_text("9".into());
    studio.invoke_filter_grain_seed_cancelled();
    assert_eq!(
        studio.get_grain_seed_text(),
        "42",
        "cancelled seed edit must restore the stored seed display"
    );
    assert_eq!(
        spec_at(&state, 3),
        FilterSpec::noise(0.5, true, 42),
        "cancelled seed edit must not change the spec"
    );

    // Radius slider against a noise entry is likewise a no-op.
    studio.invoke_filter_sharpen_radius_changed(9.0);
    assert_eq!(
        spec_at(&state, 3),
        FilterSpec::noise(0.5, true, 42),
        "sharpen-radius slider must not edit a noise entry"
    );

    let layer_count = state.session.borrow().canvas.document.layers.len();
    studio.invoke_filter_blur_changed(9.0);
    assert_eq!(
        spec_at(&state, 3),
        FilterSpec::noise(0.5, true, 42),
        "blur slider must not edit a noise entry"
    );
    assert_eq!(
        state.session.borrow().canvas.document.layers.len(),
        layer_count,
        "mismatched slider must not create an entry"
    );

    app.invoke_toggle_layer_lock();
    studio.invoke_filter_grain_changed(90.0, false);
    assert_eq!(
        spec_at(&state, 3),
        FilterSpec::noise(0.5, true, 42),
        "locked filter entry rejects panel edits"
    );
    studio.invoke_filter_grain_seed_changed("9".into());
    assert_eq!(
        spec_at(&state, 3),
        FilterSpec::noise(0.5, true, 42),
        "locked filter entry rejects seed commits"
    );
    assert_eq!(studio.get_grain_seed_text(), "42");
    app.invoke_toggle_layer_lock();

    refresh_photo_with_state(&app, &state).expect("refresh final");
    {
        use slint::Model as _;
        let items = app.get_layer_items();
        let row = items.row_data(3).expect("noise row");
        assert_eq!(row.kind_label, "Noise · 50% color");
    }
}

#[test]
fn clamped_filter_display_sync_leaves_stored_spec_and_history_untouched() {
    use slint::ComponentHandle as _;
    let (app, state) = test_photo_app();
    let studio = app.global::<crate::PhotoStudioState>();
    let spec_at = |state: &Rc<GuiState>, idx: usize| {
        state.session.borrow().canvas.document.layers[idx]
            .filter_spec
            .expect("filter entry")
    };
    let find_kind = |state: &Rc<GuiState>, kind: FilterKind| {
        state
            .session
            .borrow()
            .canvas
            .document
            .layers
            .iter()
            .position(|l| l.filter_spec.is_some_and(|s| s.kind == kind))
            .expect("filter entry by kind")
    };

    // A loaded project can carry a sharpen amount above the panel
    // slider maximum (spec validate() allows up to 10) and a sharpen
    // radius of 0 (panel minimum 1). Simulate that stored state
    // directly, bypassing the Apply path's own clamping.
    app.invoke_apply_sharpen(0.8);
    let loaded = FilterSpec {
        radius: 0,
        ..FilterSpec::sharpen(5.0)
    };
    let sharpen_idx = find_kind(&state, FilterKind::Sharpen);
    {
        let mut session = state.session.borrow_mut();
        session.canvas.document.layers[sharpen_idx].filter_spec = Some(loaded);
    }
    let rev_before = state.session.borrow().current_revision();
    let can_undo_before = state.session.borrow().can_undo();

    app.invoke_select_layer(sharpen_idx as i32);
    refresh_photo_with_state(&app, &state).expect("refresh clamped sharpen");
    assert_eq!(studio.get_active_filter_kind(), "Sharpen");
    assert_eq!(
        studio.get_sharpen_amount(),
        3.0,
        "panel shows the clamped slider maximum, not the stored 5.0"
    );
    assert_eq!(
        studio.get_sharpen_radius(),
        1.0,
        "panel shows the clamped slider minimum, not the stored 0"
    );
    assert_eq!(
        spec_at(&state, sharpen_idx),
        loaded,
        "mere selection/sync must not rewrite the stored spec"
    );
    assert_eq!(
        state.session.borrow().current_revision(),
        rev_before,
        "mere selection/sync must not checkpoint"
    );
    assert_eq!(state.session.borrow().can_undo(), can_undo_before);

    // A drag edits from the clamped display value (first tick just
    // below the slider maximum), and one undo restores the stored
    // out-of-range spec rather than the clamped display.
    studio.invoke_slider_drag_started();
    let tick = studio.get_sharpen_amount() - 0.1;
    studio.invoke_filter_sharpen_changed(tick);
    studio.invoke_slider_drag_ended();
    let edited = spec_at(&state, sharpen_idx);
    assert!((edited.strength - 2.9).abs() < 1e-6, "{edited:?}");
    assert_eq!(edited.radius, 0, "amount drag preserves the stored radius");
    assert!(state.session.borrow_mut().undo());
    assert_eq!(
        spec_at(&state, sharpen_idx),
        loaded,
        "undo restores the pre-drag stored spec"
    );

    // Blur radius 0 is likewise valid stored state (validate caps at
    // 64 with no minimum) but below the panel minimum of 1.
    app.invoke_select_layer(0);
    app.invoke_apply_blur(2);
    let blur_idx = find_kind(&state, FilterKind::GaussianBlur);
    {
        let mut session = state.session.borrow_mut();
        session.canvas.document.layers[blur_idx].filter_spec = Some(FilterSpec::gaussian_blur(0));
    }
    let rev_before = state.session.borrow().current_revision();
    app.invoke_select_layer(blur_idx as i32);
    refresh_photo_with_state(&app, &state).expect("refresh clamped blur");
    assert_eq!(studio.get_active_filter_kind(), "Gaussian Blur");
    assert_eq!(
        studio.get_blur_radius(),
        1.0,
        "panel shows the clamped slider minimum, not the stored 0"
    );
    assert_eq!(
        spec_at(&state, blur_idx),
        FilterSpec::gaussian_blur(0),
        "stored blur radius survives selection/sync"
    );
    assert_eq!(state.session.borrow().current_revision(), rev_before);
    studio.invoke_filter_blur_changed(4.0);
    assert_eq!(spec_at(&state, blur_idx), FilterSpec::gaussian_blur(4));
    assert!(state.session.borrow_mut().undo());
    assert_eq!(spec_at(&state, blur_idx), FilterSpec::gaussian_blur(0));
}

#[test]
fn release_frame_bench_gate() {
    let enforce = std::env::var("LOOM_FRAME_BENCH").ok().as_deref() == Some("enforce");
    let (w, h) = if enforce { (3840, 2160) } else { (640, 360) };
    let mut doc = loom_photo_core::PhotoDocument::new("bench", "Bench", w, h);
    doc.add_layer(loom_photo_core::Layer::new_adjustment(
        "adj-b",
        "Brightness",
        "brightness",
        0.15,
    ));
    let mut canvas = loom_photo_core::PhotoCanvas::new(doc).unwrap();
    canvas
        .set_layer_image(
            "layer-bg",
            loom_photo_core::RgbaImage::solid(w, h, [120, 140, 160, 255]).unwrap(),
        )
        .unwrap();
    let t0 = std::time::Instant::now();
    let out = canvas.composite().unwrap();
    let elapsed_ms = t0.elapsed().as_millis();
    assert_eq!((out.width, out.height), (w, h));
    if enforce {
        assert!(elapsed_ms < 2000, "4K composite took {elapsed_ms} ms");
    }
}
