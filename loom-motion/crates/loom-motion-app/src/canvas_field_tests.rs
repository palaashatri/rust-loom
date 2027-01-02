//! Slint-level regression tests for the inspector numeric fields and the stage
//! selection overlay. They drive the real components through the testing
//! backend: keys go through the window, geometry comes from rendered elements.

use super::*;
use i_slint_backend_testing::ElementHandle;
use slint::platform::{Key, WindowEvent};

fn test_app() -> MotionApp {
    set_platform();
    let app = MotionApp::new().expect("create MotionApp");
    app.window().set_size(PhysicalSize::new(1280, 800));
    render(&app);
    app
}

fn render(app: &MotionApp) {
    let _ = snapshot_component(app, 1280.0, 800.0, 1.0).expect("render MotionApp");
}

/// Finish outline and selection animations before reading geometry.
fn settle(app: &MotionApp) {
    loom_test_support::capture::advance_time(std::time::Duration::from_secs(1));
    render(app);
}

fn press(app: &MotionApp, key: Key) {
    app.window()
        .dispatch_event(WindowEvent::KeyPressed { text: key.into() });
    app.window()
        .dispatch_event(WindowEvent::KeyReleased { text: key.into() });
    slint::platform::update_timers_and_animations();
}

fn type_text(app: &MotionApp, text: &str) {
    for ch in text.chars() {
        let text: SharedString = ch.to_string().into();
        app.window()
            .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
        app.window()
            .dispatch_event(WindowEvent::KeyReleased { text });
    }
    slint::platform::update_timers_and_animations();
}

/// The text input of the inspector row with this spoken name.
fn numeric_input(app: &MotionApp, name: &str) -> ElementHandle {
    ElementHandle::find_by_accessible_label(app, name)
        .find(|element| element.type_name().as_deref() == Some("TextInput"))
        .unwrap_or_else(|| panic!("text input for {name:?}"))
}

fn focus_and_select_all(app: &MotionApp, field: &ElementHandle) {
    field.invoke_accessible_default_action();
    for _ in 0..16 {
        press(app, Key::Backspace);
    }
}

#[test]
fn explicit_edit_matching_the_rounded_display_commits_the_typed_value() {
    let app = test_app();
    // Host value keeps full precision; the field displays "12.35".
    app.set_pos_x(12.346);
    render(&app);
    let field = numeric_input(&app, "X Position");
    focus_and_select_all(&app, &field);
    type_text(&app, "12.35");
    press(&app, Key::Return);
    assert_eq!(
        app.get_pos_x(),
        12.35,
        "an explicit edit equal to the displayed text must commit"
    );
}

#[test]
fn untouched_field_on_enter_keeps_the_full_precision_host_value() {
    let app = test_app();
    app.set_pos_x(12.346);
    render(&app);
    let field = numeric_input(&app, "X Position");
    field.invoke_accessible_default_action();
    press(&app, Key::Return);
    assert_eq!(
        app.get_pos_x(),
        12.346,
        "Enter without an edit is not a commit"
    );
}

#[test]
fn escape_clears_the_edit_so_a_later_enter_does_not_commit_the_old_draft() {
    let app = test_app();
    app.set_pos_x(12.346);
    render(&app);
    let field = numeric_input(&app, "X Position");
    focus_and_select_all(&app, &field);
    type_text(&app, "12.35");
    press(&app, Key::Escape);
    press(&app, Key::Return);
    assert_eq!(
        app.get_pos_x(),
        12.346,
        "a cancelled draft must not commit on a later untouched Enter"
    );
}

#[test]
fn selection_outline_is_not_clamped_inside_the_stage_and_offstage_selection_is_indicated() {
    let app = test_app();
    app.set_layer_labels(ModelRc::new(VecModel::from(vec![SharedString::from(
        "Shape",
    )])));
    app.set_layer_types(ModelRc::new(VecModel::from(vec![SharedString::from(
        "VectorShape",
    )])));
    app.set_layer_visible(ModelRc::new(VecModel::from(vec![true])));
    app.set_active_layer_index(0);

    // The artwork centre sits on the stage's left edge, so half of its outline is still on stage.
    app.set_pos_x(0.0);
    settle(&app);
    let stage = ElementHandle::find_by_element_id(&app, "MotionStage::stage")
        .next()
        .expect("stage element");
    let outline = ElementHandle::find_by_element_id(&app, "MotionStage::selected-object")
        .next()
        .expect("selection outline element");
    assert!(
        outline.absolute_position().x < stage.absolute_position().x,
        "the outline follows the artwork past the stage edge instead of being pinned inside it \
         (outline x {}, stage x {})",
        outline.absolute_position().x,
        stage.absolute_position().x
    );
    assert!(
        ElementHandle::find_by_element_id(&app, "MotionStage::selection-offstage-indicator")
            .next()
            .is_none(),
        "a partly visible selection needs no offstage indicator"
    );

    // Wholly outside the stage the stage clips the outline away, so a pill marks the selection.
    app.set_pos_x(-400.0);
    settle(&app);
    assert!(
        ElementHandle::find_by_element_id(&app, "MotionStage::selection-offstage-indicator")
            .next()
            .is_some(),
        "an offstage selection shows an indicator because its outline is clipped"
    );

    app.set_pos_x(960.0);
    settle(&app);
    assert!(
        ElementHandle::find_by_element_id(&app, "MotionStage::selection-offstage-indicator")
            .next()
            .is_none(),
        "an onstage selection shows no offstage indicator"
    );
}

/// Writes the offstage selection to the directory named by
/// `LOOM_MOTION_SHOT_DIR`; run with `--ignored` to look at it.
#[test]
#[ignore = "manual screenshot: set LOOM_MOTION_SHOT_DIR and run with --ignored"]
fn offstage_selection_screenshot() {
    let dir = std::env::var("LOOM_MOTION_SHOT_DIR").expect("LOOM_MOTION_SHOT_DIR");
    let app = test_app();
    app.set_layer_labels(ModelRc::new(VecModel::from(vec![SharedString::from(
        "Shape",
    )])));
    app.set_layer_types(ModelRc::new(VecModel::from(vec![SharedString::from(
        "VectorShape",
    )])));
    app.set_layer_visible(ModelRc::new(VecModel::from(vec![true])));
    app.set_active_layer_index(0);
    app.set_pos_x(-400.0);
    let image = snapshot_component(&app, 1280.0, 800.0, 1.0).expect("render offstage selection");
    image
        .save(std::path::Path::new(&dir).join("offstage-selection.png"))
        .expect("write screenshot");
}

/// Types a value into the inspector row with this spoken name and presses Enter.
fn commit_typed(app: &MotionApp, name: &str, text: &str) {
    let field = numeric_input(app, name);
    focus_and_select_all(app, &field);
    type_text(app, text);
    press(app, Key::Return);
}

/// A production-wired controller over one motion layer. The layer keys x at
/// `x` and y at zero, spans `start..start + 2` seconds and is the active layer.
fn controlled_app(width: u32, height: u32, start: f32, x: f32) -> (MotionApp, Rc<GuiState>) {
    let app = test_app();
    let mut document = CompositionDocument::new("comp", "Comp");
    document.width = width;
    document.height = height;
    let mut layer = MotionLayer::new("layer", "Shape", "VectorShape");
    layer.start_time = start;
    layer.duration = 2.0;
    layer.add_keyframe("x", 0.0, x);
    layer.add_keyframe("y", 0.0, 0.0);
    document.add_layer(layer);
    document.active_layer_index = 0;
    let state = Rc::new(crate::desktop_tests::test_state());
    *state.saved.borrow_mut() = document.clone();
    *state.clock.borrow_mut() = clock_for_document(&document);
    *state.current.borrow_mut() = document;
    wire_transform_edits(&app, &state);
    refresh_motion(&app, &state);
    settle(&app);
    (app, state)
}

/// The x position the document samples for the active layer at frame zero.
fn document_x(state: &GuiState) -> f32 {
    state.current.borrow().layers[0].sample(0.0).x
}

#[test]
fn typed_transform_commit_writes_the_document_and_undo_restores_it() {
    let (app, state) = controlled_app(1920, 1080, 0.0, 100.0);
    commit_typed(&app, "X Position", "300");
    assert_eq!(document_x(&state), 300.0, "Enter commits the typed value");
    assert_eq!(
        app.get_pos_x(),
        300.0,
        "the field shows the committed value"
    );

    let mut restored = state.current.borrow().clone();
    assert!(state.history.borrow_mut().undo(&mut restored));
    assert_eq!(
        restored.layers[0].sample(0.0).x,
        100.0,
        "undo restores the value before the typed commit"
    );
}

#[test]
fn each_typed_transform_commit_is_its_own_undo_step() {
    let (app, state) = controlled_app(1920, 1080, 0.0, 100.0);
    commit_typed(&app, "X Position", "300");
    commit_typed(&app, "X Position", "200");
    assert_eq!(document_x(&state), 200.0);
    assert_eq!(
        state.history.borrow().undo.len(),
        2,
        "two typed commits on the same property are two undo steps"
    );

    let mut current = state.current.borrow().clone();
    assert!(state.history.borrow_mut().undo(&mut current));
    assert_eq!(
        current.layers[0].sample(0.0).x,
        300.0,
        "one undo returns to the value before the second commit only"
    );
}

#[test]
fn escape_cancels_a_typed_transform_without_touching_the_document() {
    let (app, state) = controlled_app(1920, 1080, 0.0, 100.0);
    let field = numeric_input(&app, "X Position");
    focus_and_select_all(&app, &field);
    type_text(&app, "300");
    press(&app, Key::Escape);
    press(&app, Key::Return);
    assert_eq!(app.get_pos_x(), 100.0, "Escape restores the host value");
    assert_eq!(document_x(&state), 100.0);
    assert!(
        state.history.borrow().undo.is_empty(),
        "a cancelled draft creates no undo step"
    );
}

#[test]
fn invalid_typed_transform_is_rejected_without_changing_the_value() {
    let (app, state) = controlled_app(1920, 1080, 0.0, 100.0);
    commit_typed(&app, "X Position", "12px");
    assert_eq!(app.get_pos_x(), 100.0, "non-numeric text is not a value");
    assert_eq!(document_x(&state), 100.0);
    assert!(state.history.borrow().undo.is_empty());
}

#[test]
fn typed_transform_outside_the_layer_interval_shows_the_document_value_again() {
    // The layer starts at 2 s and the playhead is at frame zero, so the
    // document rejects the edit. The field must not keep the rejected text.
    let (app, state) = controlled_app(1920, 1080, 2.0, 100.0);
    let before = app.get_pos_x();
    let saved = state.saved.borrow().clone();
    commit_typed(&app, "X Position", "300");
    assert_eq!(*state.current.borrow(), saved, "the document is unchanged");
    assert_eq!(
        app.get_pos_x(),
        before,
        "a rejected typed value is not left in the field"
    );
    assert!(state.history.borrow().undo.is_empty());
}

#[test]
fn typed_position_ranges_follow_the_composition_size() {
    let (app, state) = controlled_app(1280, 720, 0.0, 0.0);
    commit_typed(&app, "X Position", "2600");
    assert_eq!(
        document_x(&state),
        2560.0,
        "the X range ends at twice the 1280 px composition width"
    );
    commit_typed(&app, "Y Position", "-800");
    assert_eq!(
        state.current.borrow().layers[0].sample(0.0).y,
        -720.0,
        "the Y range starts at minus the 720 px composition height"
    );
}

#[test]
fn typed_position_allows_off_canvas_values_inside_the_range() {
    let (app, state) = controlled_app(1280, 720, 0.0, 0.0);
    commit_typed(&app, "X Position", "-1000");
    assert_eq!(document_x(&state), -1000.0);
    assert_eq!(app.get_pos_x(), -1000.0);
}

/// Scrolls the inspector until the row with this spoken name is on screen.
fn reveal(app: &MotionApp, name: &str) {
    for _ in 0..40 {
        if ElementHandle::find_by_accessible_label(app, name)
            .any(|element| element.type_name().as_deref() == Some("TextInput"))
        {
            return;
        }
        app.window().dispatch_event(WindowEvent::PointerScrolled {
            position: slint::LogicalPosition::new(1100.0, 400.0),
            delta_x: 0.0,
            delta_y: -80.0,
        });
        settle(app);
    }
}

/// Two typed values on one emitter or timing row are two undo steps, the same
/// as on the transform rows.
#[test]
fn each_typed_emitter_and_time_remap_commit_is_its_own_undo_step() {
    let (app, state) = controlled_app(1920, 1080, 0.0, 100.0);
    crate::procedural_controls::wire_procedural_callbacks(&app, &state);
    {
        let mut document = state.current.borrow_mut();
        document.layers[0].emitter.enabled = true;
        document.layers[0].time_remap.enabled = true;
    }
    refresh_motion(&app, &state);
    settle(&app);

    reveal(&app, "Emitter birth rate");
    commit_typed(&app, "Emitter birth rate", "100");
    commit_typed(&app, "Emitter birth rate", "200");
    assert_eq!(state.current.borrow().layers[0].emitter.birth_rate, 200.0);
    assert_eq!(state.history.borrow().undo.len(), 2, "emitter commits");

    app.set_inspector_tab(1);
    settle(&app);
    reveal(&app, "Time remap offset");
    commit_typed(&app, "Time remap offset", "0.25");
    commit_typed(&app, "Time remap offset", "0.5");
    assert_eq!(state.current.borrow().layers[0].time_remap.offset_secs, 0.5);
    assert_eq!(state.history.borrow().undo.len(), 4, "timing commits");
}
