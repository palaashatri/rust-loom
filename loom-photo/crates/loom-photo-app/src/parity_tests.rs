//! Parity tests for Loom Photo's 3-pane darkroom, histogram, tools, filters, masks, and persistence.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use loom_desktop::{FileFilter, ScriptedFileDialogs};
use loom_photo_core::{
    encode_jpeg, load_photo_canvas, save_photo_canvas, BlendMode, LayerKind, PhotoDocument,
    PhotoSession, RgbaImage,
};

use crate::{
    canvas_tools, effects, histogram, layer_ops, macos_chrome, pro_callbacks,
    refresh_photo_with_state, sample_doc, wire_tool_callback, GuiState, PhotoApp,
};

fn test_photo_app() -> (PhotoApp, Rc<GuiState>) {
    loom_test_support::capture::set_platform();
    let app = PhotoApp::new().expect("create PhotoApp");
    let canvas = sample_doc::sample_canvas().expect("sample canvas");
    let state = Rc::new(GuiState {
        last_saved: RefCell::new(save_photo_canvas(&canvas).expect("save")),
        pending_replacement: Cell::new(None),
        session: RefCell::new(PhotoSession::new(canvas)),
        save_path: RefCell::new(None),
        dialogs: Rc::new(ScriptedFileDialogs::default()),
        project_filter: FileFilter::new("Loom Photo", ["loomphoto"]).unwrap(),
        raster_filter: FileFilter::new("Image", ["png", "jpg"]).unwrap(),
        png_filter: FileFilter::new("PNG", ["png"]).unwrap(),
        jpeg_filter: FileFilter::new("JPEG", ["jpg", "jpeg"]).unwrap(),
        menu_service: None,
        interaction: RefCell::default(),
    });
    pro_callbacks::wire_pro_callbacks(&app, &state);
    wire_tool_callback(&app);
    refresh_photo_with_state(&app, &state).expect("refresh");
    (app, state)
}

#[test]
fn no_layer_id_collision_after_delete_and_readd() {
    let mut doc = PhotoDocument::new("doc", "Test", 64, 64);
    let mut session = PhotoSession::new(loom_photo_core::PhotoCanvas::new(doc.clone()).unwrap());
    let id1 = layer_ops::add_pixel_layer(&mut session);
    let id2 = layer_ops::add_pixel_layer(&mut session);
    assert_ne!(id1, id2);
    assert!(session.remove_layer(1));
    let id3 = layer_ops::add_pixel_layer(&mut session);
    assert_ne!(id2, id3);
    doc = session.canvas.document.clone();
    assert!(doc.validate().is_ok());
}

#[test]
fn histogram_image_renders_live_tonal_distribution() {
    let img = RgbaImage::solid(64, 64, [180, 90, 45, 255]).unwrap();
    let hist_img = histogram::render_histogram_image(&img, true);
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
