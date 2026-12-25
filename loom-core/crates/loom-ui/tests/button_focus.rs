include!(concat!(env!("OUT_DIR"), "/button_focus_probe.rs"));

use i_slint_backend_testing::ElementHandle;
use slint::platform::WindowEvent;
use slint::{ComponentHandle, Global};

fn click(window: &ButtonFocusProbeWindow, x: f32, y: f32) {
    let position = slint::LogicalPosition::new(x, y);
    window
        .window()
        .dispatch_event(WindowEvent::PointerMoved { position });
    window.window().dispatch_event(WindowEvent::PointerPressed {
        position,
        button: slint::platform::PointerEventButton::Left,
    });
    window
        .window()
        .dispatch_event(WindowEvent::PointerReleased {
            position,
            button: slint::platform::PointerEventButton::Left,
        });
}

#[test]
fn focused_button_ring_is_painted_on_the_control_edge_not_outside_it() {
    loom_test_support::capture::set_platform();
    let window = ButtonFocusProbeWindow::new().expect("create button focus probe");
    Theme::get(&window).set_active_theme("light".into());

    let button = ElementHandle::find_by_accessible_label(&window, "Save")
        .next()
        .expect("Save button exists");
    let origin = button.absolute_position();
    let size = button.size();
    let mid_x = (origin.x + size.width * 0.5) as u32;
    let top = origin.y as u32;

    let unfocused = loom_test_support::capture::snapshot_component(&window, 160.0, 80.0, 1.0)
        .expect("render unfocused button");

    // Pointer press focuses the button (and clicks it).
    click(
        &window,
        origin.x + size.width * 0.5,
        origin.y + size.height * 0.5,
    );
    assert_eq!(window.get_click_count(), 1, "press activates the button");

    let focused = loom_test_support::capture::snapshot_component(&window, 160.0, 80.0, 1.0)
        .expect("render focused button");

    // The outermost row of the control carries the focus ring. A ring drawn
    // outside the control would be clipped by the parent and leave this row
    // unchanged.
    assert_ne!(
        unfocused.get_pixel(mid_x, top),
        focused.get_pixel(mid_x, top),
        "focus ring must paint the control's outermost row"
    );
    // Nothing is painted outside the control's bounds by the focus state.
    assert_eq!(
        unfocused.get_pixel(mid_x, top - 1),
        focused.get_pixel(mid_x, top - 1),
        "focus treatment must not paint outside the control"
    );
}
