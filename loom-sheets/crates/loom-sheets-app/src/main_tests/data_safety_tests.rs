//! Regressions for the data-loss findings tracked in issue #231.
use super::*;
use loom_sheets_core::{CellRange, SheetChart, SheetTable};

fn at(a1: &str) -> CellRef {
    CellRef::parse(a1).expect("A1 reference")
}

fn span(a: &str, b: &str) -> CellRange {
    CellRange::new(at(a), at(b))
}

/// Metadata sitting at `C5:D7`, clear of row 1 and column A.
fn sheet_with_metadata() -> Sheet {
    let mut sheet = Sheet::new("meta");
    sheet.set_str("C5", "Name");
    sheet.set_str("D5", "Value");
    sheet.set_str("C6", "a");
    sheet.set_str("D6", "1");
    sheet.chart = Some(SheetChart {
        kind: loom_sheets_core::ChartKind::Bar,
        title: "Totals".into(),
        cat_col: 2,
        val_col: 3,
        extra_val_cols: Vec::new(),
        start_row: 5,
        end_row: Some(6),
        show_legend: true,
        x_axis_label: "x".into(),
        y_axis_label: "y".into(),
        series_name: "Net".into(),
        bounds: None,
    });
    sheet.annotations.notes.insert(at("C6"), "note".into());
    sheet.annotations.print_area = Some(span("C5", "D7"));
    sheet.named_ranges.insert("TOTALS".into(), span("D6", "D7"));
    sheet.set_validation(
        span("C6", "C7"),
        loom_sheets_core::DataValidationRule::new(
            loom_sheets_core::ValidationCriteria::List(vec!["a".to_string()]),
            "pick a",
        ),
    );
    sheet.merged_ranges.push(span("C7", "D7"));
    sheet
        .conditional_rules
        .push(loom_sheets_core::CellConditionalRule {
            range: span("D6", "D7"),
            operator: loom_sheets_core::ConditionalOperator::GreaterThan,
            value: "0".into(),
            fill: loom_sheets_core::style::FillColor::Blue,
            text_color: None,
        });
    sheet.tables.push(SheetTable {
        id: "t1".into(),
        name: "Table 1".into(),
        start_row: 4,
        start_col: 2,
        rows: 3,
        cols: 2,
        style: Default::default(),
        show_title: true,
        alternating_rows: true,
        header_rows: 1,
        header_cols: 0,
        footer_rows: 0,
    });
    sheet
}

#[test]
fn deleting_a_row_keeps_and_moves_sheet_metadata() {
    let after = delete_row(&sheet_with_metadata(), 0).expect("delete row 1");
    let chart = after.chart.expect("chart survives");
    assert_eq!((chart.start_row, chart.end_row), (4, Some(5)));
    assert_eq!(chart.series_name, "Net");
    assert_eq!(
        after.annotations.notes.get(&at("C5")).map(String::as_str),
        Some("note")
    );
    assert_eq!(after.annotations.print_area, Some(span("C4", "D6")));
    assert_eq!(after.named_ranges.get("TOTALS"), Some(&span("D5", "D6")));
    assert_eq!(after.validations[0].range, span("C5", "C6"));
    assert_eq!(after.merged_ranges, vec![span("C6", "D6")]);
    assert_eq!(after.conditional_rules[0].range, span("D5", "D6"));
    assert_eq!((after.tables[0].start_row, after.tables[0].rows), (3, 3));
}

#[test]
fn deleting_a_column_keeps_and_moves_sheet_metadata() {
    let after = delete_col(&sheet_with_metadata(), 0).expect("delete column A");
    let chart = after.chart.expect("chart survives");
    assert_eq!((chart.cat_col, chart.val_col), (1, 2));
    assert_eq!(
        after.annotations.notes.get(&at("B6")).map(String::as_str),
        Some("note")
    );
    assert_eq!(after.named_ranges.get("TOTALS"), Some(&span("C6", "C7")));
    assert_eq!(after.validations[0].range, span("B6", "B7"));
    assert_eq!(after.merged_ranges, vec![span("B7", "C7")]);
    assert_eq!(after.conditional_rules[0].range, span("C6", "C7"));
    assert_eq!((after.tables[0].start_col, after.tables[0].cols), (1, 2));
}

#[test]
fn deleting_the_rows_something_covers_removes_only_that_item() {
    // Row 7 holds the whole merge; everything else just shrinks.
    let after = delete_row(&sheet_with_metadata(), 6).expect("delete row 7");
    assert!(after.merged_ranges.is_empty());
    assert_eq!(after.named_ranges.get("TOTALS"), Some(&span("D6", "D6")));
    assert_eq!((after.tables[0].rows, after.tables[0].header_rows), (2, 1));
    assert_eq!(after.chart.expect("chart survives").end_row, Some(5));
    // Losing the value column leaves nothing to plot.
    let after = delete_col(&sheet_with_metadata(), 3).expect("delete column D");
    assert!(after.chart.is_none());
    assert!(
        after.merged_ranges.is_empty(),
        "a one-cell merge is no merge"
    );
}

fn literal_state() -> (SheetsApp, Rc<GuiState>, std::sync::Arc<NativeMenuBar>) {
    set_platform();
    let app = SheetsApp::new().expect("create SheetsApp");
    let state = cross_sheet_state();
    state.current.borrow_mut().set_literal(at("C1"), "=1+1");
    let menu_service = std::sync::Arc::new(NativeMenuBar::new());
    register_sheet_actions(&app, &state, &menu_service);
    crate::data_tools::register_data_tools_actions(&app, &state, &menu_service);
    let tools = app.global::<crate::DataToolsState>();
    tools.set_find_query("1+1".into());
    tools.set_replace_text("2+2".into());
    apply_sheet(&app, &state);
    (app, state, menu_service)
}

#[test]
fn replacing_in_literal_text_never_turns_it_into_a_formula() {
    for (all, workbook) in [(false, false), (true, false), (true, true)] {
        let (app, state, _menu) = literal_state();
        let sheet = state.current.borrow().clone();
        update_selection(&app, &sheet, &evaluate(&sheet), at("C1"));
        let tools = app.global::<crate::DataToolsState>();
        tools.set_find_workbook_scope(workbook);
        if all {
            tools.invoke_replace_all();
        } else {
            tools.invoke_replace_current();
        }
        let current = state.current.borrow();
        let cell = current.cells.get(&at("C1")).expect("C1 kept");
        assert_eq!(cell.raw, "=2+2", "all={all} workbook={workbook}");
        assert!(cell.text, "stays literal: all={all} workbook={workbook}");
    }
}

#[test]
fn every_advertised_template_can_be_created() {
    set_platform();
    let app = SheetsApp::new().expect("create SheetsApp");
    let state = cross_sheet_state();
    let menu_service = std::sync::Arc::new(NativeMenuBar::new());
    register_sheet_actions(&app, &state, &menu_service);

    app.invoke_create_template(26);
    assert_eq!(state.current.borrow().name, crate::template_sheet(26).name);
    assert_eq!(app.get_template_recents().row_data(0), Some(26));
}

#[test]
fn a_recent_workbook_chosen_with_unsaved_changes_is_the_one_opened() {
    set_platform();
    let app = SheetsApp::new().expect("create SheetsApp");
    let state = cross_sheet_state();
    let menu_service = std::sync::Arc::new(NativeMenuBar::new());
    crate::start_hub::wire(&app, &state, &menu_service);
    let path = std::env::temp_dir().join(format!(
        "loom-sheets-recent-{}.loomtable",
        std::process::id()
    ));
    std::fs::write(&path, b"placeholder").expect("write recent workbook");
    state.current.borrow_mut().set_str("C1", "unsaved");
    state.mark_content_dirty();

    app.global::<crate::StartHubState>()
        .invoke_open_recent(path.to_string_lossy().as_ref().into());
    assert!(app.get_save_changes_open(), "asks before replacing");
    crate::open_operations::discard_changes_and_resume(&app, &state, &menu_service);

    assert_eq!(
        app.get_status_left().as_str(),
        format!("Opening {}…", path.display())
    );
    let _ = std::fs::remove_file(path);
}

#[test]
fn deleting_a_row_keeps_formulas_pointing_at_their_data() {
    let mut sheet = Sheet::new("Data");
    sheet.set_str("A3", "5");
    sheet.set_str("B3", "=A3*2");
    sheet.set_literal(at("C3"), "=A3");
    let after = delete_row(&sheet, 0).expect("delete row 1");
    assert_eq!(after.raw(at("B2")), Some("=A2*2"));
    assert_eq!(
        after.raw(at("C2")),
        Some("=A3"),
        "literal text is not a formula"
    );
    assert_eq!(
        evaluate(&after).get(&at("B2")),
        Some(&loom_sheets_core::Value::Number(10.0))
    );
}

#[test]
fn deleting_a_row_updates_formulas_on_other_sheets_and_undoes_as_one_step() {
    set_platform();
    let app = SheetsApp::new().expect("create SheetsApp");
    let state = cross_sheet_state();
    state.current.borrow_mut().set_str("A2", "7");
    state.sheets.borrow_mut()[1].set_str("A3", "=Data!A2");
    let menu_service = std::sync::Arc::new(NativeMenuBar::new());
    register_sheet_actions(&app, &state, &menu_service);
    register_history_actions(&app, &state, &menu_service);
    apply_sheet(&app, &state);
    app.set_selected_cell("A1".into());

    app.invoke_delete_row();
    assert_eq!(
        state.sheets.borrow()[1].raw(at("A3")),
        Some("=Data!A1"),
        "the other sheet follows the moved cell"
    );
    assert_eq!(state.current.borrow().raw(at("A1")), Some("7"));

    app.invoke_undo();
    assert_eq!(state.sheets.borrow()[1].raw(at("A3")), Some("=Data!A2"));
    assert_eq!(state.current.borrow().raw(at("A2")), Some("7"));
}

#[test]
fn deleting_a_line_moves_a_validation_list_source_with_its_target() {
    use loom_sheets_core::{DataValidationRule, ValidationCriteria};
    let source = |sheet: &Sheet| match sheet.validations[..] {
        [ref only] => match only.rule.criteria {
            ValidationCriteria::RangeList(range) => Some((only.range, range)),
            _ => None,
        },
        _ => None,
    };
    let mut sheet = Sheet::new("Data");
    sheet.set_str("G10", "keeps the sheet larger than the deleted lines");
    sheet.set_validation(
        span("C6", "C7"),
        DataValidationRule::new(ValidationCriteria::RangeList(span("E4", "E5")), "pick"),
    );

    let after = delete_row(&sheet, 0).expect("delete row 1");
    assert_eq!(source(&after), Some((span("C5", "C6"), span("E3", "E4"))));
    let after = delete_col(&sheet, 0).expect("delete column A");
    assert_eq!(source(&after), Some((span("B6", "B7"), span("D4", "D5"))));
    let after = delete_col(&sheet, 4).expect("delete the source column");
    assert!(
        after.validations.is_empty(),
        "a list with no source left is dropped"
    );
}

#[test]
fn undoing_a_deletion_keeps_a_later_edit_on_another_tab() {
    set_platform();
    let app = SheetsApp::new().expect("create SheetsApp");
    let state = cross_sheet_state();
    state.current.borrow_mut().set_str("A2", "7");
    state.sheets.borrow_mut()[1].set_str("A3", "=Data!A2");
    let menu_service = std::sync::Arc::new(NativeMenuBar::new());
    register_sheet_actions(&app, &state, &menu_service);
    register_history_actions(&app, &state, &menu_service);
    register_cell_edit_action(&app, &state, &menu_service);
    apply_sheet(&app, &state);
    app.set_selected_cell("A1".into());
    app.invoke_delete_row();
    assert_eq!(state.sheets.borrow()[1].raw(at("A3")), Some("=Data!A1"));

    app.invoke_select_sheet(1);
    app.set_selected_cell("B1".into());
    app.invoke_commit_selected_cell("99".into());
    app.invoke_select_sheet(0);
    app.invoke_undo();

    assert_eq!(
        state.current.borrow().raw(at("A1")),
        Some("7"),
        "a refused undo leaves the deletion in place"
    );
    assert_eq!(state.sheets.borrow()[1].raw(at("B1")), Some("99"));
    assert_eq!(state.sheets.borrow()[1].raw(at("A3")), Some("=Data!A1"));
    assert_eq!(state.undo_stack.borrow().len(), 1);
}

#[test]
fn undo_and_redo_of_a_deletion_move_the_other_tab_formulas_together() {
    set_platform();
    let app = SheetsApp::new().expect("create SheetsApp");
    let state = cross_sheet_state();
    state.current.borrow_mut().set_str("A2", "7");
    state.sheets.borrow_mut()[1].set_str("A3", "=Data!A2");
    let menu_service = std::sync::Arc::new(NativeMenuBar::new());
    register_sheet_actions(&app, &state, &menu_service);
    register_history_actions(&app, &state, &menu_service);
    apply_sheet(&app, &state);
    app.set_selected_cell("A1".into());

    app.invoke_delete_row();
    app.invoke_undo();
    assert_eq!(state.sheets.borrow()[1].raw(at("A3")), Some("=Data!A2"));
    assert_eq!(state.current.borrow().raw(at("A2")), Some("7"));

    app.invoke_redo();
    assert_eq!(state.sheets.borrow()[1].raw(at("A3")), Some("=Data!A1"));
    assert_eq!(state.current.borrow().raw(at("A1")), Some("7"));
}

#[test]
fn a_deletion_drops_older_history_of_other_tabs_so_it_never_replays_old_coordinates() {
    set_platform();
    let app = SheetsApp::new().expect("create SheetsApp");
    let state = cross_sheet_state();
    state.current.borrow_mut().set_str("A3", "7");
    state.sheets.borrow_mut()[1].set_str("A4", "=Data!A3");
    let menu_service = std::sync::Arc::new(NativeMenuBar::new());
    register_sheet_actions(&app, &state, &menu_service);
    register_history_actions(&app, &state, &menu_service);
    register_cell_edit_action(&app, &state, &menu_service);
    apply_sheet(&app, &state);

    app.invoke_select_sheet(1);
    app.set_selected_cell("A4".into());
    app.invoke_commit_selected_cell("=Data!A3*1".into());
    app.invoke_select_sheet(0);
    app.set_selected_cell("A1".into());
    app.invoke_delete_row();
    assert_eq!(state.sheets.borrow()[1].raw(at("A4")), Some("=Data!A2*1"));

    app.invoke_select_sheet(1);
    app.invoke_undo();
    assert_eq!(
        state.current.borrow().raw(at("A4")),
        Some("=Data!A2*1"),
        "the older Report entry cannot reinstall pre-deletion coordinates"
    );
}

#[test]
fn a_deletion_too_large_for_the_history_budget_is_refused_before_it_changes_anything() {
    set_platform();
    let app = SheetsApp::new().expect("create SheetsApp");
    let state = cross_sheet_state();
    state.current.borrow_mut().set_str("A2", "7");
    state.sheets.borrow_mut()[1].set_str("A3", "=Data!A2");
    let menu_service = std::sync::Arc::new(NativeMenuBar::new());
    register_sheet_actions(&app, &state, &menu_service);
    register_history_actions(&app, &state, &menu_service);
    apply_sheet(&app, &state);
    app.set_selected_cell("A1".into());

    let before_sheets = state.sheets.borrow().clone();
    let before_current = state.current.borrow().clone();
    let entry = crate::SheetTransaction::Snapshot {
        before: Box::new(before_current.clone()),
        after: Box::new(before_current),
    };
    assert!(
        !crate::deletion_history::fits_history_budget(&entry, 0),
        "a zero budget admits no entry"
    );
    assert!(crate::deletion_history::fits_history_budget(
        &entry,
        crate::MAX_HISTORY_BYTES
    ));
    app.invoke_delete_row();
    assert_eq!(
        state.undo_stack.borrow().len(),
        1,
        "a deletion within budget is still recorded"
    );
    assert_eq!(state.sheets.borrow().len(), before_sheets.len());
}

#[test]
fn an_edit_on_another_tab_that_was_itself_undone_does_not_block_the_deletion() {
    set_platform();
    let app = SheetsApp::new().expect("create SheetsApp");
    let state = cross_sheet_state();
    state.current.borrow_mut().set_str("A2", "7");
    state.sheets.borrow_mut()[1].set_str("A3", "=Data!A2");
    let menu_service = std::sync::Arc::new(NativeMenuBar::new());
    register_sheet_actions(&app, &state, &menu_service);
    register_history_actions(&app, &state, &menu_service);
    register_cell_edit_action(&app, &state, &menu_service);
    apply_sheet(&app, &state);
    app.set_selected_cell("A1".into());
    app.invoke_delete_row();

    app.invoke_select_sheet(1);
    app.set_selected_cell("B1".into());
    app.invoke_commit_selected_cell("99".into());
    app.invoke_undo();
    app.invoke_select_sheet(0);
    assert_eq!(state.sheets.borrow()[1].raw(at("B1")), None);

    app.invoke_undo();
    assert_eq!(
        state.current.borrow().raw(at("A1")),
        Some("10"),
        "the deletion is undone once no later edit is applied"
    );
    assert_eq!(state.sheets.borrow()[1].raw(at("A3")), Some("=Data!A2"));

    app.invoke_redo();
    assert_eq!(state.current.borrow().raw(at("A1")), Some("7"));
    assert_eq!(state.sheets.borrow()[1].raw(at("A3")), Some("=Data!A1"));
}
