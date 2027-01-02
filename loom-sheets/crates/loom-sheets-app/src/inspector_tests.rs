use super::*;
use i_slint_backend_testing::{AccessibleRole, ElementHandle};

#[test]
fn sheets_inspector_remains_available_and_remembers_the_user_choice_at_compact_width() {
    set_platform();
    let app = SheetsApp::new().expect("create SheetsApp");
    assert!(!app.get_show_inspector());
    assert!(!app.get_inspector_preference());
    apply_layout_breakpoints(&app, 1024);
    assert!(app.get_overflow_toolbar());
    assert!(app.get_inspector_available());
    assert!(!app.get_show_inspector());
    apply_layout_breakpoints(&app, 1180);
    assert!(app.get_overflow_toolbar());
    assert!(app.get_inspector_available());
    assert!(!app.get_show_inspector());
    apply_layout_breakpoints(&app, 1280);
    assert!(app.get_overflow_toolbar());
    assert!(app.get_inspector_available() && !app.get_show_inspector());
    app.set_inspector_preference(true);
    app.set_show_inspector(true);
    apply_layout_breakpoints(&app, 1024);
    assert!(app.get_inspector_available() && !app.get_show_inspector());
    assert!(
        app.get_inspector_preference(),
        "automatic close retains the preference"
    );
    apply_layout_breakpoints(&app, 1060);
    assert!(
        !app.get_show_inspector(),
        "same-mode compact resize stays closed"
    );
    apply_layout_breakpoints(&app, 1280);
    assert!(
        app.get_show_inspector(),
        "widening restores the preferred docked inspector"
    );

    apply_layout_breakpoints(&app, 1024);
    app.set_show_inspector(true);
    apply_layout_breakpoints(&app, 1060);
    assert!(
        app.get_show_inspector(),
        "a manually opened compact drawer survives resizing"
    );
    apply_layout_breakpoints(&app, 1280);
    assert!(
        app.get_show_inspector(),
        "widening keeps the already-open drawer visible"
    );

    app.set_inspector_preference(false);
    app.set_show_inspector(false);
    apply_layout_breakpoints(&app, 1280);
    assert!(!app.get_show_inspector());
    apply_layout_breakpoints(&app, 1024);
    apply_layout_breakpoints(&app, 1280);
    assert!(
        !app.get_show_inspector(),
        "explicit close does not reopen when widened"
    );
    apply_layout_breakpoints(&app, 1320);
    assert!(!app.get_overflow_toolbar());
}

#[test]
fn compact_inspector_escape_restores_keyboard_activation_to_format() {
    set_platform();
    let app = SheetsApp::new().expect("create SheetsApp");
    apply_layout_breakpoints(&app, 1024);
    app.set_selected_cell("C4".into());
    app.set_selection_range("C4:D5".into());
    let weak = app.as_weak();
    app.on_toggle_inspector(move || {
        let app = weak.upgrade().expect("live window");
        app.set_show_inspector(!app.get_show_inspector());
    });
    app.set_show_inspector(true);
    let _ = snapshot_component(&app, 1024.0, 720.0, 1.0).expect("render compact inspector");
    app.window()
        .dispatch_event(slint::platform::WindowEvent::KeyPressed {
            text: slint::platform::Key::Escape.into(),
        });
    assert!(!app.get_show_inspector(), "Escape closes the inspector");
    let _ = snapshot_component(&app, 1024.0, 720.0, 1.0).expect("render closed inspector");
    app.window()
        .dispatch_event(slint::platform::WindowEvent::KeyPressed {
            text: slint::platform::Key::Return.into(),
        });
    app.window()
        .dispatch_event(slint::platform::WindowEvent::KeyReleased {
            text: slint::platform::Key::Return.into(),
        });
    assert!(
        app.get_show_inspector(),
        "Enter reopens through the focused Format trigger"
    );
    let _ = snapshot_component(&app, 1024.0, 720.0, 1.0).expect("render reopened inspector");
    app.window()
        .dispatch_event(slint::platform::WindowEvent::KeyPressed {
            text: slint::platform::Key::Tab.into(),
        });
    app.window()
        .dispatch_event(slint::platform::WindowEvent::KeyReleased {
            text: slint::platform::Key::Tab.into(),
        });
    app.window()
        .dispatch_event(slint::platform::WindowEvent::KeyPressed {
            text: slint::platform::Key::Return.into(),
        });
    app.window()
        .dispatch_event(slint::platform::WindowEvent::KeyReleased {
            text: slint::platform::Key::Return.into(),
        });
    assert!(!app.get_show_inspector(), "Tab then Enter activates Close");
    assert_eq!(app.get_selected_cell().as_str(), "C4");
    assert_eq!(app.get_selection_range().as_str(), "C4:D5");
}

/// UI-39: an inspector property label is interface language, so
/// `desktop-ui.toml [truncation] allow-control-label = false` forbids eliding
/// it. The band must start at `property-label-width-min` and still leave the
/// row's controls their full width at the docked inspector size.
#[test]
fn inspector_property_labels_are_readable_at_the_docked_width() {
    set_platform();
    let app = SheetsApp::new().expect("create SheetsApp");
    app.window().set_size(PhysicalSize::new(1018, 728));
    app.set_show_inspector(true);
    app.set_inspector_tab(1);
    let _ = snapshot_component(&app, 1018.0, 728.0, 1.0).expect("render the Cell inspector");
    // The Cell tab's lower controls sit below the fold at this size, exactly as
    // in the reported capture. Scroll the way a user would before measuring.
    let anchor: Vec<_> =
        ElementHandle::find_by_accessible_label(&app, "Toggle bold formatting (Cell inspector)")
            .collect();
    assert_eq!(anchor.len(), 1, "one bold toggle in the Cell inspector");
    anchor
        .into_iter()
        .next()
        .expect("bold toggle")
        .scroll(0.0, -1_000.0);
    let _ = snapshot_component(&app, 1018.0, 728.0, 1.0).expect("render the scrolled inspector");

    // The reported defect: the visible label elided to "Column wi…".
    let label: Vec<_> = ElementHandle::find_by_accessible_label(&app, "Column width").collect();
    assert_eq!(
        label.len(),
        1,
        "the property label must be a real accessibility node, not bare decoration"
    );
    let label = label.into_iter().next().expect("label count checked");
    let label_width = label.size().width;
    assert!(
        label_width >= 84.0,
        "property labels must reach the contract minimum width, got {label_width}"
    );

    // A longer localized label must not push the row's controls out of reach.
    let control: Vec<_> =
        ElementHandle::find_by_accessible_label(&app, "Increase selected column width").collect();
    assert_eq!(control.len(), 1, "one column-width control");
    let control = control.into_iter().next().expect("control count checked");
    let field: Vec<_> =
        ElementHandle::find_by_accessible_label(&app, "Selected column width").collect();
    assert_eq!(field.len(), 1, "one column-width field");
    let field = field.into_iter().next().expect("field count checked");

    assert!(
        control.size().width >= 28.0,
        "the stepper must keep its full control target, got {}",
        control.size().width
    );
    assert!(
        field.size().width >= 96.0,
        "the value field must stay usable beside the label, got {}",
        field.size().width
    );
    let label_pos = label.absolute_position();
    let field_pos = field.absolute_position();
    let beside = control.absolute_position().x >= label_pos.x + label_width - 1.0;
    let below = field_pos.y >= label_pos.y + label.size().height - 1.0;
    assert!(
        beside || below,
        "controls must follow the full label band, beside it or on a new line"
    );
    let panel = ElementHandle::find_by_element_id(&app, "SheetsApp::inspector-panel")
        .next()
        .expect("inspector panel");
    let right = panel.absolute_position().x + panel.size().width - 16.0;
    assert!(
        control.absolute_position().x + control.size().width <= right + 0.5
            && field_pos.x + field.size().width <= right + 0.5,
        "the label must not push the field or stepper outside panel padding"
    );
}

/// UI-32: the sheet name already appears in the window title, the sheet tab,
/// and the table's accessible label. The extra centered heading above the grid
/// only consumed workspace height, so the table container must now be exactly
/// the grid viewport.
#[test]
fn the_worksheet_has_no_redundant_heading_above_the_grid() {
    set_platform();
    let app = SheetsApp::new().expect("create SheetsApp");
    app.window().set_size(PhysicalSize::new(1018, 728));
    let _ = snapshot_component(&app, 1018.0, 728.0, 1.0).expect("render the worksheet");

    let surface: Vec<_> =
        ElementHandle::find_by_accessible_label(&app, "Untitled worksheet grid").collect();
    let table: Vec<_> = ElementHandle::find_by_accessible_label(&app, "Untitled table").collect();
    let canvas: Vec<_> =
        ElementHandle::find_by_accessible_label(&app, "Untitled cell canvas").collect();
    assert_eq!(surface.len(), 1, "one worksheet grid");
    assert_eq!(table.len(), 1, "one sheet table");
    assert_eq!(canvas.len(), 1, "one cell canvas");

    let table = table.into_iter().next().expect("table count checked");
    let canvas = canvas.into_iter().next().expect("canvas count checked");
    let band = table.size().height - canvas.size().height;
    assert!(
        band.abs() < 1.0,
        "the table must be the grid viewport, not a heading plus the grid: {band} px of redundant band"
    );

    // Worksheet identity must survive the removal.
    assert!(surface
        .into_iter()
        .next()
        .unwrap()
        .accessible_label()
        .is_some());
    assert!(table.accessible_label().is_some());
}

/// At a normal 1280x800 window the Table tab's controls must end inside the
/// inspector's own padding; the capture showed the Name field and the row/column
/// steppers running into the window edge.
#[test]
fn table_inspector_controls_stay_inside_the_panel_padding() {
    set_platform();
    let app = SheetsApp::new().expect("create SheetsApp");
    app.window().set_size(PhysicalSize::new(1280, 800));
    app.set_show_inspector(true);
    app.set_inspector_tab(0);
    let _ = snapshot_component(&app, 1280.0, 800.0, 1.0).expect("render the Table inspector");
    for label in [
        "Worksheet name",
        "Delete selected row",
        "Delete selected column",
    ] {
        let found: Vec<_> = ElementHandle::find_by_accessible_label(&app, label).collect();
        assert_eq!(found.len(), 1, "one control named {label}");
        let el = &found[0];
        let right = el.absolute_position().x + el.size().width;
        assert!(
            right <= 1280.0 - 8.0 + 0.5,
            "{label} must end inside the 8 px panel padding, right edge is {right}"
        );
    }
}

/// Rows of the Cell inspector are one stack: each field row's top edge follows
/// the previous row at the same pitch, with no band of stray space between
/// them, and every control can be reached by scrolling the inspector.
#[test]
fn cell_inspector_rows_are_evenly_spaced_and_reachable_at_every_size() {
    set_platform();
    for (width, height) in [(1280.0f32, 800.0f32), (1440.0, 900.0), (1920.0, 1200.0)] {
        for scale in [1.0f32, 1.5] {
            let app = SheetsApp::new().expect("create SheetsApp");
            app.window()
                .set_size(PhysicalSize::new(width as u32, height as u32));
            app.set_template_text_scale(scale);
            app.set_show_inspector(true);
            app.set_inspector_tab(1);
            let _ = snapshot_component(&app, width, height, 1.0).expect("render Cell inspector");

            let top = |label: &str| {
                let found: Vec<_> = ElementHandle::find_by_accessible_label(&app, label).collect();
                assert_eq!(found.len(), 1, "one field named {label}");
                let el = found.into_iter().next().expect("field count checked");
                (el.absolute_position().y, el.size().height)
            };
            let first_control: Vec<_> = ElementHandle::find_by_accessible_label(
                &app,
                "Toggle bold formatting (Cell inspector)",
            )
            .collect();
            assert_eq!(
                first_control.len(),
                1,
                "one bold toggle in the Cell inspector"
            );
            first_control[0].clone().scroll(0.0, -1_000.0);
            let _ = snapshot_component(&app, width, height, 1.0).expect("render scrolled");

            let (selection_y, h1) = top("Selected range");
            let (value_y, _) = top("Displayed value");
            let (formula_y, _) = top("Raw formula");
            let gap_a = value_y - selection_y;
            let gap_b = formula_y - value_y;
            assert!(
                (gap_a - gap_b).abs() <= 2.0,
                "{width}x{height} x{scale}: row pitches differ ({gap_a} vs {gap_b})"
            );
            // Each row now carries its caption above the control (issue #167), so the
            // space between a control and the next row holds that caption line too.
            assert!(
                gap_a - h1 <= 16.0 * scale + 20.0,
                "{width}x{height} x{scale}: stray space of {} px between rows",
                gap_a - h1
            );

            // The last control must be reachable: after the user scrolls the
            // inspector to its end, the Column width field lies inside the panel.
            // Controls below the fold are not in the tree until the inspector
            // scrolls, so scroll from a visible control the way a user would.
            let field: Vec<_> =
                ElementHandle::find_by_accessible_label(&app, "Selected column width").collect();
            let field = field.into_iter().next().expect("column-width field");
            let row_field: Vec<_> =
                ElementHandle::find_by_accessible_label(&app, "Selected row height").collect();
            let row_field = row_field.into_iter().next().expect("row-height field");
            let panel = ElementHandle::find_by_element_id(&app, "SheetsApp::inspector-panel")
                .next()
                .expect("inspector panel");
            let panel_bottom = panel.absolute_position().y + panel.size().height;
            let field_bottom = field.absolute_position().y + field.size().height;
            let row_bottom = row_field.absolute_position().y + row_field.size().height;
            assert!(
                field_bottom <= panel_bottom + 0.5,
                "{width}x{height} x{scale}: Column width field ends at {field_bottom}, panel at {panel_bottom}"
            );
            assert!(
                row_bottom <= panel_bottom + 0.5,
                "{width}x{height} x{scale}: Row height field ends at {row_bottom}, panel at {panel_bottom}"
            );
        }
    }
}

/// Each control sits under the heading of its own group: Font size under Font
/// Style, the fill swatches under Borders & Fill and before Data Format.
#[test]
fn the_number_format_choices_are_named_by_what_they_do() {
    set_platform();
    let app = SheetsApp::new().expect("create SheetsApp");
    // The Cell tab is long enough that its last groups sit below the fold of a
    // 800 px window (the panel scrolls), so these alignment checks use a taller one.
    app.window().set_size(PhysicalSize::new(1280, 1100));
    app.set_show_inspector(true);
    app.set_inspector_tab(1);
    let _ = snapshot_component(&app, 1280.0, 1100.0, 1.0).expect("render the Cell inspector");
    // Only buttons count: a button's visible caption is also exposed as a text node.
    let buttons = |label: &str| -> Vec<ElementHandle> {
        ElementHandle::find_by_accessible_label(&app, label)
            .filter(|e| e.accessible_role() == Some(AccessibleRole::Button))
            .collect()
    };
    for name in ["General", "Currency", "Percentage", "Number"] {
        assert_eq!(
            buttons(name).len(),
            1,
            "one data-format button named {name:?}"
        );
        assert_eq!(
            buttons(name)[0].accessible_checkable(),
            Some(true),
            "{name:?} exposes that it is a choice"
        );
    }
    for glyph in ["123", "$", "%", "1.23"] {
        assert!(
            buttons(glyph).is_empty(),
            "a data-format button is still named only by its glyph {glyph:?}"
        );
    }
    let checked = |name: &str| buttons(name)[0].accessible_checked();
    assert_eq!(checked("General"), Some(true), "General starts selected");
    assert_eq!(checked("Number"), Some(false));
    app.set_cell_format(3);
    let _ = snapshot_component(&app, 1280.0, 1100.0, 1.0).expect("render the new format");
    assert_eq!(checked("General"), Some(false), "the old choice clears");
    assert_eq!(
        checked("Number"),
        Some(true),
        "the chosen format is announced"
    );
}

#[test]
fn the_border_control_is_a_switch_that_reports_and_runs_the_border_action() {
    use slint::platform::PointerEventButton;
    set_platform();
    let app = SheetsApp::new().expect("create SheetsApp");
    app.window().set_size(PhysicalSize::new(1280, 800));
    app.set_show_inspector(true);
    app.set_inspector_tab(1);
    let runs = std::rc::Rc::new(std::cell::Cell::new(0));
    let counter = runs.clone();
    app.on_toggle_borders(move || counter.set(counter.get() + 1));
    let _ = snapshot_component(&app, 1280.0, 800.0, 1.0).expect("render the Cell inspector");
    let border = |app: &SheetsApp| {
        // The switch's caption is also exposed as a text node, so match the switch.
        let found: Vec<_> = ElementHandle::find_by_accessible_label(app, "Border")
            .filter(|e| e.accessible_role() == Some(AccessibleRole::Switch))
            .collect();
        assert_eq!(found.len(), 1, "one Border switch");
        found.into_iter().next().expect("Border switch")
    };

    // The inspector's border state is shown as a switch with an on/off value,
    // not as a plain button or a heading.
    app.set_cell_border(false);
    let _ = snapshot_component(&app, 1280.0, 800.0, 1.0).expect("render");
    assert_eq!(
        border(&app).accessible_role(),
        Some(i_slint_backend_testing::AccessibleRole::Switch)
    );
    assert_eq!(
        border(&app).accessible_value().as_deref(),
        Some("unchecked")
    );
    app.set_cell_border(true);
    let _ = snapshot_component(&app, 1280.0, 800.0, 1.0).expect("render");
    assert_eq!(border(&app).accessible_value().as_deref(), Some("checked"));

    // Activating it runs the same border action as the menu and palette.
    let target = border(&app);
    let origin = target.absolute_position();
    let size = target.size();
    let at = slint::LogicalPosition::new(origin.x + size.width / 2.0, origin.y + size.height / 2.0);
    app.window()
        .dispatch_event(slint::platform::WindowEvent::PointerPressed {
            position: at,
            button: PointerEventButton::Left,
        });
    app.window()
        .dispatch_event(slint::platform::WindowEvent::PointerReleased {
            position: at,
            button: PointerEventButton::Left,
        });
    assert_eq!(
        runs.get(),
        1,
        "the Border switch runs the border action once"
    );
}

#[test]
fn cell_inspector_controls_sit_under_their_own_headings() {
    set_platform();
    let app = SheetsApp::new().expect("create SheetsApp");
    // Tall enough for every section: captions above the controls (issue #167) make
    // the Cell tab longer than the old inline layout.
    app.window().set_size(PhysicalSize::new(1920, 2000));
    app.set_show_inspector(true);
    app.set_inspector_tab(1);
    let _ = snapshot_component(&app, 1920.0, 2000.0, 1.0).expect("render Cell inspector");
    let y_of = |label: &str| -> f32 {
        let found: Vec<_> = ElementHandle::find_by_accessible_label(&app, label).collect();
        assert_eq!(found.len(), 1, "one element named {label}");
        found[0].absolute_position().y
    };
    let font_style = y_of("Font Style");
    let font_size = y_of("Font size in points");
    let borders = y_of("Borders & Fill");
    let fill = y_of("Fill red");
    let data_format = y_of("Data Format");
    let number_format = y_of("General");
    let alignment = y_of("Alignment");
    let row_height = y_of("Selected row height");
    let column_width = y_of("Selected column width");
    let selection = y_of("Selected range");
    let value = y_of("Displayed value");
    let formula = y_of("Raw formula");
    let conditional = y_of("Conditional Formatting");
    let validation = y_of("Data Validation");
    assert!(
        borders < conditional && conditional < validation && validation < row_height,
        "conditional formatting and validation have their own headings ({conditional}, {validation})"
    );
    let panel = ElementHandle::find_by_element_id(&app, "SheetsApp::inspector-panel")
        .next()
        .expect("inspector panel");
    // The panel's 16 px padding is the one right edge of the fixed and scrolled rows.
    let edge = panel.absolute_position().x + panel.size().width - 16.0;
    let field = ElementHandle::find_by_accessible_label(&app, "Raw formula")
        .next()
        .expect("formula row");
    let field_right = field.absolute_position().x + field.size().width;
    assert!(
        (field_right - edge).abs() < 1.0,
        "body rows end at the panel padding ({field_right}, {edge})"
    );
    assert!(
        font_style < font_size && font_size < data_format,
        "Font size must sit under Font Style and above Data Format ({font_style}, {font_size}, {data_format})"
    );
    assert!(
        alignment < borders && borders < fill && fill < row_height,
        "fill swatches must sit under Borders & Fill ({alignment}, {borders}, {fill})"
    );
    assert!(
        font_size < number_format && number_format < alignment,
        "font size, number format and alignment should be easy to reach before repeated metadata"
    );
    assert!(
        alignment < row_height && row_height < column_width && column_width < selection,
        "editable geometry must precede selection metadata"
    );
    assert!(
        selection < value && value < formula,
        "metadata labels keep their order"
    );
}

/// The Cell tab overflows a 720 px window, so a visible scroll track must say
/// that more follows. A Table tab that fits shows none.
#[test]
fn the_inspector_shows_a_scroll_track_only_when_its_content_overflows() {
    set_platform();
    let app = SheetsApp::new().expect("create SheetsApp");
    app.window().set_size(PhysicalSize::new(1024, 720));
    app.set_show_inspector(true);
    app.set_inspector_tab(1);
    let _ = snapshot_component(&app, 1024.0, 720.0, 1.0).expect("render the Cell inspector");
    let tracks: Vec<_> = ElementHandle::find_by_accessible_label(&app, "Inspector scroll")
        .filter(|e| e.accessible_role() == Some(AccessibleRole::Slider))
        .collect();
    assert_eq!(
        tracks.len(),
        1,
        "one inspector scroll track while the Cell tab overflows"
    );
    let panel = ElementHandle::find_by_element_id(&app, "SheetsApp::inspector-panel")
        .next()
        .expect("inspector panel");
    let right = panel.absolute_position().x + panel.size().width;
    let track = &tracks[0];
    let x = track.absolute_position().x;
    assert!(
        x >= right - 16.0 && x + track.size().width <= right + 0.5,
        "the track sits in the panel's 16 px padding, not over a control: x={x}, panel right={right}"
    );
    assert!(
        track.size().height >= 100.0,
        "the track spans the visible body, height {}",
        track.size().height
    );

    app.window().set_size(PhysicalSize::new(1920, 1200));
    app.set_inspector_tab(0);
    let _ = snapshot_component(&app, 1920.0, 1200.0, 1.0).expect("render the Table inspector");
    assert_eq!(
        ElementHandle::find_by_accessible_label(&app, "Inspector scroll").count(),
        0,
        "no scroll track when the Table tab fits"
    );
}

/// The inspector stacked two headings: the panel's "A1 selection" and a second
/// "Format and table properties" row above the search field. One row now names
/// the selection and carries Close.
#[test]
fn the_inspector_has_one_heading_row_naming_the_selection() {
    set_platform();
    let app = SheetsApp::new().expect("create SheetsApp");
    app.window().set_size(PhysicalSize::new(1280, 800));
    app.set_show_inspector(true);
    app.set_inspector_tab(0);
    let _ = snapshot_component(&app, 1280.0, 800.0, 1.0).expect("render the Table inspector");
    assert_eq!(
        ElementHandle::find_by_accessible_label(&app, "Format and table properties").count(),
        0,
        "the duplicate heading must be gone"
    );
    let titles: Vec<_> = ElementHandle::find_by_accessible_label(&app, "A1 selection").collect();
    assert_eq!(titles.len(), 1, "exactly one heading names the selection");
    // Only the button counts: its caption is also exposed as a text node. Other
    // panels have their own Close controls, so only the inspector's are counted.
    let panel = ElementHandle::find_by_element_id(&app, "SheetsApp::inspector-panel")
        .next()
        .expect("inspector panel");
    let origin = panel.absolute_position();
    let inside = |e: &ElementHandle| {
        let p = e.absolute_position();
        p.x >= origin.x
            && p.x < origin.x + panel.size().width
            && p.y >= origin.y
            && p.y < origin.y + panel.size().height
    };
    let close: Vec<_> = ElementHandle::find_by_accessible_label(&app, "Close")
        .filter(|e| e.accessible_role() == Some(AccessibleRole::Button) && inside(e))
        .collect();
    assert_eq!(close.len(), 1, "one Close control in the inspector");
    let (title_y, close_y) = (
        titles[0].absolute_position().y,
        close[0].absolute_position().y,
    );
    assert!(
        (title_y - close_y).abs() < 16.0,
        "the title and Close share one row: title y={title_y}, Close y={close_y}"
    );
}

/// A section heading's text starts where the controls under it start. The shared
/// header pads its text by 16 px, so each heading must be shifted back to the
/// column edge that its rows use.
#[test]
fn section_headings_start_where_the_controls_below_them_start() {
    set_platform();
    let app = SheetsApp::new().expect("create SheetsApp");
    // The Cell tab is long enough that its last groups sit below the fold of a
    // 800 px window (the panel scrolls), so these alignment checks use a taller one.
    app.window().set_size(PhysicalSize::new(1280, 1100));
    app.set_show_inspector(true);
    app.set_inspector_tab(1);
    let _ = snapshot_component(&app, 1280.0, 1100.0, 1.0).expect("render the Cell inspector");
    // `role` narrows the match when a caption is also exposed as another node.
    let x_of = |label: &str, role: Option<AccessibleRole>| -> f32 {
        let found: Vec<_> = ElementHandle::find_by_accessible_label(&app, label)
            .filter(|e| role.is_none() || e.accessible_role() == role)
            .collect();
        assert_eq!(found.len(), 1, "one element named {label}");
        found[0].absolute_position().x
    };
    let column = x_of("Font size", None);
    assert!(
        (x_of("Font Style", None) - column).abs() < 1.0,
        "Font Style must start at the x of the Font size row ({column})"
    );
    let switch = x_of("Border", Some(AccessibleRole::Switch));
    assert!(
        (x_of("Borders & Fill", None) - switch).abs() < 1.0,
        "Borders & Fill must start at the x of the Border switch ({switch})"
    );
    let choice = x_of("General", Some(AccessibleRole::Button));
    assert!(
        (x_of("Data Format", None) - choice).abs() <= 2.5,
        "Data Format must start at the x of its choices ({choice})"
    );
}

/// A read-only value is a sunken well with no input outline, so it does not look
/// like a field that takes typing. An editable field keeps its outline.
#[test]
fn read_only_values_drop_the_input_outline_and_editable_fields_keep_it() {
    set_platform();
    let app = SheetsApp::new().expect("create SheetsApp");
    apply_theme(&app, "light");
    app.window().set_size(PhysicalSize::new(1280, 800));
    app.set_show_inspector(true);
    app.set_inspector_tab(0);
    let table = snapshot_component(&app, 1280.0, 800.0, 1.0).expect("render the Table tab");
    let name: Vec<_> = ElementHandle::find_by_accessible_label(&app, "Worksheet name")
        .filter(|e| e.accessible_role() == Some(AccessibleRole::TextInput))
        .collect();
    assert_eq!(name.len(), 1, "one editable Worksheet name field");
    let input = name[0].absolute_position();
    let mid = (input.y + name[0].size().height / 2.0) as u32;
    // The shared field insets its text by space.md (8 px) inside its outline box.
    let outline_x = (input.x - 8.0) as u32;
    assert_ne!(
        table.get_pixel(outline_x, mid).0,
        table.get_pixel(outline_x + 4, mid).0,
        "an editable field keeps its outline"
    );

    app.set_inspector_tab(1);
    let _ = snapshot_component(&app, 1280.0, 800.0, 1.0).expect("render the Cell tab");
    let anchor: Vec<_> =
        ElementHandle::find_by_accessible_label(&app, "Toggle bold formatting (Cell inspector)")
            .collect();
    assert_eq!(anchor.len(), 1, "one bold toggle in the Cell inspector");
    anchor[0].clone().scroll(0.0, -1_000.0);
    let cell = snapshot_component(&app, 1280.0, 800.0, 1.0).expect("render selection metadata");
    let value: Vec<_> = ElementHandle::find_by_accessible_label(&app, "Selected range").collect();
    assert_eq!(value.len(), 1, "one Selected range value");
    let well = value[0].absolute_position();
    let mid = (well.y + value[0].size().height / 2.0) as u32;
    let edge = well.x as u32;
    assert_eq!(
        cell.get_pixel(edge, mid).0,
        cell.get_pixel(edge + 4, mid).0,
        "a read-only value has no input outline"
    );
}

/// The Formula row shows a cell's raw formula. A cell holding a plain value has
/// no formula, so the row says so instead of repeating the value.
#[test]
fn the_formula_row_shows_a_formula_and_says_no_formula_for_a_value() {
    set_platform();
    let app = SheetsApp::new().expect("create SheetsApp");
    app.window().set_size(PhysicalSize::new(1280, 800));
    app.set_show_inspector(true);
    app.set_inspector_tab(1);
    let mut sheet = Sheet::new("formula");
    sheet.set_str("A1", "Item");
    sheet.set_str("B1", "=A1");
    let values = evaluate(&sheet);
    let formula_shown_for = |cell: &str| -> String {
        let at = CellRef::parse(cell).unwrap();
        update_selection_range(&app, &sheet, &values, GridSelection::new(at, at));
        let _ = snapshot_component(&app, 1280.0, 800.0, 1.0).expect("render the Cell inspector");
        if let Some(bottom) = ElementHandle::find_by_accessible_label(&app, "Raw formula").next() {
            bottom.scroll(0.0, 1_000.0);
            let _ = snapshot_component(&app, 1280.0, 800.0, 1.0)
                .expect("render the inspector from the top");
        }
        let anchor: Vec<_> = ElementHandle::find_by_accessible_label(
            &app,
            "Toggle bold formatting (Cell inspector)",
        )
        .collect();
        assert_eq!(anchor.len(), 1, "one bold toggle in the Cell inspector");
        anchor[0].clone().scroll(0.0, -1_000.0);
        let _ = snapshot_component(&app, 1280.0, 800.0, 1.0).expect("render selection metadata");
        let rows: Vec<_> = ElementHandle::find_by_accessible_label(&app, "Raw formula").collect();
        assert_eq!(rows.len(), 1, "one Raw formula field");
        rows[0]
            .accessible_value()
            .map(|value| value.to_string())
            .unwrap_or_default()
    };
    assert_eq!(formula_shown_for("A1"), "No formula");
    assert_eq!(formula_shown_for("B1"), "=A1");
}

fn inspector_luminance(c: [u8; 4]) -> f64 {
    let channel = |v: u8| {
        let v = f64::from(v) / 255.0;
        if v <= 0.03928 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * channel(c[0]) + 0.7152 * channel(c[1]) + 0.0722 * channel(c[2])
}

fn inspector_contrast(a: [u8; 4], b: [u8; 4]) -> f64 {
    let (la, lb) = (inspector_luminance(a), inspector_luminance(b));
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

fn rgba_of(c: slint::Color) -> [u8; 4] {
    [c.red(), c.green(), c.blue(), c.alpha()]
}

/// The Border switch needs a visible knob and track in every theme. In high
/// contrast the off-state track was white, the same as the white knob, so the
/// knob disappeared. Light and dark keep the shared tokens.
#[test]
fn the_border_switch_keeps_a_visible_knob_and_track_in_each_theme() {
    set_platform();
    for theme in ["light", "dark", "high-contrast"] {
        for checked in [false, true] {
            let app = SheetsApp::new().expect("create SheetsApp");
            apply_theme(&app, theme);
            app.window().set_size(PhysicalSize::new(1280, 800));
            app.set_show_inspector(true);
            app.set_inspector_tab(1);
            app.set_cell_border(checked);
            let picture =
                snapshot_component(&app, 1280.0, 800.0, 1.0).expect("render the Cell inspector");
            let switch: Vec<_> = ElementHandle::find_by_accessible_label(&app, "Border")
                .filter(|e| e.accessible_role() == Some(AccessibleRole::Switch))
                .collect();
            assert_eq!(switch.len(), 1, "one Border switch");
            let origin = switch[0].absolute_position();
            // The 34x20 track is centred in the 28 px row, at the reading-start edge.
            let (x0, top) = (origin.x.round() as u32, (origin.y + 4.0).round() as u32);
            let mid = top + 10;
            let (track, knob) = if checked {
                (
                    picture.get_pixel(x0 + 6, mid).0,
                    picture.get_pixel(x0 + 24, mid).0,
                )
            } else {
                (
                    picture.get_pixel(x0 + 26, mid).0,
                    picture.get_pixel(x0 + 10, mid).0,
                )
            };
            let edge = picture.get_pixel(x0 + 17, top).0;
            let panel = picture.get_pixel(x0 - 6, mid).0;
            let palette = Theme::get(&app).invoke_palette();
            let state = format!("{theme}, checked={checked}");
            if theme == "high-contrast" {
                assert!(
                    inspector_contrast(knob, track) >= 3.0,
                    "{state}: knob {knob:?} must stand out from its track {track:?}"
                );
                assert!(
                    inspector_contrast(edge, panel) >= 3.0,
                    "{state}: the switch outline {edge:?} must stand out from the panel {panel:?}"
                );
            } else {
                let (want_track, want_knob, want_edge) = if checked {
                    (palette.accent, palette.accent_ink, palette.accent)
                } else {
                    // The off track is the secondary ink: 3:1 and more against the panel.
                    (palette.ink_secondary, palette.paper, palette.ink_secondary)
                };
                assert_eq!(track, rgba_of(want_track), "{state}: track keeps its token");
                assert_eq!(knob, rgba_of(want_knob), "{state}: knob keeps its token");
                assert_eq!(edge, rgba_of(want_edge), "{state}: outline keeps its token");
            }
        }
    }
}

#[test]
fn compact_inspector_drawer_does_not_dim_the_worksheet_outside_the_panel() {
    set_platform();
    let app = SheetsApp::new().expect("create SheetsApp");
    apply_layout_breakpoints(&app, 1024);
    let weak = app.as_weak();
    app.on_toggle_inspector(move || {
        let app = weak.upgrade().expect("live window");
        app.set_show_inspector(!app.get_show_inspector());
    });
    app.set_show_inspector(false);
    let closed_frame = snapshot_component(&app, 1024.0, 720.0, 1.0).expect("render closed");
    let closed_pixel = closed_frame.get_pixel(200, 300).0;

    app.set_show_inspector(true);
    let open_frame = snapshot_component(&app, 1024.0, 720.0, 1.0).expect("render open");
    let open_pixel = open_frame.get_pixel(200, 300).0;
    assert_eq!(
        open_pixel, closed_pixel,
        "opening the compact inspector drawer must not dim the worksheet outside the panel"
    );

    let pos = slint::LogicalPosition::new(200.0, 300.0);
    app.window()
        .dispatch_event(slint::platform::WindowEvent::PointerPressed {
            position: pos,
            button: slint::platform::PointerEventButton::Left,
        });
    app.window()
        .dispatch_event(slint::platform::WindowEvent::PointerReleased {
            position: pos,
            button: slint::platform::PointerEventButton::Left,
        });
    assert!(
        !app.get_show_inspector(),
        "clicking outside the compact inspector drawer still closes it"
    );
}

#[test]
fn decimals_stepper_row_is_unclipped_above_the_fold_at_1280x800() {
    set_platform();
    let app = SheetsApp::new().expect("create SheetsApp");
    app.window().set_size(PhysicalSize::new(1280, 800));
    apply_layout_breakpoints(&app, 1280);
    app.set_show_inspector(true);
    app.set_inspector_tab(1);
    let _ = snapshot_component(&app, 1280.0, 800.0, 1.0).expect("render Format inspector");

    assert_eq!(
        ElementHandle::find_by_accessible_label(&app, "Cell").count(),
        0,
        "redundant Cell heading above Font Style must stay removed"
    );

    let scroll = ElementHandle::find_by_element_id(&app, "SheetInspector::inspector-scroll")
        .next()
        .expect("inspector-scroll element");
    let scroll_pos = scroll.absolute_position();
    let scroll_size = scroll.size();
    assert!(
        scroll_size.width > 0.0 && scroll_size.height > 0.0,
        "inspector-scroll must have non-zero viewport bounds, got {scroll_size:?}"
    );
    let scroll_right = scroll_pos.x + scroll_size.width;
    let scroll_bottom = scroll_pos.y + scroll_size.height;

    let find_one = |label: &str, role: AccessibleRole| -> ElementHandle {
        let found: Vec<_> = ElementHandle::find_by_accessible_label(&app, label)
            .filter(|e| e.accessible_role() == Some(role))
            .collect();
        assert_eq!(
            found.len(),
            1,
            "expected one {role:?} element named {label}"
        );
        found.into_iter().next().expect("checked len == 1")
    };

    let dec_label = find_one("Decimals", AccessibleRole::Text);
    let dec_field = find_one("Decimals count", AccessibleRole::TextInput);
    let dec_minus = find_one("Decrease displayed decimal places", AccessibleRole::Button);
    let dec_plus = find_one("Increase displayed decimal places", AccessibleRole::Button);

    let value_box_width =
        (dec_minus.absolute_position().x - 2.0) - (dec_field.absolute_position().x - 8.0);
    assert!(
        value_box_width >= 100.0,
        "Decimals count value box must stay at least 100 px wide, got {value_box_width}"
    );
    assert!(
        dec_field.size().width >= 48.0,
        "Decimals count input inside the value box must stay usable, got {}",
        dec_field.size().width
    );
    assert!(
        dec_minus.size().width >= 24.0
            && dec_minus.size().height >= 24.0
            && dec_plus.size().width >= 24.0
            && dec_plus.size().height >= 24.0,
        "Decimals step buttons must keep usable hit targets"
    );
    // Issue #167: one label placement for the panel. The caption sits above the
    // field at every scale (layout expectation updated from the old inline row).
    assert!(
        dec_label.absolute_position().y + dec_label.size().height <= dec_field.absolute_position().y + 1.0
            && (dec_field.absolute_position().x - dec_label.absolute_position().x).abs() < 9.0,
        "at 1280x800 (1.0x text scale), the Decimals caption must sit above its field and share its left edge"
    );

    for (name, elem) in [
        ("Decimals label", &dec_label),
        ("Decimals count box", &dec_field),
        ("Decrease Decimals button", &dec_minus),
        ("Increase Decimals button", &dec_plus),
    ] {
        let pos = elem.absolute_position();
        let size = elem.size();
        assert!(
            size.width > 0.0 && size.height > 0.0,
            "{name} must have non-zero size, got {size:?}"
        );
        assert!(
            pos.x >= scroll_pos.x - 0.5
                && pos.x + size.width <= scroll_right + 0.5
                && pos.y >= scroll_pos.y - 0.5
                && pos.y + size.height <= scroll_bottom + 0.5,
            "{name} bounds ({pos:?}, {size:?}) must fit unclipped inside inspector-scroll ({scroll_pos:?}, {scroll_size:?}) without scrolling"
        );
    }
}
