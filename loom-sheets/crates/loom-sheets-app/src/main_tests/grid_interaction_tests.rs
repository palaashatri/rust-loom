use super::*;

#[test]
fn keyboard_navigation_reuses_workbook_values_for_plain_and_extended_moves() {
    set_platform();
    let app = SheetsApp::new().expect("create SheetsApp");
    let state = cross_sheet_state();
    *state.active_sheet_index.borrow_mut() = 1;
    *state.current.borrow_mut() = state.sheets.borrow()[1].clone();
    project_current(&app, &state);
    let accepted = values_for_projection(&state);
    select_cell(&app, &state, 2, 0);
    navigate_selection(&app, &state, -1, 0);
    assert_eq!(app.get_selection_value().as_str(), "10");
    navigate_selection(&app, &state, -1, 0);
    assert_eq!(app.get_selection_value().as_str(), "25");
    extend_selection(&app, &state, 1, 0);
    assert_eq!(app.get_selection_value().as_str(), "10");
    assert!(Rc::ptr_eq(&accepted, &values_for_projection(&state)));
    if let Some(path) = std::env::var_os("LOOM_NAVIGATION_FIXTURE_PATH") {
        sync_current_to_tabs(&state);
        save_workbook(std::path::Path::new(&path), &state.sheets.borrow(), 1)
            .expect("save native navigation fixture");
    }
}

#[test]
fn keyboard_navigation_keeps_accepted_values_while_an_edit_is_pending() {
    set_platform();
    let app = SheetsApp::new().expect("create SheetsApp");
    let state = cross_sheet_state();
    *state.active_sheet_index.borrow_mut() = 1;
    *state.current.borrow_mut() = state.sheets.borrow()[1].clone();
    let recovery = attach_test_worker(&app, &state, "navigation-cache");
    let accepted = values_for_projection(&state);
    state.current.borrow_mut().set_str("A1", "=1000+19");
    apply_sheet(&app, &state);
    select_cell(&app, &state, 1, 0);
    navigate_selection(&app, &state, -1, 0);
    assert_eq!(app.get_selection_value().as_str(), "25");
    assert!(Rc::ptr_eq(&accepted, &values_for_projection(&state)));
    drop(state.workbook_worker.borrow_mut().take());
    crate::cell_edit_recovery::remove_test_recovery_data(&recovery);
}

#[test]
fn sheet_grid_projection_uses_viewport_offsets_for_headers_and_cells() {
    let mut sheet = Sheet::new("test");
    sheet.set_str("C11", "Bottom right");
    sheet.set_str("D12", "Tail");
    let viewport = loom_sheets_core::SheetViewport {
        first_row: 10,
        first_col: 2,
        visible_rows: 2,
        visible_cols: 2,
    };

    let projection = project_sheet_grid(&sheet, viewport);

    assert_eq!(projection.column_headers, ["C", "D"]);
    assert_eq!(projection.row_headers, ["11", "12"]);
    assert_eq!(projection.cells, ["Bottom right", "", "", "Tail"]);
}

#[test]
fn sheet_object_projection_tracks_anchor_and_visibility() {
    set_platform();
    let app = SheetsApp::new().expect("create SheetsApp");
    let mut sheet = Sheet::new("objects");
    sheet.objects.push(loom_sheets_core::SheetObject::shape(
        CellRef { row: 1, col: 2 },
        "Callout",
    ));
    sheet.objects.push(loom_sheets_core::SheetObject::shape(
        CellRef { row: 40, col: 40 },
        "Offscreen",
    ));

    project_sheet(&app, &sheet);

    let objects = app.get_object_views();
    assert_eq!(objects.row_count(), 2);
    let first = objects.row_data(0).expect("first projected object");
    let second = objects.row_data(1).expect("second projected object");
    assert_eq!(first.kind.as_str(), "shape");
    assert_eq!(first.label.as_str(), "Callout");
    assert!(first.visible);
    assert!(!second.visible);
}

#[test]
fn wide_object_remains_visible_when_its_anchor_scrolls_out_of_view() {
    set_platform();
    let app = SheetsApp::new().expect("create SheetsApp");
    app.window().set_size(PhysicalSize::new(1280, 800));
    app.set_grid_viewport_width(400.0);
    app.set_grid_viewport_height(200.0);
    app.set_grid_scroll_x(-400.0);
    let mut sheet = Sheet::new("Wide object viewport");
    let mut object = loom_sheets_core::SheetObject::shape(CellRef { row: 0, col: 0 }, "Wide");
    object.width = 800;
    object.height = 120;
    sheet.objects.push(object);

    project_sheet_without_reveal(&app, &sheet);

    assert!(
        app.get_object_views()
            .row_data(0)
            .is_some_and(|object| object.visible),
        "an object must remain projected while its rendered bounds or resize handle intersects the viewport"
    );
}

#[test]
fn small_object_remains_visible_at_minimum_render_size_and_low_zoom() {
    set_platform();
    let app = SheetsApp::new().expect("create SheetsApp");
    app.window().set_size(PhysicalSize::new(1280, 800));
    app.set_grid_viewport_width(100.0);
    app.set_grid_viewport_height(100.0);
    app.set_zoom_factor(0.5);
    app.set_grid_scroll_x(-70.0);
    app.set_grid_scroll_y(-55.0);
    let mut sheet = Sheet::new("Small object viewport");
    let mut object = loom_sheets_core::SheetObject::shape(CellRef { row: 0, col: 0 }, "Small");
    object.width = 80;
    object.height = 48;
    sheet.objects.push(object);

    project_sheet_without_reveal(&app, &sheet);

    let object = app
        .get_object_views()
        .row_data(0)
        .expect("projected object");
    assert_eq!(
        (object.width, object.height),
        (
            object_layout::MIN_RENDERED_OBJECT_WIDTH,
            object_layout::MIN_RENDERED_OBJECT_HEIGHT
        )
    );
    assert!(
        object.visible,
        "culling must use the same minimum rendered size as the visible object"
    );
}

#[test]
fn embedded_image_object_projects_without_a_source_path() {
    const PNG_BYTES: &[u8] = &[
        137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1, 8, 4,
        0, 0, 0, 181, 28, 12, 2, 0, 0, 0, 11, 73, 68, 65, 84, 120, 218, 99, 100, 248, 15, 0, 1, 5,
        1, 1, 39, 24, 227, 102, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
    ];
    set_platform();
    let app = SheetsApp::new().expect("create SheetsApp");
    let mut sheet = Sheet::new("embedded");
    let mut object =
        loom_sheets_core::SheetObject::image(CellRef { row: 0, col: 0 }, "missing.png")
            .expect("image object");
    object.embedded = Some(PNG_BYTES.to_vec().into());
    sheet.objects.push(object);

    project_sheet(&app, &sheet);

    let image = app
        .get_object_views()
        .row_data(0)
        .expect("projected image")
        .image;
    assert_eq!(image.size().width, 1);
    assert_eq!(image.size().height, 1);
}

#[test]
fn object_gestures_are_live_previewed_and_committed_as_one_undoable_change() {
    set_platform();
    let app = SheetsApp::new().expect("create SheetsApp");
    let dialogs = Rc::new(loom_desktop::ScriptedFileDialogs::new([], []));
    let state = Rc::new(GuiState::new(
        starter_workbook(),
        None,
        dialogs,
        FileFilter::new("Workbook", ["loomtable"]).expect("filter"),
        FileFilter::new("CSV", ["csv"]).expect("filter"),
        FileFilter::new("CSV", ["csv"]).expect("filter"),
        FileFilter::new("Excel", ["xlsx"]).expect("filter"),
    ));
    let menu_service = std::sync::Arc::new(NativeMenuBar::new());
    register_history_actions(&app, &state, &menu_service);
    object_actions::register_object_actions(&app, &state, &menu_service);
    app.set_grid_viewport_width(640.0);

    let mut sheet = Sheet::new("Objects");
    sheet.objects.push(loom_sheets_core::SheetObject::shape(
        CellRef { row: 0, col: 0 },
        "Movable",
    ));
    state.install_workbook(vec![sheet], 0);
    state.mark_saved();
    project_current(&app, &state);

    app.invoke_object_move_started(0);
    assert_eq!(app.get_selected_object(), 0);
    app.invoke_object_moved(0, 80.0, 24.0);
    assert_eq!(
        state
            .object_gesture
            .borrow()
            .as_ref()
            .map(|gesture| gesture.preview_anchor),
        Some(CellRef { row: 1, col: 1 }),
        "pointer motion updates the visible preview geometry"
    );
    assert_eq!(
        state.current.borrow().objects[0].anchor,
        CellRef { row: 0, col: 0 },
        "live motion must not change the saved worksheet model"
    );
    assert!(state.undo_stack.borrow().is_empty());
    app.invoke_object_move_ended(0);
    assert_eq!(state.undo_stack.borrow().len(), 1);
    assert!(state.is_dirty());
    assert_eq!(
        state.current.borrow().objects[0].anchor,
        CellRef { row: 1, col: 1 },
        "ending the gesture commits the new anchor"
    );

    app.invoke_undo();
    assert!(!state.is_dirty());
    assert_eq!(
        state.current.borrow().objects[0].anchor,
        CellRef { row: 0, col: 0 }
    );

    app.invoke_object_resize_started(0);
    app.invoke_object_resized(0, 100.0, 100.0);
    assert_eq!(
        state
            .object_gesture
            .borrow()
            .as_ref()
            .map(|gesture| (gesture.preview_width, gesture.preview_height)),
        Some((340, 212)),
        "resize motion updates the preview dimensions"
    );
    assert_eq!(
        (
            state.current.borrow().objects[0].width,
            state.current.borrow().objects[0].height
        ),
        (240, 112),
        "resize preview stays outside the saved worksheet model"
    );
    app.invoke_object_resize_ended(0);
    assert_eq!(state.undo_stack.borrow().len(), 1);
    assert!(state.is_dirty());
    assert_eq!(
        (
            state.current.borrow().objects[0].width,
            state.current.borrow().objects[0].height
        ),
        (340, 212)
    );
    app.invoke_undo();
    assert!(!state.is_dirty());
    assert_eq!(
        (
            state.current.borrow().objects[0].width,
            state.current.borrow().objects[0].height
        ),
        (240, 112)
    );
}

#[test]
fn sparse_viewport_projection_tracks_scroll_and_dimensions() {
    set_platform();
    let app = SheetsApp::new().expect("create SheetsApp");
    app.set_grid_viewport_width(360.0);
    app.set_grid_viewport_height(280.0);
    app.set_grid_scroll_x(-180.0);
    app.set_grid_scroll_y(-672.0);

    let mut sheet = Sheet::new("sparse");
    sheet.set_str("AZ1000", "tail");
    let viewport = viewport_from_app(&app, &sheet, None);

    assert_eq!(sheet.dimensions(), SheetDimensions::new(1_000, 52));
    assert_eq!(viewport.first_row, 28);
    assert_eq!(viewport.first_col, 2);
    // Two extra rows and columns are materialized past the viewport edge so a
    // partial first cell never leaves a blank strip while scrolling.
    assert_eq!(viewport.visible_rows, 13);
    assert_eq!(viewport.visible_cols, 7);
    assert!(viewport.contains(CellRef::parse("C29").unwrap()));
    assert!(!viewport.contains(CellRef::parse("B29").unwrap()));
}

#[test]
fn custom_dimensions_drive_viewport_projection_and_offsets() {
    set_platform();
    let app = SheetsApp::new().expect("create SheetsApp");
    app.set_grid_viewport_width(400.0);
    app.set_grid_viewport_height(200.0);
    app.set_grid_scroll_x(-170.0);
    app.set_grid_scroll_y(-50.0);

    let mut sheet = Sheet::new("custom viewport");
    sheet.set_col_width(0, 160.0);
    sheet.set_row_height(0, 48.0);
    sheet.set_str("B2", "target");

    project_sheet_without_reveal(&app, &sheet);

    assert_eq!(app.get_column_headers().row_data(0).as_deref(), Some("B"));
    assert_eq!(app.get_row_headers().row_data(0).as_deref(), Some("2"));
    assert_eq!(app.get_cells().row_data(0).as_deref(), Some("target"));
    assert_eq!(app.get_grid_col_offset(), 160.0);
    assert_eq!(app.get_grid_row_offset(), 48.0);
}

#[test]
fn sparse_tail_scroll_materializes_tail_headers_and_values() {
    set_platform();
    let app = SheetsApp::new().expect("create SheetsApp");
    app.window().set_size(PhysicalSize::new(1280, 800));
    apply_layout_breakpoints(&app, 1280);
    apply_headless_viewport_size(&app, 1280, 800);
    app.set_grid_scroll_y(-23_446.0);

    let mut sheet = Sheet::new("Sparse 1000");
    sheet.set_str("A995", "10");
    sheet.set_str("A996", "20");
    sheet.set_str("A1000", "tail");
    project_sheet_without_reveal(&app, &sheet);

    // Scrolled to where the last used row is the last visible one. Derive the
    // indices from that instead of pinning magic numbers: removing the heading
    // above the grid (UI-32) gave the grid 32 more pixels and two more visible
    // rows.
    let last = 1000;
    let first = last - (last_row_headers() - 1);
    let row_headers = app.get_row_headers();
    assert_eq!(
        row_headers.row_data((1000 - first) as usize).as_deref(),
        Some("1000"),
        "row 1000 must be the last visible row header"
    );
    assert_eq!(
        row_headers.row_data(0).map(|s| s.to_string()),
        Some(first.to_string())
    );
    let cells = app.get_cells();
    let cols = app.get_cols().row_count() as u32;
    assert_eq!(
        cells.row_data(((1000 - first) * cols) as usize).as_deref(),
        Some("tail")
    );
    // The grid keeps 30 rows of tail past the last used row, so the deepest
    // scroll is 720 px further: content height minus viewport height.
    assert!((app.get_grid_scroll_y() + 23_446.0).abs() < 0.1);
    app.set_grid_scroll_y(-26_600.0);
    project_sheet_without_reveal(&app, &sheet);
    assert!((app.get_grid_scroll_y() + 24_166.0).abs() < 0.1);
}

/// The number of row headers a 1280x800 headless viewport materializes. The
/// headless estimate removes the shell chrome, so this follows
/// `apply_headless_viewport_size` rather than the native resize event.
fn last_row_headers() -> u32 {
    24
}

#[test]
fn reverse_shift_extension_keeps_anchor_and_normalizes_range() {
    set_platform();
    let app = SheetsApp::new().expect("create SheetsApp");
    let sheet = starter_workbook();
    let state = state_with_identity(None, "selection");
    *state.current.borrow_mut() = sheet.clone();
    update_selection(
        &app,
        &sheet,
        &evaluate(&sheet),
        CellRef::parse("C3").unwrap(),
    );

    extend_selection(&app, &state, -1, -1);

    assert_eq!(app.get_selected_cell().as_str(), "B2");
    assert_eq!(app.get_selection_anchor_row(), 2);
    assert_eq!(app.get_selection_anchor_col(), 2);
    assert_eq!(app.get_selection_range().as_str(), "B2:C3");
    assert_eq!(app.get_selection_count(), 4);

    // Moving back through the anchor contracts the range without
    // changing which cell was the original anchor.
    extend_selection(&app, &state, 1, 1);
    assert_eq!(app.get_selected_cell().as_str(), "C3");
    assert_eq!(app.get_selection_anchor_row(), 2);
    assert_eq!(app.get_selection_anchor_col(), 2);
    assert_eq!(app.get_selection_range().as_str(), "C3");
    assert_eq!(app.get_selection_count(), 1);
}

#[test]
fn fill_down_records_one_undo_operation_and_restores_sparse_cells() {
    let mut sheet = Sheet::new("fill");
    sheet.set_str("A1", "10");
    sheet.set_str("A2", "20");
    let mut undo = Vec::new();
    let mut redo = Vec::new();
    let selection =
        GridSelection::new(CellRef::parse("A1").unwrap(), CellRef::parse("A2").unwrap());

    assert!(fill_selection_down(
        &mut sheet, &mut undo, &mut redo, selection
    ));
    assert_eq!(undo.len(), 1);
    assert_eq!(sheet.raw(CellRef::parse("A3").unwrap()), Some("10"));
    assert_eq!(sheet.raw(CellRef::parse("A4").unwrap()), Some("20"));

    let previous = undo.pop().expect("fill undo operation");
    previous.revert(&mut sheet);
    assert_eq!(sheet.raw(CellRef::parse("A3").unwrap()), None);
    assert_eq!(sheet.raw(CellRef::parse("A4").unwrap()), None);
    assert!(!fill_selection_down(
        &mut sheet,
        &mut undo,
        &mut redo,
        GridSelection::new(CellRef::parse("A1").unwrap(), CellRef::parse("A1").unwrap()),
    ));
}

#[test]
fn selection_announcement_and_inspector_values_follow_live_cell_state() {
    set_platform();
    let app = SheetsApp::new().expect("create SheetsApp");
    let mut sheet = Sheet::new("live");
    sheet.set_str("A1", "2");
    sheet.set_str("B1", "=A1+1");
    let values = evaluate(&sheet);

    update_selection_range(
        &app,
        &sheet,
        &values,
        GridSelection::new(CellRef::parse("B1").unwrap(), CellRef::parse("B1").unwrap()),
    );
    assert_eq!(app.get_selection_value().as_str(), "3");
    assert_eq!(
        app.get_selection_announcement().as_str(),
        "B1 selected; value: 3; formula: =A1+1"
    );
    assert_eq!(app.get_selection_formula().as_str(), "=A1+1");

    project_sheet(&app, &sheet);
    assert_eq!(app.get_sheet_name().as_str(), "live");
    assert_eq!(app.get_table_rows_label().as_str(), "1");
    assert_eq!(app.get_table_cols_label().as_str(), "2");
    assert_eq!(app.get_selection_value().as_str(), "3");
}

#[test]
fn inspector_search_filters_worksheet_and_cell_sections() {
    assert_eq!(inspector_section_visibility(""), (true, true));
    assert_eq!(inspector_section_visibility(" worksheet "), (true, false));
    assert_eq!(
        inspector_section_visibility("worksheet name"),
        (true, false)
    );
    assert_eq!(inspector_section_visibility("table"), (true, false));
    assert_eq!(inspector_section_visibility(" rows "), (true, false));
    assert_eq!(inspector_section_visibility("formula"), (false, true));
    for label in [
        "font style",
        "bold",
        "italic",
        "underline",
        "font size",
        "font size in points",
        "points",
        "text colour",
        "text color",
        "wrap text",
        "border",
        "borders",
        "fill",
        "data format",
        "number format",
        "general",
        "number",
        "currency",
        "percent",
        "percentage",
        "decimal places",
        "decimals",
        "decimals count",
        "alignment",
        "left",
        "center",
        "right",
        "row height",
        "column width",
        "selected row height",
        "selected column width",
        "selected range",
        "displayed value",
        "raw formula",
    ] {
        assert_eq!(
            inspector_section_visibility(label),
            (false, true),
            "{label}"
        );
    }
    assert_eq!(
        inspector_section_visibility("does-not-exist"),
        (false, false)
    );
}

#[test]
fn inspector_search_switches_context_and_preserves_selection() {
    set_platform();
    let app = SheetsApp::new().expect("create SheetsApp");
    inspector_search::wire(&app);
    app.set_selection_range("B3".into());
    app.set_inspector_tab(0);
    app.set_inspector_search("font".into());
    app.invoke_inspector_search_edited("font".into());
    assert_eq!(app.get_inspector_tab(), 1);
    assert!(app.get_inspector_show_cell());
    assert!(!app.get_inspector_show_table());
    app.set_inspector_search("".into());
    app.invoke_inspector_search_edited("".into());
    assert_eq!(app.get_selection_range(), "B3");
    assert!(app.get_inspector_show_cell());
    assert!(app.get_inspector_show_table());
}

#[test]
fn inspector_context_switch_only_exposes_the_selected_context() {
    assert_eq!(inspector_tab_index(-1), 0);
    assert_eq!(inspector_tab_index(0), 0);
    assert_eq!(inspector_tab_index(1), 1);
    assert_eq!(inspector_tab_index(4), 1);

    assert!(inspector_context_matches(0, "rows"));
    assert!(!inspector_context_matches(1, "rows"));
    assert!(!inspector_context_matches(0, "formula"));
    assert!(inspector_context_matches(1, "formula"));
    assert!(!inspector_context_matches(1, "unknown"));
}

#[test]
fn focused_grid_routes_arrow_keys_to_selection_navigation() {
    set_platform();
    let app = SheetsApp::new().expect("create SheetsApp");
    let calls = Rc::new(std::cell::Cell::new((0, 0)));
    let calls_ref = calls.clone();
    app.on_navigate_selection(move |row_delta, col_delta| {
        calls_ref.set((row_delta, col_delta));
    });

    app.invoke_focus_grid();
    app.window()
        .dispatch_event(slint::platform::WindowEvent::KeyPressed {
            text: slint::platform::Key::DownArrow.into(),
        });
    assert_eq!(calls.get(), (1, 0));

    app.window()
        .dispatch_event(slint::platform::WindowEvent::KeyPressed {
            text: slint::platform::Key::RightArrow.into(),
        });
    assert_eq!(calls.get(), (0, 1));
}

#[test]
fn focused_grid_starts_formula_edits_and_tab_navigates_selection() {
    set_platform();
    let app = SheetsApp::new().expect("create SheetsApp");
    app.set_selection_formula("=A1+1".into());
    let app_ref = app.as_weak();
    app.on_begin_edit(move |initial_text| {
        if let Some(app) = app_ref.upgrade() {
            app.set_formula_edit_buffer(initial_text);
            app.invoke_focus_formula_bar();
        }
    });
    let cancels = Rc::new(std::cell::Cell::new(0));
    let cancels_ref = cancels.clone();
    app.on_cancel_selected_cell(move || cancels_ref.set(cancels_ref.get() + 1));
    app.invoke_focus_grid();
    app.window()
        .dispatch_event(slint::platform::WindowEvent::KeyPressed {
            text: slint::platform::Key::Return.into(),
        });
    assert_eq!(app.get_formula_edit_buffer().as_str(), "=A1+1");

    app.window()
        .dispatch_event(slint::platform::WindowEvent::KeyPressed {
            text: slint::platform::Key::Escape.into(),
        });
    assert_eq!(cancels.get(), 1);

    app.invoke_focus_grid();
    app.window()
        .dispatch_event(slint::platform::WindowEvent::KeyPressed { text: "x".into() });
    assert_eq!(app.get_formula_edit_buffer().as_str(), "x");

    let moves = Rc::new(std::cell::Cell::new((0, 0)));
    let moves_ref = moves.clone();
    app.on_navigate_selection(move |row_delta, col_delta| {
        moves_ref.set((row_delta, col_delta));
    });
    app.invoke_focus_grid();
    app.window()
        .dispatch_event(slint::platform::WindowEvent::KeyPressed {
            text: slint::platform::Key::Tab.into(),
        });
    assert_eq!(moves.get(), (0, 1));
}

#[test]
fn focused_grid_rejects_non_printable_edit_keys() {
    set_platform();
    let app = SheetsApp::new().expect("create SheetsApp");
    let begins = Rc::new(std::cell::Cell::new(0));
    let begins_ref = begins.clone();
    app.on_begin_edit(move |_| begins_ref.set(begins_ref.get() + 1));
    let moves = Rc::new(std::cell::Cell::new((0, 0)));
    let moves_ref = moves.clone();
    app.on_navigate_selection(move |row_delta, col_delta| {
        moves_ref.set((row_delta, col_delta));
    });

    // F1 is deliberately absent: it is a global shortcut that opens the
    // command palette, which the next block covers.
    for text in [
        slint::platform::Key::Backspace.into(),
        slint::platform::Key::Delete.into(),
        slint::platform::Key::Insert.into(),
    ] {
        app.invoke_focus_grid();
        app.window()
            .dispatch_event(slint::platform::WindowEvent::KeyPressed { text });
    }
    assert_eq!(begins.get(), 0);
    assert_eq!(moves.get(), (0, 0));

    app.invoke_focus_grid();
    app.window()
        .dispatch_event(slint::platform::WindowEvent::KeyPressed {
            text: slint::platform::Key::Backtab.into(),
        });
    assert_eq!(begins.get(), 0);
    assert_eq!(moves.get(), (0, -1));

    // F1 opens the command palette, so the grid sits behind an overlay that
    // owns the keyboard: focusing it again must not let it navigate.
    let navigated = moves.get();
    app.window()
        .dispatch_event(slint::platform::WindowEvent::KeyPressed {
            text: slint::platform::Key::F1.into(),
        });
    app.invoke_focus_grid();
    app.window()
        .dispatch_event(slint::platform::WindowEvent::KeyPressed {
            text: slint::platform::Key::Backtab.into(),
        });
    assert_eq!(
        moves.get(),
        navigated,
        "the grid must stay behind the palette"
    );
    assert_eq!(begins.get(), 0);
}

#[test]
fn page_home_and_ctrl_end_keys_move_by_more_than_a_cell() {
    use crate::grid_navigation::{EDGE, PAGE};
    set_platform();
    let app = SheetsApp::new().expect("create SheetsApp");
    let moves = Rc::new(std::cell::Cell::new((0, 0)));
    let moves_ref = moves.clone();
    app.on_navigate_selection(move |row_delta, col_delta| {
        moves_ref.set((row_delta, col_delta));
    });
    let press = |key: slint::platform::Key, control: bool| {
        app.invoke_focus_grid();
        if control {
            app.window()
                .dispatch_event(slint::platform::WindowEvent::KeyPressed {
                    text: slint::platform::Key::Control.into(),
                });
        }
        app.window()
            .dispatch_event(slint::platform::WindowEvent::KeyPressed { text: key.into() });
        if control {
            app.window()
                .dispatch_event(slint::platform::WindowEvent::KeyReleased {
                    text: slint::platform::Key::Control.into(),
                });
        }
        moves.get()
    };
    assert_eq!(press(slint::platform::Key::PageDown, false), (PAGE, 0));
    assert_eq!(press(slint::platform::Key::PageUp, false), (-PAGE, 0));
    assert_eq!(press(slint::platform::Key::Home, false), (0, -EDGE));
    assert_eq!(press(slint::platform::Key::Home, true), (-EDGE, -EDGE));
    assert_eq!(press(slint::platform::Key::End, true), (EDGE, EDGE));
}

#[test]
fn plain_page_up_after_shift_page_down_moves_a_page_up_from_the_anchor() {
    use crate::grid_navigation::PAGE;
    let (app, state) = super::grid_pointer_tests::projected(&[("A1", "x")]);
    crate::tab_run::register_navigation(&app, &state);
    crate::wire_selection_extension(&app, &state);
    app.invoke_navigate_selection(99, 0);
    let start = crate::selection_from_app(&app);
    app.invoke_extend_selection(PAGE, 0);
    let extended = crate::selection_from_app(&app);
    assert_eq!(
        extended.anchor, start.anchor,
        "Shift+Page Down keeps the anchor"
    );
    let page = extended.focus.row - extended.anchor.row;
    assert!(page > 0, "a page has rows");
    app.invoke_navigate_selection(-PAGE, 0);
    let after = crate::selection_from_app(&app);
    assert_eq!(
        after.anchor, after.focus,
        "a plain move collapses the selection"
    );
    assert_eq!(
        after.focus.row,
        start.anchor.row.saturating_sub(page),
        "plain Page Up moves one page up from where the selection began"
    );
}

#[test]
fn the_high_contrast_active_cell_ring_is_three_pixels_and_stands_off_the_gridline() {
    fn channel(c: u8) -> f64 {
        let c = f64::from(c) / 255.0;
        if c <= 0.03928 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    }
    fn luminance(p: [u8; 4]) -> f64 {
        0.2126 * channel(p[0]) + 0.7152 * channel(p[1]) + 0.0722 * channel(p[2])
    }
    fn contrast(a: [u8; 4], b: [u8; 4]) -> f64 {
        let (la, lb) = (luminance(a), luminance(b));
        (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
    }
    let (app, state) =
        super::grid_pointer_tests::projected(&[("A1", "a"), ("B1", "b"), ("A2", "c"), ("B2", "d")]);
    crate::tab_run::register_navigation(&app, &state);
    crate::apply_theme(&app, "high-contrast");
    app.invoke_navigate_selection(1, 1);
    crate::project_current(&app, &state);
    let image = snapshot_component(&app, 1280.0, 800.0, 1.0).expect("render");
    let cell =
        i_slint_backend_testing::ElementHandle::find_by_accessible_label(&app, "B2, value d")
            .next()
            .expect("the active cell");
    let origin = cell.absolute_position();
    let x = origin.x.round() as u32;
    let y = (origin.y + cell.size().height / 2.0).round() as u32;
    let px = |dx: u32| image.get_pixel(x + dx, y).0;
    let (outer, inner, second, fill) = (px(0), px(1), px(2), px(3));
    let gridline = [0x7c, 0x85, 0x99, 255];
    assert!(
        luminance(inner) > 0.9 && luminance(second) > 0.9,
        "the ink ring is two pixels: {inner:?} {second:?}"
    );
    assert!(
        luminance(fill) < 0.05,
        "the cell interior is outside the ring: {fill:?}"
    );
    assert!(
        contrast(outer, gridline) >= 3.0,
        "the outer ring must contrast 3:1 with the black gridline: {outer:?}"
    );
    assert!(
        contrast(outer, inner) >= 3.0,
        "the two rings must contrast 3:1: {outer:?} {inner:?}"
    );
}

#[test]
fn typed_history_undo_redo_restores_exact_raw_values() {
    let mut sheet = Sheet::new("history");
    let cell = CellRef::parse("A1").unwrap();
    sheet.set_raw(cell, "old");
    let mut undo = Vec::new();
    let mut redo = Vec::new();

    assert!(commit_formula_edit(
        &mut sheet, &mut undo, &mut redo, cell, ""
    ));
    assert_eq!(sheet.raw(cell), Some(""));
    let edit = undo.pop().expect("typed edit");
    edit.revert(&mut sheet);
    assert_eq!(sheet.raw(cell), Some("old"));
    redo.push(edit);
    let edit = redo.pop().expect("redo edit");
    edit.apply(&mut sheet);
    assert_eq!(sheet.raw(cell), Some(""));

    let absent = CellRef::parse("B1").unwrap();
    assert!(commit_formula_edit(
        &mut sheet, &mut undo, &mut redo, absent, ""
    ));
    assert_eq!(sheet.raw(absent), Some(""));
    undo.pop().expect("absent edit").revert(&mut sheet);
    assert_eq!(sheet.raw(absent), None);
}

#[test]
fn quick_formula_insert_evaluation() {
    let mut sheet = Sheet::new("test");
    for (c, v) in [
        ("A1", "10"),
        ("A2", "20"),
        ("A3", "30"),
        ("A4", "40"),
        ("A5", "50"),
    ] {
        sheet.set_str(c, v);
    }

    let target = CellRef::parse("B1").unwrap();
    let mut undo = Vec::new();
    let mut redo = Vec::new();

    assert!(commit_formula_edit(
        &mut sheet,
        &mut undo,
        &mut redo,
        target,
        "=SUM(A1:A5)",
    ));

    let vals = evaluate(&sheet);
    assert_eq!(vals.get(&target), Some(&Value::Number(150.0)));
}

#[test]
fn typing_is_mirrored_inside_the_active_cell() {
    set_platform();
    let app = SheetsApp::new().expect("create SheetsApp");
    app.window().set_size(PhysicalSize::new(1280, 800));
    apply_layout_breakpoints(&app, 1280);
    apply_headless_viewport_size(&app, 1280, 800);
    project_sheet(&app, &Sheet::new("Empty"));

    let cell_pixels = |image: &image::RgbaImage| -> Vec<[u8; 4]> {
        // Only A1's pixels: below the pinned column header, right of the row
        // header, and clear of the formula bar so its own text cannot count.
        let mut pixels = Vec::new();
        for y in 178..198 {
            for x in 38..114 {
                pixels.push(image.get_pixel(x, y).0);
            }
        }
        pixels
    };
    let idle = snapshot_component(&app, 1280.0, 800.0, 1.0).expect("idle frame");
    app.set_is_editing(true);
    app.set_formula_edit_buffer("typed text".into());
    let editing = snapshot_component(&app, 1280.0, 800.0, 1.0).expect("editing frame");
    assert_ne!(
        cell_pixels(&idle),
        cell_pixels(&editing),
        "the active cell must show the text being typed"
    );
}

#[test]
fn grid_edit_caret_sits_at_the_mirrored_formula_bar_cursor_position() {
    set_platform();
    // The caret blink is a wall-clock timer otherwise; freeze the UI clock so
    // the blink phase only changes when the test advances it.
    loom_test_support::capture::freeze_clock();
    let app = SheetsApp::new().expect("create SheetsApp");
    app.window().set_size(PhysicalSize::new(1280, 800));
    apply_layout_breakpoints(&app, 1280);
    apply_headless_viewport_size(&app, 1280, 800);
    project_sheet(&app, &Sheet::new("Empty"));

    // Longest run of ink-dark pixels down one column inside A1 (the same
    // region the mirror test samples). A glyph stem is at most ~13px at the
    // default 14px cell font; the 2px caret is ~17px tall, so a run of 14+
    // identifies the caret column.
    let caret_column = |image: &image::RgbaImage| -> (u32, u32) {
        let mut best = (0u32, 0u32);
        for x in 38..114u32 {
            let mut run = 0u32;
            for y in 178..198u32 {
                let px = image.get_pixel(x, y).0;
                if px[0] < 100 && px[1] < 100 && px[2] < 100 {
                    run += 1;
                    if run > best.1 {
                        best = (x, run);
                    }
                } else {
                    run = 0;
                }
            }
        }
        best
    };

    let idle = snapshot_component(&app, 1280.0, 800.0, 1.0).expect("idle frame");
    let (idle_x, idle_run) = caret_column(&idle);
    assert!(
        idle_run < 14,
        "idle A1 must have no caret-like column, found run {idle_run} at x={idle_x}"
    );

    app.set_is_editing(true);
    app.set_formula_edit_buffer("typed text".into());
    // A1 spans x=36..116 (36px band + 80px column); mirror text starts at
    // +8px. caret-x is measured at the 13px formula font, the cell renders
    // at 14px: 13 formula px mirror to 14 cell px, 39 to 42.
    app.global::<FormulaAssist>().set_caret_x(13.0);
    let first = snapshot_component(&app, 1280.0, 800.0, 1.0).expect("first caret frame");
    let (first_x, first_run) = caret_column(&first);
    assert!(
        first_run >= 14,
        "editing A1 must draw a caret column, longest run was {first_run} at x={first_x}"
    );
    assert!(
        (56..=61).contains(&first_x),
        "caret at 13 formula px must sit near x=58, found x={first_x}"
    );

    app.global::<FormulaAssist>().set_caret_x(39.0);
    let second = snapshot_component(&app, 1280.0, 800.0, 1.0).expect("second caret frame");
    let (second_x, second_run) = caret_column(&second);
    assert!(
        second_run >= 14,
        "moved caret must still draw, longest run was {second_run} at x={second_x}"
    );
    assert!(
        (84..=89).contains(&second_x),
        "caret at 39 formula px must sit near x=86, found x={second_x}"
    );
    assert!(
        second_x > first_x + 20,
        "caret must follow the formula-bar cursor: {first_x} -> {second_x}"
    );
}

#[test]
fn grid_edit_caret_follows_the_native_formula_bar_cursor() {
    // Companion to the geometry test above: this one never sets
    // FormulaAssist.caret-x directly. It focuses the real formula input,
    // moves its native cursor by typing, and checks the grid caret
    // follows — so the cursor-change publishing path (controls.slint ->
    // sheet_bars.slint) stays covered end to end.
    use i_slint_backend_testing::{AccessibleRole, ElementHandle};
    use slint::platform::{PointerEventButton, WindowEvent};

    set_platform();
    // The caret blink is a wall-clock timer otherwise; freeze the UI clock so
    // the blink phase only changes when the test advances it.
    loom_test_support::capture::freeze_clock();
    let app = SheetsApp::new().expect("create SheetsApp");
    app.window().set_size(PhysicalSize::new(1280, 800));
    apply_layout_breakpoints(&app, 1280);
    apply_headless_viewport_size(&app, 1280, 800);
    project_sheet(&app, &Sheet::new("Empty"));
    let _ = snapshot_component(&app, 1280.0, 800.0, 1.0).expect("lay out the window");

    let fields: Vec<_> = ElementHandle::find_by_accessible_label(&app, "Formula bar")
        .filter(|e| e.accessible_role() == Some(AccessibleRole::TextInput))
        .collect();
    assert_eq!(fields.len(), 1, "one formula bar text input");
    let (pos, size) = (fields[0].absolute_position(), fields[0].size());
    let point = slint::LogicalPosition::new(pos.x + size.width / 2.0, pos.y + size.height / 2.0);
    let window = app.window();
    window.dispatch_event(WindowEvent::PointerMoved { position: point });
    window.dispatch_event(WindowEvent::PointerPressed {
        position: point,
        button: PointerEventButton::Left,
    });
    window.dispatch_event(WindowEvent::PointerReleased {
        position: point,
        button: PointerEventButton::Left,
    });
    slint::platform::update_timers_and_animations();

    let caret_column = |image: &image::RgbaImage| -> (u32, u32) {
        let mut best = (0u32, 0u32);
        for x in 38..114u32 {
            let mut run = 0u32;
            for y in 178..198u32 {
                let px = image.get_pixel(x, y).0;
                if px[0] < 100 && px[1] < 100 && px[2] < 100 {
                    run += 1;
                    if run > best.1 {
                        best = (x, run);
                    }
                } else {
                    run = 0;
                }
            }
        }
        best
    };

    app.set_is_editing(true);
    app.set_formula_edit_buffer("typed text".into());
    let before = snapshot_component(&app, 1280.0, 800.0, 1.0).expect("caret-at-start frame");
    let (before_x, before_run) = caret_column(&before);
    assert!(
        before_run >= 14,
        "editing A1 must draw a caret column, longest run was {before_run} at x={before_x}"
    );

    // Type one character into the focused formula input: its native
    // cursor advances and must publish a new caret-x on its own.
    window.dispatch_event(WindowEvent::KeyPressed { text: "x".into() });
    window.dispatch_event(WindowEvent::KeyReleased { text: "x".into() });
    slint::platform::update_timers_and_animations();
    let published_x = app.global::<FormulaAssist>().get_caret_x();
    assert!(
        published_x > 0.0,
        "typing in the formula bar must publish caret-x without the test setting it, got {published_x}"
    );

    let after = snapshot_component(&app, 1280.0, 800.0, 1.0).expect("caret-moved frame");
    let (after_x, after_run) = caret_column(&after);
    assert!(
        after_run >= 14,
        "moved caret must still draw, longest run was {after_run} at x={after_x}"
    );
    assert!(
        after_x > before_x + 3,
        "grid caret must follow the native formula cursor: {before_x} -> {after_x}"
    );
}

#[test]
fn grid_edit_caret_sits_in_the_merged_cell_mirror_at_the_scaled_cursor_position() {
    set_platform();
    // The caret blink is a wall-clock timer otherwise; freeze the UI clock so
    // the blink phase only changes when the test advances it.
    loom_test_support::capture::freeze_clock();
    let app = SheetsApp::new().expect("create SheetsApp");
    app.window().set_size(PhysicalSize::new(1280, 800));
    apply_layout_breakpoints(&app, 1280);
    apply_headless_viewport_size(&app, 1280, 800);
    let a1 = CellRef::parse("A1").unwrap();
    let mut sheet = Sheet::new("Merged caret");
    sheet.set_str("A1", "Merged");
    assert!(sheet.merge_cells(loom_sheets_core::CellRange::parse("A1:B1").unwrap()));
    project_sheet(&app, &sheet);
    assert_eq!(
        app.global::<CellRichFormat>()
            .get_merged_views()
            .row_count(),
        1,
        "setup must project the A1:B1 merged view"
    );

    // Same caret-column probe as the normal-cell caret test, widened to the
    // merged area: A1:B1 spans x=36..196 (36px band + two 80px columns).
    let caret_column = |image: &image::RgbaImage| -> (u32, u32) {
        let mut best = (0u32, 0u32);
        for x in 38..194u32 {
            let mut run = 0u32;
            for y in 178..198u32 {
                let px = image.get_pixel(x, y).0;
                if px[0] < 100 && px[1] < 100 && px[2] < 100 {
                    run += 1;
                    if run > best.1 {
                        best = (x, run);
                    }
                } else {
                    run = 0;
                }
            }
        }
        best
    };
    let editing_frame = |app: &SheetsApp, caret_x: f32| {
        app.set_is_editing(true);
        app.set_formula_edit_buffer("typed text".into());
        app.global::<FormulaAssist>().set_caret_x(caret_x);
        snapshot_component(app, 1280.0, 800.0, 1.0).expect("editing merged frame")
    };

    let idle = snapshot_component(&app, 1280.0, 800.0, 1.0).expect("idle frame");
    let (idle_x, idle_run) = caret_column(&idle);
    assert!(
        idle_run < 14,
        "idle merged cell must have no caret-like column, found run {idle_run} at x={idle_x}"
    );

    // Left-aligned (default for text): 13 formula px at 13px mirror to 14
    // cell px from the +8px mirror inset, exactly as in the normal cell.
    let (left_x, left_run) = caret_column(&editing_frame(&app, 13.0));
    assert!(
        left_run >= 14,
        "editing merged cell must draw a caret column, longest run was {left_run} at x={left_x}"
    );
    assert!(
        (56..=61).contains(&left_x),
        "merged caret at 13 formula px must sit near x=58, found x={left_x}"
    );

    // The clamp is the merged text area, not one cell's: a cursor past the
    // end pins at the merged area's right inset (36 + 8 + (160 - 18) = 186),
    // well past where a single 80px cell would clamp (x=106).
    let (clamp_x, clamp_run) = caret_column(&editing_frame(&app, 200.0));
    assert!(
        clamp_run >= 14,
        "clamped merged caret must still draw, longest run was {clamp_run} at x={clamp_x}"
    );
    assert!(
        (184..=189).contains(&clamp_x),
        "merged caret must clamp near x=186, found x={clamp_x}"
    );

    // Centre alignment shifts the mirror text, so the caret shifts with it
    // and still tracks caret-x by the scaled amount.
    sheet.set_cell_alignment(a1, loom_sheets_core::CellAlignment::Center);
    project_sheet(&app, &sheet);
    let (centre_x, centre_run) = caret_column(&editing_frame(&app, 0.0));
    assert!(
        centre_run >= 14,
        "centre-aligned merged caret must draw, longest run was {centre_run} at x={centre_x}"
    );
    assert!(
        centre_x > left_x + 15,
        "centre caret at 0 must sit right of the left caret at 13px, found x={centre_x}"
    );
    let (centre_moved_x, centre_moved_run) = caret_column(&editing_frame(&app, 13.0));
    assert!(
        centre_moved_run >= 14,
        "moved centre caret must still draw, longest run was {centre_moved_run} at x={centre_moved_x}"
    );
    assert!(
        (10..=18).contains(&(centre_moved_x as i32 - centre_x as i32)),
        "centre caret must follow caret-x by ~14px: {centre_x} -> {centre_moved_x}"
    );

    // Right alignment shifts the mirror text to the area's right edge.
    sheet.set_cell_alignment(a1, loom_sheets_core::CellAlignment::Right);
    project_sheet(&app, &sheet);
    let (right_x, right_run) = caret_column(&editing_frame(&app, 0.0));
    assert!(
        right_run >= 14,
        "right-aligned merged caret must draw, longest run was {right_run} at x={right_x}"
    );
    assert!(
        right_x > centre_moved_x + 20,
        "right caret at 0 must sit right of the centre caret, found x={right_x}"
    );
}

#[test]
fn a_pointer_click_on_a_cell_reports_that_cell() {
    use slint::platform::{PointerEventButton, WindowEvent};
    set_platform();
    let app = SheetsApp::new().expect("create SheetsApp");
    app.window().set_size(PhysicalSize::new(1280, 800));
    apply_layout_breakpoints(&app, 1280);
    apply_headless_viewport_size(&app, 1280, 800);
    project_sheet(&app, &Sheet::new("Empty"));
    snapshot_component(&app, 1280.0, 800.0, 1.0).expect("lay out the window");

    let clicked = Rc::new(std::cell::Cell::new(None));
    {
        let clicked = clicked.clone();
        app.on_cell_clicked(move |row, col| clicked.set(Some((row, col))));
    }
    // Blank cells are not exposed one by one, so C3 is found from its headers:
    // the "Column C" header gives its x range and the "Row 3" header its y range.
    let find = |label: &str| {
        i_slint_backend_testing::ElementHandle::find_by_accessible_label(&app, label)
            .next()
            .unwrap_or_else(|| panic!("{label} is in the accessibility tree"))
    };
    let (column, row) = (find("Column C"), find("Row 3"));
    let (cx, cy) = (column.absolute_position(), row.absolute_position());
    let (cs, rs) = (column.size(), row.size());
    let (position, size) = (
        slint::LogicalPosition::new(cx.x, cy.y),
        slint::LogicalSize::new(cs.width, rs.height),
    );
    let point = slint::LogicalPosition::new(
        position.x + size.width / 2.0,
        position.y + size.height / 2.0,
    );
    eprintln!("CLICK cell at {position:?} size {size:?} -> {point:?}");
    let window = app.window();
    window.dispatch_event(WindowEvent::PointerMoved { position: point });
    window.dispatch_event(WindowEvent::PointerPressed {
        position: point,
        button: PointerEventButton::Left,
    });
    // Let the delayed press fire, as a real click's duration would.
    std::thread::sleep(std::time::Duration::from_millis(250));
    slint::platform::update_timers_and_animations();
    window.dispatch_event(WindowEvent::PointerReleased {
        position: point,
        button: PointerEventButton::Left,
    });

    assert_eq!(
        clicked.get(),
        Some((2, 2)),
        "clicking C3 must select row 2, column 2"
    );
}
