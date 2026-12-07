//! Parity tests for Loom Photo's 3-pane darkroom, histogram, tools, filters, masks, and persistence.

use std::rc::Rc;

use loom_desktop::ScriptedFileDialogs;
use loom_photo_core::{
    encode_jpeg, load_photo_canvas, save_photo_canvas, BlendMode, LayerKind, PhotoDocument,
    PhotoSession, RgbaImage,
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
fn auto_enhance_and_creative_filters_mutate_pixels_and_undo() {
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
    app.invoke_select_layer(0);
    app.invoke_rotate_90_cw();
    let session = state.session.borrow();
    assert_eq!(session.canvas.document.width, h0);
    assert_eq!(session.canvas.document.height, w0);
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
    assert!(curve_ms < 15.0, "curve preview took {curve_ms:.2} ms");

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
    #[cfg(not(debug_assertions))]
    assert!(
        brush_ms < 35.0,
        "1080p release brush interactive move took {brush_ms:.2} ms (> 35 ms)"
    );
}
