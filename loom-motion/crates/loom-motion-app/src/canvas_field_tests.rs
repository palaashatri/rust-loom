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
