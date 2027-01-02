include!(concat!(env!("OUT_DIR"), "/gpui_primitives_probe.rs"));

use i_slint_backend_testing::ElementHandle;
use slint::platform::{Key, WindowEvent};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

fn press(window: &GpuiPrimitivesProbeWindow, key: Key) {
    let text = SharedString::from(key);
    window
        .window()
        .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
    window
        .window()
        .dispatch_event(WindowEvent::KeyReleased { text });
}

#[test]
fn segmented_control_exposes_the_selected_segment() {
    loom_test_support::capture::set_platform();
    let window = GpuiPrimitivesProbeWindow::new().expect("create probe");
    let _ = loom_test_support::capture::snapshot_component(&window, 640.0, 480.0, 1.0)
        .expect("render probe");

    // The selected segment must report checked; the others must report unchecked.
    let beta = ElementHandle::find_by_accessible_label(&window, "Seg beta")
        .next()
        .expect("selected segment");
    assert_eq!(beta.accessible_checked(), Some(true));
    let alpha = ElementHandle::find_by_accessible_label(&window, "Seg alpha")
        .next()
        .expect("unselected segment");
    assert_eq!(alpha.accessible_checked(), Some(false));
}

#[test]
fn wave_a_and_b_primitives_behave_correctly() {
    loom_test_support::capture::set_platform();
    let window = GpuiPrimitivesProbeWindow::new().expect("create probe");
    let fonts: Vec<SharedString> = (0..350)
        .map(|i| SharedString::from(format!("Font {i:03}")))
        .collect();
    window.set_fonts(ModelRc::new(VecModel::from(fonts)));
    let _ = loom_test_support::capture::snapshot_component(&window, 640.0, 480.0, 1.0)
        .expect("render probe");

    // 1. LoomButton loading blocks activation.
    let loading_btn = ElementHandle::find_by_accessible_label(&window, "Loading")
        .next()
        .expect("Loading button");
    assert_eq!(loading_btn.accessible_enabled(), Some(false));

    // 2. LoomButtonGroup item-clicked fires.
    let italic_btn = ElementHandle::find_by_accessible_label(&window, "Italic")
        .next()
        .expect("Italic button");
    italic_btn.invoke_accessible_default_action();
    assert_eq!(window.get_group_clicked_id(), "italic");

    // 3. LoomSearchField clear button clears value.
    let clear_btn = ElementHandle::find_by_accessible_label(&window, "Clear search")
        .next()
        .expect("Clear search button");
    clear_btn.invoke_accessible_default_action();
    assert_eq!(window.get_search_value(), "");

    // 4. LoomSplitHandle keyboard arrow resize & Home reset + width-committed.
    let splitter = ElementHandle::find_by_accessible_label(&window, "Probe splitter")
        .next()
        .expect("Probe splitter");
    assert_eq!(splitter.accessible_value_minimum(), Some(160.0));
    assert_eq!(splitter.accessible_value_maximum(), Some(360.0));
    let spos = splitter.absolute_position();
    let ssize = splitter.size();
    let sclick =
        slint::LogicalPosition::new(spos.x + ssize.width * 0.5, spos.y + ssize.height * 0.5);
    window
        .window()
        .dispatch_event(WindowEvent::PointerMoved { position: sclick });
    window.window().dispatch_event(WindowEvent::PointerPressed {
        position: sclick,
        button: slint::platform::PointerEventButton::Left,
    });
    window
        .window()
        .dispatch_event(WindowEvent::PointerReleased {
            position: sclick,
            button: slint::platform::PointerEventButton::Left,
        });
    press(&window, Key::RightArrow);
    assert_eq!(window.get_split_width(), 252.0);
    assert_eq!(window.get_split_committed_width(), 252.0);
    press(&window, Key::Home);
    assert_eq!(window.get_split_width(), 240.0);
    assert_eq!(window.get_split_committed_width(), 240.0);

    // 4b. LoomPerfHud starts collapsed at 0px with placeholder strings, then expands when enabled.
    let hud = window.global::<LoomPerfHudState>();
    assert!(!hud.get_enabled());
    assert_eq!(hud.get_fps_text(), "-- fps");
    assert_eq!(hud.get_p95_text(), "p95 -- ms");
    assert_eq!(window.get_perf_hud_width(), 0.0);
    hud.set_enabled(true);
    let _ = loom_test_support::capture::snapshot_component(&window, 640.0, 480.0, 1.0)
        .expect("render enabled hud");
    assert_eq!(window.get_perf_hud_width(), 280.0);
    hud.set_fps_text("59 fps".into());
    hud.set_rss_text("RSS 142 MB".into());
    assert_eq!(hud.get_fps_text(), "59 fps");
    assert_eq!(hud.get_rss_text(), "RSS 142 MB");

    // 5. LoomToastStack dismiss callback.
    let dismiss_btn = ElementHandle::find_by_accessible_label(&window, "Dismiss notification")
        .next()
        .expect("Dismiss notification button");
    dismiss_btn.invoke_accessible_default_action();
    assert_eq!(window.get_dismissed_toast_id(), 42);

    // 6. LoomFontPicker with 350 fonts opens and selects via keyboard.
    let font_combo = ElementHandle::find_by_accessible_label(&window, "Font family")
        .next()
        .expect("Font family combobox");
    let pos = font_combo.absolute_position();
    let size = font_combo.size();
    let click_pos =
        slint::LogicalPosition::new(pos.x + size.width * 0.5, pos.y + size.height * 0.5);
    window.window().dispatch_event(WindowEvent::PointerMoved {
        position: click_pos,
    });
    window.window().dispatch_event(WindowEvent::PointerPressed {
        position: click_pos,
        button: slint::platform::PointerEventButton::Left,
    });
    window
        .window()
        .dispatch_event(WindowEvent::PointerReleased {
            position: click_pos,
            button: slint::platform::PointerEventButton::Left,
        });
    assert!(window.get_font_open());
    press(&window, Key::DownArrow);
    press(&window, Key::Return);
    assert_eq!(window.get_selected_font(), "Font 001");
}
