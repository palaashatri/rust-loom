include!(concat!(env!("OUT_DIR"), "/font_picker_probe.rs"));

use slint::platform::{Key, WindowEvent};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

fn click(window: &FontPickerProbeWindow, x: f32, y: f32) {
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

fn press(window: &FontPickerProbeWindow, key: Key) {
    let text = SharedString::from(key);
    window
        .window()
        .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
    window
        .window()
        .dispatch_event(WindowEvent::KeyReleased { text });
}

fn press_text(window: &FontPickerProbeWindow, text: &str) {
    let text = SharedString::from(text);
    window
        .window()
        .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
    window
        .window()
        .dispatch_event(WindowEvent::KeyReleased { text });
}

fn line(
    index: i32,
    value: &str,
    label: &str,
    tag: &str,
    tag_alert: bool,
    family: &str,
    heading: bool,
) -> LoomFontLine {
    LoomFontLine {
        index,
        value: value.into(),
        label: label.into(),
        tag: tag.into(),
        tag_alert,
        family: family.into(),
        heading,
        next_line: -1,
        prev_line: -1,
    }
}

/// Fills `next_line`/`prev_line` the way a host does: the nearest non-heading
/// line after and before each line, or -1.
fn with_neighbours(mut lines: Vec<LoomFontLine>) -> Vec<LoomFontLine> {
    let mut next = -1;
    for (at, line) in lines.iter_mut().enumerate().rev() {
        line.next_line = next;
        if !line.heading {
            next = at as i32;
        }
    }
    let mut prev = -1;
    for (at, line) in lines.iter_mut().enumerate() {
        line.prev_line = prev;
        if !line.heading {
            prev = at as i32;
        }
    }
    lines
}

#[test]
fn font_picker_opens_navigates_selects_and_dismisses_via_keyboard_and_pointer() {
    loom_test_support::capture::set_platform();
    let window = FontPickerProbeWindow::new().expect("create font picker probe");
    Theme::get(&window).set_active_theme("light".into());

    let closed = loom_test_support::capture::snapshot_component(&window, 360.0, 360.0, 1.0)
        .expect("render closed font picker");
    assert!(!window.get_open());

    // Click trigger to focus and open popup.
    let trigger =
        i_slint_backend_testing::ElementHandle::find_by_accessible_label(&window, "Font family")
            .next()
            .expect("Font family combobox exists");
    let pos = trigger.absolute_position();
    let size = trigger.size();
    click(&window, pos.x + size.width * 0.5, pos.y + size.height * 0.5);
    assert!(
        window.get_open(),
        "clicking trigger opens font picker (pos={pos:?}, size={size:?})"
    );
    let opened = loom_test_support::capture::snapshot_component(&window, 360.0, 360.0, 1.0)
        .expect("render open font picker");
    assert_ne!(closed, opened, "opening font picker changes rendered frame");

    // Navigate down twice (0 -> 2: Georgia), then up once (2 -> 1: SF Pro Text), then Enter.
    press(&window, Key::DownArrow);
    press(&window, Key::DownArrow);
    assert_eq!(window.get_highlighted_index(), 2);
    press(&window, Key::UpArrow);
    assert_eq!(window.get_highlighted_index(), 1);
    press(&window, Key::Return);

    assert!(!window.get_open(), "Enter closes popup after selecting");
    assert_eq!(window.get_selected_font(), "SF Pro Text");
    assert_eq!(window.get_select_count(), 1);

    // Open with DownArrow and dismiss with Escape.
    press(&window, Key::DownArrow);
    assert!(window.get_open(), "DownArrow opens closed font picker");
    press(&window, Key::Escape);
    assert!(!window.get_open(), "Escape closes font picker");
    assert_eq!(window.get_cancel_count(), 1);

    // Verify combobox accessible label exists and RTL renders cleanly.
    let combobox =
        i_slint_backend_testing::ElementHandle::find_by_accessible_label(&window, "Font family")
            .next()
            .expect("Font family combobox is accessible");
    assert_eq!(combobox.accessible_value().as_deref(), Some("SF Pro Text"));

    window.set_open(true);
    let ltr_opened_after =
        loom_test_support::capture::snapshot_component(&window, 360.0, 360.0, 1.0)
            .expect("render LTR open font picker after selection");
    Theme::get(&window).set_rtl(true);
    let rtl_opened = loom_test_support::capture::snapshot_component(&window, 360.0, 360.0, 1.0)
        .expect("render RTL open font picker");
    assert_ne!(
        ltr_opened_after, rtl_opened,
        "RTL mode mirrors font picker rendering"
    );

    window.set_open(true);
    window.set_enabled(false);
    let _ = loom_test_support::capture::snapshot_component(&window, 360.0, 360.0, 1.0)
        .expect("render disabled font picker");
    assert!(!window.get_open(), "disabling closes open font picker");
}

#[test]
fn font_picker_rich_lines_skip_headings_and_support_external_and_floating_modes() {
    loom_test_support::capture::set_platform();
    let window = FontPickerProbeWindow::new().expect("create rich font picker probe");
    Theme::get(&window).set_active_theme("light".into());

    window.set_rich_lines(true);
    window.set_lines(ModelRc::new(VecModel::from(with_neighbours(vec![
        line(-1, "", "Recently used", "", false, "", true),
        line(0, "Inter", "Inter", "", false, "Inter", false),
        line(1, "Georgia", "Georgia", "In use", false, "Georgia", false),
        line(-1, "", "All fonts", "", false, "", true),
        line(2, "Menlo", "Menlo", "Not installed", true, "Inter", false),
    ]))));
    window.set_type_ahead_enabled(true);

    // Focus the closed field (click opens, Escape closes back onto it).
    let field =
        i_slint_backend_testing::ElementHandle::find_by_accessible_label(&window, "Font family")
            .next()
            .expect("Font family combobox exists");
    let pos = field.absolute_position();
    let size = field.size();
    click(&window, pos.x + size.width * 0.5, pos.y + size.height * 0.5);
    assert!(window.get_open(), "click opens the rich picker");
    assert_eq!(
        window.get_highlighted_line(),
        1,
        "open resolves font index 0 to its line past the heading"
    );
    press(&window, Key::Escape);
    assert!(!window.get_open(), "Escape closes back to the field");

    // Backspace is not printable type-ahead: it must not open or seed.
    press(&window, Key::Backspace);
    assert!(!window.get_open(), "Backspace does not start type-ahead");
    assert_eq!(window.get_type_ahead_count(), 0);

    // A printable key on the closed field opens it filtered by that key.
    press_text(&window, "g");
    assert!(window.get_open(), "type-ahead opens the closed picker");
    assert_eq!(window.get_last_search().as_str(), "g");
    assert_eq!(window.get_type_ahead_count(), 1);
    assert_eq!(window.get_last_type_ahead().as_str(), "g");
    assert_eq!(
        window.get_highlighted_index(),
        0,
        "first font is highlighted"
    );
    assert_eq!(window.get_highlighted_line(), 1, "after the heading line");

    // Down moves font to font, skipping the "All fonts" heading line.
    press(&window, Key::DownArrow);
    assert_eq!(window.get_highlighted_index(), 1);
    assert_eq!(window.get_highlighted_line(), 2);
    press(&window, Key::DownArrow);
    assert_eq!(window.get_highlighted_index(), 2, "heading skipped");
    assert_eq!(window.get_highlighted_line(), 4);
    press(&window, Key::UpArrow);
    assert_eq!(window.get_highlighted_index(), 1);
    assert_eq!(window.get_highlighted_line(), 2);

    // Open rendering shows headings, tags and the footer; Enter picks by value.
    window.set_match_count(3);
    window.set_loading(true);
    let rich_open = loom_test_support::capture::snapshot_component(&window, 360.0, 360.0, 1.0)
        .expect("render rich open font picker");
    window.set_loading(false);
    window.set_match_count(-1);
    let plain_open = loom_test_support::capture::snapshot_component(&window, 360.0, 360.0, 1.0)
        .expect("render rich open font picker without footer");
    assert_ne!(
        rich_open, plain_open,
        "loading/count footer changes the list"
    );

    press(&window, Key::Return);
    assert!(
        !window.get_open(),
        "Enter closes after picking in rich mode"
    );
    assert_eq!(window.get_selected_font().as_str(), "Georgia");
    assert_eq!(window.get_select_count(), 1);

    // Mixed display with an alert note reaches the combobox accessible value.
    window.set_display_text("Mixed".into());
    window.set_mixed(true);
    window.set_selected_note("Not installed".into());
    window.set_selected_note_alert(true);
    let combobox =
        i_slint_backend_testing::ElementHandle::find_by_accessible_label(&window, "Font family")
            .next()
            .expect("Font family combobox is accessible");
    assert_eq!(
        combobox.accessible_value().as_deref(),
        Some("Mixed, Not installed")
    );
    let mixed_frame = loom_test_support::capture::snapshot_component(&window, 360.0, 360.0, 1.0)
        .expect("render mixed font picker field");
    window.set_display_text(SharedString::new());
    window.set_mixed(false);
    window.set_selected_note(SharedString::new());
    window.set_selected_note_alert(false);
    let plain_frame = loom_test_support::capture::snapshot_component(&window, 360.0, 360.0, 1.0)
        .expect("render plain font picker field");
    assert_ne!(
        mixed_frame, plain_frame,
        "mixed/note display changes the field"
    );

    // External control: the picker emits requests and mutates nothing itself.
    window.set_external_control(true);
    window.set_open(false);
    window.set_highlighted_index(1);
    let trigger =
        i_slint_backend_testing::ElementHandle::find_by_accessible_label(&window, "Font family")
            .next()
            .expect("Font family combobox exists");
    let pos = trigger.absolute_position();
    let size = trigger.size();
    click(&window, pos.x + size.width * 0.5, pos.y + size.height * 0.5);
    assert_eq!(window.get_open_request_count(), 1, "click requests opening");
    assert!(!window.get_open(), "external picker does not open itself");

    window.set_open(true);
    press(&window, Key::DownArrow);
    assert_eq!(window.get_move_count(), 1);
    assert_eq!(window.get_last_move(), 1);
    assert_eq!(window.get_highlighted_index(), 1, "host owns the highlight");
    press(&window, Key::Return);
    assert_eq!(window.get_choose_count(), 1);
    assert_eq!(window.get_last_choose(), 1);
    assert!(window.get_open(), "external picker does not close itself");

    // Disabling hides the popup but must not overwrite host-owned open.
    window.set_enabled(false);
    assert!(
        window.get_open(),
        "external host keeps open state on disable"
    );
    window.set_enabled(true);
    window.set_open(false);

    // Floating mode anchors the popup at the supplied window-relative Y.
    window.set_external_control(false);
    window.set_open(true);
    let inline = loom_test_support::capture::snapshot_component(&window, 360.0, 360.0, 1.0)
        .expect("render inline font picker");
    window.set_floating_popup(true);
    window.set_anchor_y(160.0);
    let floating = loom_test_support::capture::snapshot_component(&window, 360.0, 360.0, 1.0)
        .expect("render floating font picker");
    window.set_anchor_y(40.0);
    let floating_low = loom_test_support::capture::snapshot_component(&window, 360.0, 360.0, 1.0)
        .expect("render floating font picker at lower anchor");
    assert_ne!(
        floating, floating_low,
        "changing the supplied anchor moves the floating popup"
    );
    window.set_anchor_y(160.0);
    window.set_floating_popup(false);
    let inline_after = loom_test_support::capture::snapshot_component(&window, 360.0, 360.0, 1.0)
        .expect("render inline font picker again");
    assert_ne!(inline, floating, "floating anchor moves the popup");
    assert_eq!(
        inline, inline_after,
        "inline placement is anchor-independent"
    );
}
