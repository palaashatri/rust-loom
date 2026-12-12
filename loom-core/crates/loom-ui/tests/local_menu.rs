include!(concat!(env!("OUT_DIR"), "/local_menu_probe.rs"));

use slint::platform::{Key, WindowEvent};
use slint::{ComponentHandle, SharedString};

fn move_pointer(window: &LocalMenuProbeWindow, x: f32, y: f32) {
    window.window().dispatch_event(WindowEvent::PointerMoved {
        position: slint::LogicalPosition::new(x, y),
    });
}

fn click(window: &LocalMenuProbeWindow, x: f32, y: f32) {
    let position = slint::LogicalPosition::new(x, y);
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

fn press(window: &LocalMenuProbeWindow, key: Key) {
    let text = SharedString::from(key);
    window
        .window()
        .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
    window
        .window()
        .dispatch_event(WindowEvent::KeyReleased { text });
}

#[test]
fn local_menu_pointer_hover_switches_and_enter_activates_hovered_item() {
    loom_test_support::capture::set_platform();
    let window = LocalMenuProbeWindow::new().expect("create local menu probe");
    Theme::get(&window).set_active_theme("light".into());

    let closed = loom_test_support::capture::snapshot_component(&window, 520.0, 300.0, 1.0)
        .expect("render closed menu");
    move_pointer(&window, 24.0, 18.0);
    let file_hovered = loom_test_support::capture::snapshot_component(&window, 520.0, 300.0, 1.0)
        .expect("render hovered File menu");
    assert_ne!(closed, file_hovered, "Light menu hover needs visible paint");

    click(&window, 24.0, 18.0);
    assert_eq!(window.get_open_index(), 0);
    let file_open = loom_test_support::capture::snapshot_component(&window, 520.0, 300.0, 1.0)
        .expect("render open File menu");
    assert_ne!(closed, file_open, "opening the menu must change its paint");

    move_pointer(&window, 92.0, 18.0);
    assert_eq!(
        window.get_open_index(),
        1,
        "hover switches to Edit while open"
    );
    let edit_open = loom_test_support::capture::snapshot_component(&window, 520.0, 300.0, 1.0)
        .expect("render open Edit menu");
    assert_ne!(
        file_open, edit_open,
        "top-level switching must repaint the popup"
    );

    let paste = i_slint_backend_testing::ElementHandle::find_by_accessible_label(&window, "Paste")
        .next()
        .expect("Paste menu item is accessible");
    let paste_position = paste.absolute_position();
    let paste_size = paste.size();
    move_pointer(
        &window,
        paste_position.x + paste_size.width / 2.0,
        paste_position.y + paste_size.height / 2.0,
    );
    assert_eq!(
        window.get_selected_index(),
        1,
        "pointer hover selects Paste at {paste_position:?} {paste_size:?}"
    );
    assert_eq!(window.get_pointer_selection_sync_count(), 1);
    let row_hovered = loom_test_support::capture::snapshot_component(&window, 520.0, 300.0, 1.0)
        .expect("render hovered Paste row");
    assert_ne!(
        edit_open, row_hovered,
        "Light popup hover needs visible paint"
    );

    press(&window, Key::Return);
    assert_eq!(window.get_activated_command(), "edit.paste");
    assert_eq!(window.get_open_index(), -1);
}

fn bar_button(window: &LocalMenuAlignProbeWindow, label: &str) -> (f32, f32, f32) {
    let element = i_slint_backend_testing::ElementHandle::find_by_accessible_label(window, label)
        .find(|e| {
            e.accessible_role() == Some(i_slint_backend_testing::AccessibleRole::Button)
                && e.absolute_position().y < 36.0
        })
        .unwrap_or_else(|| panic!("menu bar button {label:?}"));
    let p = element.absolute_position();
    let s = element.size();
    (p.x, p.y, s.width)
}

fn popup_item_x(window: &LocalMenuAlignProbeWindow, label: &str) -> (f32, f32) {
    let element = i_slint_backend_testing::ElementHandle::find_by_accessible_label(window, label)
        .find(|e| e.accessible_role() == Some(i_slint_backend_testing::AccessibleRole::ListItem))
        .unwrap_or_else(|| panic!("popup item {label:?}"));
    let p = element.absolute_position();
    (p.x, element.size().width)
}

/// The menu buttons size to their label text with one fixed gap, and the
/// popup opens under the open menu's own button, mirrored in RTL (#111).
#[test]
fn content_sized_menu_labels_align_the_popup_in_both_directions() {
    loom_test_support::capture::set_platform();
    let window = LocalMenuAlignProbeWindow::new().expect("create local menu align probe");
    Theme::get(&window).set_active_theme("light".into());

    for rtl in [false, true] {
        Theme::get(&window).set_rtl(rtl);
        let _ = loom_test_support::capture::snapshot_component(&window, 520.0, 300.0, 1.0)
            .expect("render align probe");
        let (file_x, _, file_w) = bar_button(&window, "File");
        let (organize_x, _, organize_w) = bar_button(&window, "Organize");
        let (help_x, _, help_w) = bar_button(&window, "Help");

        assert!(
            organize_w > file_w + 15.0,
            "rtl={rtl}: Organize ({organize_w}) sizes to its text, wider than File ({file_w})"
        );
        assert!(
            file_w < 76.0,
            "rtl={rtl}: File ({file_w}) is content-sized, not the old 76px pitch"
        );
        // One fixed gap: the layout spacing between neighbouring buttons is
        // the same everywhere (zero; the visible gap is button padding).
        let (left, mid, right) = if rtl {
            (help_x, organize_x, file_x)
        } else {
            (file_x, organize_x, help_x)
        };
        let gap1 = mid - (left + if rtl { help_w } else { file_w });
        let gap2 = right - (mid + organize_w);
        assert!(
            gap1.abs() < 0.5 && gap2.abs() < 0.5,
            "rtl={rtl}: uniform gaps, got {gap1} and {gap2}"
        );

        let mut diffs = Vec::new();
        for (index, label, item) in [
            (0, "File", "Open"),
            (1, "Organize", "Paste"),
            (2, "Help", "About"),
        ] {
            window.set_open_index(index);
            let _ = loom_test_support::capture::snapshot_component(&window, 520.0, 300.0, 1.0)
                .expect("render open align probe");
            let (button_x, _, button_w) = bar_button(&window, label);
            let (item_x, item_w) = popup_item_x(&window, item);
            diffs.push(if rtl {
                (button_x + button_w) - (item_x + item_w)
            } else {
                item_x - button_x
            });
        }
        let first = diffs[0];
        // The probe hosts the standalone LocalMenuBar (sm leading pad), and
        // its popup passes that pad as leading-pad (#111): the item then
        // sits just the popup's own inset (border + sm padding) inside its
        // button edge, the same offset the title-bar (md) host produces.
        // Before the fix the popup hardcoded the md pad, landing 4px further
        // out (diff 9) under a standalone bar.
        assert!(
            (4.0..6.0).contains(&first),
            "rtl={rtl}: popup item sits just inside its button edge, diff {first}"
        );
        for diff in &diffs {
            assert!(
                (diff - first).abs() < 1.0,
                "rtl={rtl}: popup aligns under every button, diffs {diffs:?}"
            );
        }
        window.set_open_index(-1);
    }
}

fn many_bar_button(window: &LocalMenuManyProbeWindow, label: &str) -> (f32, f32) {
    let element = i_slint_backend_testing::ElementHandle::find_by_accessible_label(window, label)
        .find(|e| {
            e.accessible_role() == Some(i_slint_backend_testing::AccessibleRole::Button)
                && e.absolute_position().y < 36.0
        })
        .unwrap_or_else(|| panic!("menu bar button {label:?}"));
    let p = element.absolute_position();
    (p.x, element.size().width)
}

fn many_popup_item_x(window: &LocalMenuManyProbeWindow, label: &str) -> (f32, f32) {
    let element = i_slint_backend_testing::ElementHandle::find_by_accessible_label(window, label)
        .find(|e| e.accessible_role() == Some(i_slint_backend_testing::AccessibleRole::ListItem))
        .unwrap_or_else(|| panic!("popup item {label:?}"));
    (element.absolute_position().x, element.size().width)
}

/// Past the twelfth menu the popup prefix must keep accumulating actual
/// button widths: index 13 (the fourteenth label) aligns under its own
/// short button exactly like index 0, in both reading directions.
#[test]
fn popup_aligns_under_the_fourteenth_menu() {
    loom_test_support::capture::set_platform();
    let window = LocalMenuManyProbeWindow::new().expect("create local menu many probe");
    Theme::get(&window).set_active_theme("light".into());

    for rtl in [false, true] {
        Theme::get(&window).set_rtl(rtl);
        let _ = loom_test_support::capture::snapshot_component(&window, 1600.0, 300.0, 1.0)
            .expect("render many probe");
        let mut diffs = Vec::new();
        for (index, label, item) in [
            (0, "File", "Item0"),
            (12, "Notes", "Item12"),
            (13, "Last", "LastItem"),
        ] {
            window.set_open_index(index);
            let _ = loom_test_support::capture::snapshot_component(&window, 1600.0, 300.0, 1.0)
                .expect("render open many probe");
            let (button_x, button_w) = many_bar_button(&window, label);
            let (item_x, item_w) = many_popup_item_x(&window, item);
            diffs.push(if rtl {
                (button_x + button_w) - (item_x + item_w)
            } else {
                item_x - button_x
            });
        }
        let first = diffs[0];
        for (index, diff) in [(12, diffs[1]), (13, diffs[2])] {
            assert!(
                (diff - first).abs() < 1.0,
                "rtl={rtl}: popup aligns under menu {index}, diff {diff} vs first {first}"
            );
        }
        window.set_open_index(-1);
    }
}
