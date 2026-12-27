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

/// Opens the closed picker the way a user does: a click on the field.
fn open_by_click(window: &FontPickerProbeWindow) {
    let field =
        i_slint_backend_testing::ElementHandle::find_by_accessible_label(window, "Font family")
            .next()
            .expect("Font family combobox exists");
    let pos = field.absolute_position();
    let size = field.size();
    click(window, pos.x + size.width * 0.5, pos.y + size.height * 0.5);
    assert!(window.get_open(), "click opens the picker");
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

fn line(index: i32, label: &str, heading: bool) -> LoomFontLine {
    LoomFontLine {
        index,
        value: if heading { "".into() } else { label.into() },
        label: label.into(),
        tag: "".into(),
        tag_alert: false,
        family: "".into(),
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

fn heading(label: &str) -> LoomFontLine {
    line(-1, label, true)
}

fn font(index: i32, label: &str) -> LoomFontLine {
    line(index, label, false)
}

fn rich_picker(lines: Vec<LoomFontLine>) -> FontPickerProbeWindow {
    loom_test_support::capture::set_platform();
    let window = FontPickerProbeWindow::new().expect("create rich font picker probe");
    Theme::get(&window).set_active_theme("light".into());
    window.set_rich_lines(true);
    window.set_lines(ModelRc::new(VecModel::from(with_neighbours(lines))));
    window
}

#[test]
fn keyboard_movement_skips_runs_of_consecutive_headings_at_both_ends() {
    // Line layout: heading, Inter, two headings, Georgia, two headings,
    // Menlo, trailing heading.
    let window = rich_picker(vec![
        heading("Recent"),
        font(0, "Inter"),
        heading("Pinned"),
        heading("More"),
        font(1, "Georgia"),
        heading("Installed"),
        heading("Other"),
        font(2, "Menlo"),
        heading("End"),
    ]);

    // Opening lands on the first font, past the leading heading.
    open_by_click(&window);
    assert_eq!(window.get_highlighted_index(), 0);
    assert_eq!(window.get_highlighted_line(), 1);

    // Down crosses the two-heading run to Georgia.
    press(&window, Key::DownArrow);
    assert_eq!(
        window.get_highlighted_index(),
        1,
        "Down crosses two headings"
    );
    assert_eq!(window.get_highlighted_line(), 4);

    // Down crosses the second run to Menlo.
    press(&window, Key::DownArrow);
    assert_eq!(
        window.get_highlighted_index(),
        2,
        "Down crosses two headings"
    );
    assert_eq!(window.get_highlighted_line(), 7);

    // Nothing selectable follows Menlo: the highlight stays put.
    press(&window, Key::DownArrow);
    assert_eq!(
        window.get_highlighted_index(),
        2,
        "no font after the last one"
    );
    assert_eq!(window.get_highlighted_line(), 7);

    // Up crosses the run back to Georgia, then to Inter past the leading heading.
    press(&window, Key::UpArrow);
    assert_eq!(window.get_highlighted_index(), 1);
    assert_eq!(window.get_highlighted_line(), 4);
    press(&window, Key::UpArrow);
    assert_eq!(window.get_highlighted_index(), 0, "Up crosses two headings");
    assert_eq!(window.get_highlighted_line(), 1);

    // Nothing selectable precedes Inter: the highlight stays put.
    press(&window, Key::UpArrow);
    assert_eq!(
        window.get_highlighted_index(),
        0,
        "no font before the first one"
    );
    assert_eq!(window.get_highlighted_line(), 1);
}

#[test]
fn opening_highlights_first_font_below_more_than_three_leading_headings() {
    let window = rich_picker(vec![
        heading("A"),
        heading("B"),
        heading("C"),
        heading("D"),
        heading("E"),
        font(0, "Inter"),
        font(1, "Georgia"),
    ]);
    assert!(!window.get_open());
    // No highlight resolved yet, so opening must find the first font itself.
    window.set_highlighted_index(-1);
    window.set_highlighted_line(-1);

    open_by_click(&window);
    assert_eq!(
        window.get_highlighted_index(),
        0,
        "first font is highlighted"
    );
    assert_eq!(
        window.get_highlighted_line(),
        5,
        "line past all five headings"
    );
}

#[test]
fn type_ahead_and_search_edits_highlight_the_first_selectable_line_below_leading_headings() {
    let window = rich_picker(vec![
        heading("A"),
        heading("B"),
        heading("C"),
        font(0, "Inter"),
        font(1, "Georgia"),
    ]);
    window.set_type_ahead_enabled(true);

    // Type-ahead on the closed field opens the list on the first font.
    open_by_click(&window);
    press(&window, Key::Escape);
    assert!(!window.get_open());
    press_text(&window, "g");
    assert!(window.get_open(), "type-ahead opens the closed picker");
    assert_eq!(
        window.get_highlighted_index(),
        0,
        "first font after the headings"
    );
    assert_eq!(
        window.get_highlighted_line(),
        3,
        "line past three leading headings"
    );

    // Editing the search text resets the highlight to the same line.
    window.set_highlighted_index(1);
    window.set_highlighted_line(4);
    press_text(&window, "e");
    assert_eq!(
        window.get_highlighted_index(),
        0,
        "search edit resets to first font"
    );
    assert_eq!(window.get_highlighted_line(), 3);
}

#[test]
fn type_ahead_highlights_in_the_list_the_host_filtered_during_search_changed() {
    let window = rich_picker(vec![heading("A"), font(0, "Inter"), font(1, "Georgia")]);
    window.set_type_ahead_enabled(true);
    open_by_click(&window);
    press(&window, Key::Escape);

    // The host filters inside the callback and drops the font that was first.
    let weak = window.as_weak();
    window.on_searched(move |_| {
        let lines = with_neighbours(vec![heading("A"), heading("B"), font(1, "Georgia")]);
        weak.unwrap().set_lines(ModelRc::new(VecModel::from(lines)));
    });
    press_text(&window, "g");
    assert_eq!(window.get_highlighted_index(), 1, "a font still listed");
    assert_eq!(
        window.get_highlighted_line(),
        2,
        "line in the filtered list"
    );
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
