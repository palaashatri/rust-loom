//! Unit tests for Loom Sheets actions and table mutations.

use std::rc::Rc;

use loom_desktop::{
    build_standard_menu_bar, CommandAction, CommandState, FileFilter, Menu, MenuBarService,
    MenuItem, MenuShortcut, NativeMenuBar, ScriptedFileDialogs,
};
use loom_sheets_core::{
    compute_pivot, evaluate, export_xlsx_from_grid, from_csv, shift_formula_references, to_csv,
    CalcError, Cell, CellAlignment, CellRange, CellRef, ChartKind, ChartSeries, ChartSpec,
    PivotAggregation, Sheet, SheetModel, SheetObject, Value,
};

use super::*;
use crate::analysis::{
    line_path_commands, pie_wedge_commands, plan_chart, plan_pivot_sheet, unique_sheet_name,
};
use crate::starter_workbook;

fn make_test_state() -> Rc<GuiState> {
    let dialogs = Rc::new(ScriptedFileDialogs::new([], []));
    Rc::new(GuiState::new(
        starter_workbook(),
        None,
        dialogs,
        FileFilter::new("Workbook", ["loomtable"]).unwrap(),
        FileFilter::new("CSV", ["csv"]).unwrap(),
        FileFilter::new("CSV", ["csv"]).unwrap(),
        FileFilter::new("Excel", ["xlsx"]).unwrap(),
    ))
}

#[test]
fn test_workbook_tab_add_undo_redo() {
    let state = make_test_state();
    assert_eq!(state.sheets.borrow().len(), 1);

    let mut after = state.sheets.borrow().clone();
    after.push(Sheet::new("Second"));
    commit_workbook_transaction(&state, after, 1, None);
    assert_eq!(state.sheets.borrow().len(), 2);
    assert_eq!(*state.active_sheet_index.borrow(), 1);
    assert_eq!(state.current.borrow().name, "Second");
    assert_eq!(state.undo_stack.borrow().len(), 1);

    // Undo restores the single-tab workbook.
    let tx = state.undo_stack.borrow_mut().pop().unwrap();
    match &tx {
        SheetTransaction::Workbook { before, .. } => before.restore(&state),
        _ => panic!("expected workbook transaction"),
    }
    state.redo_stack.borrow_mut().push(tx);
    assert_eq!(state.sheets.borrow().len(), 1);
    assert_eq!(*state.active_sheet_index.borrow(), 0);
    assert_eq!(state.current.borrow().name, "Example Budget");

    // Redo re-applies the added tab.
    let tx = state.redo_stack.borrow_mut().pop().unwrap();
    match &tx {
        SheetTransaction::Workbook { after, .. } => after.restore(&state),
        _ => panic!("expected workbook transaction"),
    }
    state.undo_stack.borrow_mut().push(tx);
    assert_eq!(state.sheets.borrow().len(), 2);
    assert_eq!(state.current.borrow().name, "Second");
}

#[test]
fn test_workbook_tab_delete_and_rename_undo() {
    let state = make_test_state();
    let mut second = Sheet::new("Keep");
    second.set_str("A1", "precious");
    state.sheets.borrow_mut().push(second);
    *state.active_sheet_index.borrow_mut() = 1;
    *state.current.borrow_mut() = state.sheets.borrow()[1].clone();

    // Delete the second tab, then undo: content must come back.
    let mut after = state.sheets.borrow().clone();
    after.remove(1);
    commit_workbook_transaction(&state, after, 0, Some(1));
    assert_eq!(state.sheets.borrow().len(), 1);
    let tx = state.undo_stack.borrow_mut().pop().unwrap();
    match &tx {
        SheetTransaction::Workbook { before, .. } => before.restore(&state),
        _ => panic!("expected workbook transaction"),
    }
    assert_eq!(state.sheets.borrow().len(), 2);
    assert_eq!(
        state.sheets.borrow()[1].raw(CellRef::parse("A1").unwrap()),
        Some("precious")
    );

    // Rename the active tab, then undo: the old name returns.
    let active = *state.active_sheet_index.borrow();
    let mut renamed = state.sheets.borrow().clone();
    renamed[active].name = "Renamed".to_string();
    commit_workbook_transaction(&state, renamed, active, None);
    assert_eq!(state.current.borrow().name, "Renamed");
    let tx = state.undo_stack.borrow_mut().pop().unwrap();
    match &tx {
        SheetTransaction::Workbook { before, .. } => before.restore(&state),
        _ => panic!("expected workbook transaction"),
    }
    assert_eq!(state.current.borrow().name, "Keep");
}

#[test]
fn test_multi_sheet_state_creation_and_switching() {
    let state = make_test_state();
    assert_eq!(state.sheets.borrow().len(), 1);
    assert_eq!(*state.active_sheet_index.borrow(), 0);
    assert_eq!(state.current.borrow().name, "Example Budget");

    // Add a second sheet
    let mut s2 = Sheet::new("Expenses");
    s2.set_str("A1", "Groceries");
    s2.set_str("B1", "250");
    state.sheets.borrow_mut().push(s2.clone());
    assert_eq!(state.sheets.borrow().len(), 2);

    // Switch to sheet 1
    let cur = state.current.borrow().clone();
    let active = *state.active_sheet_index.borrow();
    state.sheets.borrow_mut()[active] = cur;
    *state.active_sheet_index.borrow_mut() = 1;
    *state.current.borrow_mut() = s2;

    assert_eq!(*state.active_sheet_index.borrow(), 1);
    assert_eq!(state.current.borrow().name, "Expenses");
    assert_eq!(
        state.current.borrow().raw(CellRef::parse("A1").unwrap()),
        Some("Groceries")
    );

    // Switch back to sheet 0
    let cur = state.current.borrow().clone();
    let active = *state.active_sheet_index.borrow();
    state.sheets.borrow_mut()[active] = cur;
    *state.active_sheet_index.borrow_mut() = 0;
    *state.current.borrow_mut() = state.sheets.borrow()[0].clone();

    assert_eq!(*state.active_sheet_index.borrow(), 0);
    assert_eq!(state.current.borrow().name, "Example Budget");
    assert_eq!(
        state.current.borrow().raw(CellRef::parse("A1").unwrap()),
        Some("Item")
    );
}

#[test]
fn test_add_row_and_undo() {
    let state = make_test_state();
    let dims_before = state.current.borrow().dimensions();

    let next_row = dims_before.rows;
    let cell = CellRef {
        row: next_row,
        col: 0,
    };
    let committed = commit_formula_edit(
        &mut state.current.borrow_mut(),
        &mut state.undo_stack.borrow_mut(),
        &mut state.redo_stack.borrow_mut(),
        cell,
        "New Item",
    );
    assert!(committed);
    assert_eq!(state.current.borrow().raw(cell), Some("New Item"));
    assert_eq!(state.undo_stack.borrow().len(), 1);

    // Undo the row addition
    let tx = state.undo_stack.borrow_mut().pop().unwrap();
    tx.revert(&mut state.current.borrow_mut());
    assert_eq!(state.current.borrow().raw(cell), None);
}

#[test]
fn test_organize_sorts_rows() {
    let state = make_test_state();
    let cur = state.current.borrow().clone();
    let dims = cur.dimensions();
    let range = CellRange::new(
        CellRef { row: 1, col: 0 },
        CellRef {
            row: dims.rows.saturating_sub(1),
            col: dims.cols.saturating_sub(1),
        },
    );
    let mut model = SheetModel::new(cur);
    let ok = model.sort_rows(range, 0, true);
    assert!(ok.is_ok());

    let val_a = model.sheet.raw(CellRef { row: 1, col: 0 });
    let val_b = model.sheet.raw(CellRef { row: 2, col: 0 });
    assert!(val_a.is_some());
    assert!(val_b.is_some());
    assert!(val_a.unwrap() <= val_b.unwrap());
}

#[test]
fn test_pivot_table_aggregation() {
    let keys = vec!["Food".to_string(), "Rent".to_string(), "Food".to_string()];
    let vals = vec![50.0, 1000.0, 30.0];
    let pivot = compute_pivot(&keys, &vals, PivotAggregation::Sum).unwrap();
    assert_eq!(pivot.len(), 2);
    let food_entry = pivot.iter().find(|(k, _)| k == "Food").unwrap();
    assert_eq!(food_entry.1, 80.0);
    let rent_entry = pivot.iter().find(|(k, _)| k == "Rent").unwrap();
    assert_eq!(rent_entry.1, 1000.0);
}

#[test]
fn test_chart_spec_validation() {
    let spec = ChartSpec {
        kind: ChartKind::Bar,
        title: "Test Chart".into(),
        series: vec![ChartSeries {
            name: "S1".into(),
            categories: vec!["A".into(), "B".into()],
            values: vec![10.0, 20.0],
        }],
    };
    assert!(spec.validate().is_ok());
}

#[test]
fn test_sheet_renaming() {
    let state = make_test_state();
    assert_eq!(state.current.borrow().name, "Example Budget");
    state.current.borrow_mut().name = "Q1 Forecast".to_string();
    assert_eq!(state.current.borrow().name, "Q1 Forecast");
}

#[test]
fn test_add_table_col_and_undo() {
    let state = make_test_state();
    let dims_before = state.current.borrow().dimensions();
    let next_col = dims_before.cols;
    let cell = CellRef {
        row: 0,
        col: next_col,
    };
    let col_letter = cell.to_a1().trim_end_matches('1').to_string();
    let committed = commit_formula_edit(
        &mut state.current.borrow_mut(),
        &mut state.undo_stack.borrow_mut(),
        &mut state.redo_stack.borrow_mut(),
        cell,
        &col_letter,
    );
    assert!(committed);
    assert_eq!(state.current.borrow().raw(cell), Some(col_letter.as_str()));
    assert_eq!(state.undo_stack.borrow().len(), 1);

    // Undo the column addition
    let tx = state.undo_stack.borrow_mut().pop().unwrap();
    tx.revert(&mut state.current.borrow_mut());
    assert_eq!(state.current.borrow().raw(cell), None);
}

#[test]
fn test_cell_format_and_undo() {
    let state = make_test_state();
    let cell = CellRef::parse("B2").unwrap();
    let committed = commit_formula_edit(
        &mut state.current.borrow_mut(),
        &mut state.undo_stack.borrow_mut(),
        &mut state.redo_stack.borrow_mut(),
        cell,
        "$1200.00",
    );
    assert!(committed);
    // Typed currency is stored as the numeric value (1200) with Currency
    // format (#101), not as literal "$1200.00" text.
    assert_eq!(state.current.borrow().raw(cell), Some("1200"));
    assert_eq!(
        state.current.borrow().cell_style(cell).number_format,
        loom_sheets_core::NumberFormat::Currency
    );
    assert_eq!(state.undo_stack.borrow().len(), 1);

    // Undo formatting
    let tx = state.undo_stack.borrow_mut().pop().unwrap();
    tx.revert(&mut state.current.borrow_mut());
    assert_eq!(state.current.borrow().raw(cell), Some("1200"));
    assert_eq!(
        state.current.borrow().cell_style(cell).number_format,
        loom_sheets_core::NumberFormat::General
    );
}

#[test]
fn test_typed_currency_symbol_replaces_the_inferred_symbol() {
    use loom_sheets_core::NumberFormat;
    let state = make_test_state();
    let cell = CellRef::parse("B3").unwrap();
    commit_formula_edit(
        &mut state.current.borrow_mut(),
        &mut state.undo_stack.borrow_mut(),
        &mut state.redo_stack.borrow_mut(),
        cell,
        "€20",
    );
    assert_eq!(
        state.current.borrow().cell_style(cell).number_format,
        NumberFormat::CurrencyEuro
    );
    // A later typed currency symbol replaces the inferred one, keeping the
    // value and the cell's decimal places.
    commit_formula_edit(
        &mut state.current.borrow_mut(),
        &mut state.undo_stack.borrow_mut(),
        &mut state.redo_stack.borrow_mut(),
        cell,
        "$25",
    );
    assert_eq!(
        state.current.borrow().cell_style(cell).number_format,
        NumberFormat::Currency
    );
    assert_eq!(state.current.borrow().raw(cell), Some("25"));
    assert_eq!(state.undo_stack.borrow().len(), 2, "one undo step per edit");
}

#[test]
fn test_typed_currency_undo_restores_the_format_over_an_existing_value() {
    use loom_sheets_core::NumberFormat;
    let state = make_test_state();
    let cell = CellRef::parse("B4").unwrap();
    let before_value = state.current.borrow().raw(cell).map(str::to_string);
    let before_format = state.current.borrow().cell_style(cell).number_format;
    commit_formula_edit(
        &mut state.current.borrow_mut(),
        &mut state.undo_stack.borrow_mut(),
        &mut state.redo_stack.borrow_mut(),
        cell,
        "$1200.00",
    );
    assert_eq!(
        state.current.borrow().cell_style(cell).number_format,
        NumberFormat::Currency
    );
    let tx = state.undo_stack.borrow_mut().pop().unwrap();
    tx.revert(&mut state.current.borrow_mut());
    assert_eq!(
        state.current.borrow().raw(cell).map(str::to_string),
        before_value
    );
    assert_eq!(
        state.current.borrow().cell_style(cell).number_format,
        before_format
    );
}

#[test]
fn test_typed_currency_replacement_undoes_and_redoes_value_and_format() {
    use loom_sheets_core::NumberFormat;
    let state = make_test_state();
    let cell = CellRef::parse("B4").unwrap();
    let before_value = state.current.borrow().raw(cell).map(str::to_string);
    let before_format = state.current.borrow().cell_style(cell).number_format;
    for draft in ["€20", "$25"] {
        commit_formula_edit(
            &mut state.current.borrow_mut(),
            &mut state.undo_stack.borrow_mut(),
            &mut state.redo_stack.borrow_mut(),
            cell,
            draft,
        );
    }
    assert_eq!(state.undo_stack.borrow().len(), 2);

    // Undoing the replacement restores the euro amount and its format.
    let tx = state.undo_stack.borrow_mut().pop().unwrap();
    tx.revert(&mut state.current.borrow_mut());
    assert_eq!(state.current.borrow().raw(cell), Some("20"));
    assert_eq!(
        state.current.borrow().cell_style(cell).number_format,
        NumberFormat::CurrencyEuro
    );

    // Redoing it brings back the dollar amount and its format.
    tx.apply(&mut state.current.borrow_mut());
    assert_eq!(state.current.borrow().raw(cell), Some("25"));
    assert_eq!(
        state.current.borrow().cell_style(cell).number_format,
        NumberFormat::Currency
    );
    state.undo_stack.borrow_mut().push(tx);

    // Undoing both edits restores the cell's original value and format.
    while let Some(tx) = state.undo_stack.borrow_mut().pop() {
        tx.revert(&mut state.current.borrow_mut());
    }
    assert_eq!(
        state.current.borrow().raw(cell).map(str::to_string),
        before_value
    );
    assert_eq!(
        state.current.borrow().cell_style(cell).number_format,
        before_format
    );
}

#[test]
fn test_chart_spec_normalization_pipeline() {
    let spec = ChartSpec {
        kind: ChartKind::Bar,
        title: "Revenue Chart".into(),
        series: vec![ChartSeries {
            name: "Q1".into(),
            categories: vec!["Jan".into(), "Feb".into(), "Mar".into()],
            values: vec![100.0, 200.0, 300.0],
        }],
    };
    let normalized = spec.normalized_points().expect("normalization succeeds");
    assert_eq!(normalized.len(), 1);
    assert_eq!(normalized[0].len(), 3);
    assert!((normalized[0][0] - 0.0).abs() < 1e-4);
    assert!((normalized[0][1] - 0.5).abs() < 1e-4);
    assert!((normalized[0][2] - 1.0).abs() < 1e-4);
}

#[test]
fn test_clear_selection_and_undo() {
    let state = make_test_state();
    let mut sheet = state.current.borrow_mut();
    let mut undo = state.undo_stack.borrow_mut();
    let mut redo = state.redo_stack.borrow_mut();

    let cell = CellRef::parse("A2").unwrap();
    assert_eq!(sheet.raw(cell), Some("Rent"));

    let range = CellRange::new(cell, cell);
    let changed = clear_selection(&mut sheet, &mut undo, &mut redo, range);
    assert!(changed);
    assert_eq!(sheet.raw(cell), None);
    assert_eq!(undo.len(), 1);

    // Undo should restore "Rent"
    let tx = undo.pop().unwrap();
    tx.revert(&mut sheet);
    assert_eq!(sheet.raw(cell), Some("Rent"));

    // Redo should clear again
    tx.apply(&mut sheet);
    assert_eq!(sheet.raw(cell), None);
}

#[test]
fn test_set_selection_alignment_and_undo() {
    let state = make_test_state();
    let mut sheet = state.current.borrow_mut();
    let mut undo = state.undo_stack.borrow_mut();
    let mut redo = state.redo_stack.borrow_mut();

    let r1 = CellRef::parse("A1").unwrap();
    let r2 = CellRef::parse("A2").unwrap();
    let range = CellRange::new(r1, r2);

    assert_eq!(sheet.cell_alignment(r1), CellAlignment::General);
    assert_eq!(sheet.cell_alignment(r2), CellAlignment::General);

    let changed = set_selection_alignment(
        &mut sheet,
        &mut undo,
        &mut redo,
        range,
        CellAlignment::Center,
    );
    assert!(changed);
    assert_eq!(sheet.cell_alignment(r1), CellAlignment::Center);
    assert_eq!(sheet.cell_alignment(r2), CellAlignment::Center);
    assert_eq!(undo.len(), 1);

    // Undo should restore General
    let tx = undo.pop().unwrap();
    tx.revert(&mut sheet);
    assert_eq!(sheet.cell_alignment(r1), CellAlignment::General);
    assert_eq!(sheet.cell_alignment(r2), CellAlignment::General);

    // Redo should set Center again
    tx.apply(&mut sheet);
    assert_eq!(sheet.cell_alignment(r1), CellAlignment::Center);
    assert_eq!(sheet.cell_alignment(r2), CellAlignment::Center);
}

#[test]
fn test_per_sheet_undo_stacks_preserved_across_tab_switches() {
    let state = make_test_state();

    // Sheet 0 edit
    let cell_0 = CellRef::parse("B2").unwrap();
    commit_formula_edit(
        &mut state.current.borrow_mut(),
        &mut state.undo_stack.borrow_mut(),
        &mut state.redo_stack.borrow_mut(),
        cell_0,
        "1300",
    );
    assert_eq!(state.undo_stack.borrow().len(), 1);

    // Add and switch to Sheet 1
    let mut s2 = Sheet::new("Expenses");
    s2.set_str("A1", "Groceries");
    state.sheets.borrow_mut().push(s2.clone());

    let cur = state.current.borrow().clone();
    let undo = std::mem::take(&mut *state.undo_stack.borrow_mut());
    let redo = std::mem::take(&mut *state.redo_stack.borrow_mut());
    state.sheet_histories.borrow_mut().insert(0, (undo, redo));
    state.sheets.borrow_mut()[0] = cur;

    *state.active_sheet_index.borrow_mut() = 1;
    *state.current.borrow_mut() = s2;
    assert_eq!(state.undo_stack.borrow().len(), 0);

    // Edit in Sheet 1
    let cell_1 = CellRef::parse("A2").unwrap();
    commit_formula_edit(
        &mut state.current.borrow_mut(),
        &mut state.undo_stack.borrow_mut(),
        &mut state.redo_stack.borrow_mut(),
        cell_1,
        "Snacks",
    );
    assert_eq!(state.undo_stack.borrow().len(), 1);

    // Switch back to Sheet 0
    let cur1 = state.current.borrow().clone();
    let undo1 = std::mem::take(&mut *state.undo_stack.borrow_mut());
    let redo1 = std::mem::take(&mut *state.redo_stack.borrow_mut());
    if state.sheet_histories.borrow().len() <= 1 {
        state
            .sheet_histories
            .borrow_mut()
            .resize_with(2, || (Vec::new(), Vec::new()));
    }
    state.sheet_histories.borrow_mut()[1] = (undo1, redo1);
    state.sheets.borrow_mut()[1] = cur1;

    *state.active_sheet_index.borrow_mut() = 0;
    *state.current.borrow_mut() = state.sheets.borrow()[0].clone();
    let (u0, r0) = state.sheet_histories.borrow()[0].clone();
    *state.undo_stack.borrow_mut() = u0;
    *state.redo_stack.borrow_mut() = r0;
    assert_eq!(state.undo_stack.borrow().len(), 1);

    // Revert Sheet 0 edit
    let tx = state.undo_stack.borrow_mut().pop().unwrap();
    tx.revert(&mut state.current.borrow_mut());
    assert_eq!(state.current.borrow().raw(cell_0), Some("1200"));
}

#[test]
fn test_export_xlsx_from_sheet_grid() {
    let state = make_test_state();
    let sheet = state.current.borrow();
    let sel = select_all_range(&sheet);
    let matrix = copy_selection(&sheet, sel);
    let bytes = export_xlsx_from_grid(&matrix).expect("xlsx export from grid");
    assert!(bytes.len() > 100);
    assert_eq!(&bytes[0..4], b"PK\x03\x04");
}

#[test]
fn test_copy_selection() {
    let state = make_test_state();
    let sheet = state.current.borrow();
    let sel = GridSelection::new(CellRef { row: 0, col: 0 }, CellRef { row: 1, col: 1 });
    let data = copy_selection(&sheet, sel);
    assert_eq!(data.len(), 2);
    assert_eq!(data[0].len(), 2);
    assert_eq!(data[0][0], "Item");
    assert_eq!(data[0][1], "Amount (USD/month)");
    assert_eq!(data[1][0], "Rent");
    assert_eq!(data[1][1], "1200");
}

#[test]
fn test_paste_single_into_range_with_undo() {
    let state = make_test_state();
    let mut sheet = state.current.borrow_mut();
    let mut undo = state.undo_stack.borrow_mut();
    let mut redo = state.redo_stack.borrow_mut();

    let target_sel = GridSelection::new(CellRef { row: 10, col: 0 }, CellRef { row: 11, col: 1 });
    let data = vec![vec![Cell::new("$99.00")]];
    let pasted = paste_selection(&mut sheet, &mut undo, &mut redo, target_sel, &data, false);
    assert_eq!(pasted, 4);
    assert_eq!(sheet.raw(CellRef { row: 10, col: 0 }), Some("$99.00"));
    assert_eq!(sheet.raw(CellRef { row: 11, col: 1 }), Some("$99.00"));
    assert_eq!(undo.len(), 1);

    // Revert undo
    undo.pop().unwrap().revert(&mut sheet);
    assert_eq!(sheet.raw(CellRef { row: 10, col: 0 }), None);
    assert_eq!(sheet.raw(CellRef { row: 11, col: 1 }), None);
}

#[test]
fn test_paste_matrix_with_undo_redo() {
    let state = make_test_state();
    let mut sheet = state.current.borrow_mut();
    let mut undo = state.undo_stack.borrow_mut();
    let mut redo = state.redo_stack.borrow_mut();

    let target_sel = GridSelection::new(CellRef { row: 5, col: 5 }, CellRef { row: 5, col: 5 });
    let data = vec![
        vec![Cell::new("Alpha"), Cell::new("Beta")],
        vec![Cell::new("Gamma"), Cell::new("Delta")],
    ];
    let pasted = paste_selection(&mut sheet, &mut undo, &mut redo, target_sel, &data, false);
    assert_eq!(pasted, 4);
    assert_eq!(sheet.raw(CellRef { row: 5, col: 5 }), Some("Alpha"));
    assert_eq!(sheet.raw(CellRef { row: 5, col: 6 }), Some("Beta"));
    assert_eq!(sheet.raw(CellRef { row: 6, col: 5 }), Some("Gamma"));
    assert_eq!(sheet.raw(CellRef { row: 6, col: 6 }), Some("Delta"));

    // Revert
    let tx = undo.pop().unwrap();
    tx.revert(&mut sheet);
    assert_eq!(sheet.raw(CellRef { row: 5, col: 5 }), None);
    assert_eq!(sheet.raw(CellRef { row: 5, col: 6 }), None);

    // Re-apply
    tx.apply(&mut sheet);
    assert_eq!(sheet.raw(CellRef { row: 5, col: 5 }), Some("Alpha"));
    assert_eq!(sheet.raw(CellRef { row: 6, col: 6 }), Some("Delta"));
}

#[test]
fn test_values_only_paste_keeps_the_evaluated_text_type() {
    let state = make_test_state();
    let mut sheet = state.current.borrow_mut();
    let mut undo = state.undo_stack.borrow_mut();
    let mut redo = state.redo_stack.borrow_mut();

    let cell = CellRef { row: 10, col: 0 };
    let target_sel = GridSelection::new(cell, cell);
    // Paste Values Only of `="00123"`: the evaluated value is text, and the
    // paste must not turn it into the number 123.
    let data = vec![vec![Cell::literal("00123")]];
    let pasted = paste_selection(&mut sheet, &mut undo, &mut redo, target_sel, &data, true);
    assert_eq!(pasted, 1);
    assert_eq!(sheet.raw(cell), Some("00123"));
    assert_eq!(
        evaluate(&sheet).get(&cell),
        Some(&Value::Text("00123".to_string())),
        "Values Only must write the evaluated text, not the number"
    );

    // A normal paste of the same characters keeps raw input semantics.
    let raw = vec![vec![Cell::new("00123")]];
    paste_selection(&mut sheet, &mut undo, &mut redo, target_sel, &raw, false);
    assert_eq!(
        evaluate(&sheet).get(&cell),
        Some(&Value::Number(123.0)),
        "a normal paste still parses numbers"
    );
}

#[test]
fn test_cut_selection_with_undo_redo() {
    let state = make_test_state();
    let mut sheet = state.current.borrow_mut();
    let mut undo = state.undo_stack.borrow_mut();
    let mut redo = state.redo_stack.borrow_mut();

    let sel = GridSelection::new(CellRef { row: 1, col: 0 }, CellRef { row: 1, col: 1 });
    let data = copy_selection(&sheet, sel);
    assert_eq!(data[0][0], "Rent");
    assert_eq!(data[0][1], "1200");

    let cleared = clear_selection(&mut sheet, &mut undo, &mut redo, sel.range());
    assert!(cleared);
    assert_eq!(sheet.raw(CellRef { row: 1, col: 0 }), None);
    assert_eq!(sheet.raw(CellRef { row: 1, col: 1 }), None);
    assert_eq!(undo.len(), 1);

    // Undo restore
    undo.pop().unwrap().revert(&mut sheet);
    assert_eq!(sheet.raw(CellRef { row: 1, col: 0 }), Some("Rent"));
    assert_eq!(sheet.raw(CellRef { row: 1, col: 1 }), Some("1200"));
}

#[test]
fn test_select_all_range() {
    let state = make_test_state();
    let sheet = state.current.borrow();
    let sel = select_all_range(&sheet);
    assert_eq!(sel.anchor, CellRef { row: 0, col: 0 });
    let dims = sheet.dimensions();
    assert_eq!(sel.focus.row, dims.rows - 1);
    assert_eq!(sel.focus.col, dims.cols - 1);
}

#[test]
fn test_delete_row_and_undo_redo() {
    let state = make_test_state();
    let mut sheet = state.current.borrow_mut();
    let mut undo = state.undo_stack.borrow_mut();
    let mut redo = state.redo_stack.borrow_mut();

    let before = sheet.clone();
    assert_eq!(sheet.raw(CellRef { row: 1, col: 0 }), Some("Rent"));
    assert_eq!(sheet.raw(CellRef { row: 2, col: 0 }), Some("Food"));

    let new_sheet = delete_row(&before, 1).expect("delete row 1");
    commit_transaction(
        &mut sheet,
        &mut undo,
        &mut redo,
        SheetTransaction::Snapshot {
            before: Box::new(before),
            after: Box::new(new_sheet),
        },
    );

    // After deleting row 1 ("Rent"), row 1 is now "Food"
    assert_eq!(sheet.raw(CellRef { row: 1, col: 0 }), Some("Food"));
    assert_eq!(undo.len(), 1);

    // Revert restores "Rent"
    let tx = undo.pop().unwrap();
    tx.revert(&mut sheet);
    assert_eq!(sheet.raw(CellRef { row: 1, col: 0 }), Some("Rent"));
    assert_eq!(sheet.raw(CellRef { row: 2, col: 0 }), Some("Food"));

    // Re-apply shifts again
    tx.apply(&mut sheet);
    assert_eq!(sheet.raw(CellRef { row: 1, col: 0 }), Some("Food"));
}

#[test]
fn test_delete_col_and_undo_redo() {
    let state = make_test_state();
    let mut sheet = state.current.borrow_mut();
    let mut undo = state.undo_stack.borrow_mut();
    let mut redo = state.redo_stack.borrow_mut();

    let before = sheet.clone();
    assert_eq!(sheet.raw(CellRef { row: 0, col: 0 }), Some("Item"));
    assert_eq!(
        sheet.raw(CellRef { row: 0, col: 1 }),
        Some("Amount (USD/month)")
    );

    let new_sheet = delete_col(&before, 0).expect("delete col 0");
    commit_transaction(
        &mut sheet,
        &mut undo,
        &mut redo,
        SheetTransaction::Snapshot {
            before: Box::new(before),
            after: Box::new(new_sheet),
        },
    );

    // Col 0 is now the amount header.
    assert_eq!(
        sheet.raw(CellRef { row: 0, col: 0 }),
        Some("Amount (USD/month)")
    );
    assert_eq!(undo.len(), 1);

    // Revert
    let tx = undo.pop().unwrap();
    tx.revert(&mut sheet);
    assert_eq!(sheet.raw(CellRef { row: 0, col: 0 }), Some("Item"));
    assert_eq!(
        sheet.raw(CellRef { row: 0, col: 1 }),
        Some("Amount (USD/month)")
    );
}

#[test]
fn test_delete_row_and_col_follow_anchored_objects() {
    let mut sheet = Sheet::new("Objects");
    sheet
        .objects
        .push(SheetObject::shape(CellRef { row: 3, col: 2 }, "Callout"));

    let after_row = delete_row(&sheet, 1).expect("row deletion");
    assert_eq!(after_row.objects[0].anchor, CellRef { row: 2, col: 2 });

    let after_col = delete_col(&sheet, 1).expect("column deletion");
    assert_eq!(after_col.objects[0].anchor, CellRef { row: 3, col: 1 });

    let deleted_row = delete_row(&sheet, 3).expect("row deletion");
    assert!(deleted_row.objects.is_empty());
}

#[test]
fn test_insert_shape_callback_is_undoable() {
    loom_test_support::capture::set_platform();
    let app = SheetsApp::new().expect("create SheetsApp");
    let state = make_test_state();
    let menu_service = std::sync::Arc::new(NativeMenuBar::new());
    register_sheet_actions(&app, &state, &menu_service);
    crate::register_history_actions(&app, &state, &menu_service);

    app.invoke_insert_shape();
    assert_eq!(state.current.borrow().objects.len(), 1);
    assert_eq!(state.current.borrow().objects[0].label, "Shape");
    assert_eq!(state.undo_stack.borrow().len(), 1);

    app.invoke_undo();
    assert!(state.current.borrow().objects.is_empty());
}

#[test]
fn test_sort_table_ascending_and_descending_with_undo() {
    let state = make_test_state();
    let mut sheet = state.current.borrow_mut();
    let mut undo = state.undo_stack.borrow_mut();
    let mut redo = state.redo_stack.borrow_mut();

    // Sort ascending by Col A
    let ok = sort_table(&mut sheet, &mut undo, &mut redo, 0, true);
    assert!(ok);
    assert_eq!(undo.len(), 1);
    let top_row_val = sheet.raw(CellRef { row: 1, col: 0 }).unwrap().to_string();

    // Sort descending by Col A
    let ok_desc = sort_table(&mut sheet, &mut undo, &mut redo, 0, false);
    assert!(ok_desc);
    assert_eq!(undo.len(), 2);
    let desc_row_val = sheet.raw(CellRef { row: 1, col: 0 }).unwrap().to_string();

    // In descending order, first item should be >= top_row_val
    assert!(desc_row_val >= top_row_val);

    // Undo restores ascending
    undo.pop().unwrap().revert(&mut sheet);
    assert_eq!(
        sheet.raw(CellRef { row: 1, col: 0 }).unwrap(),
        top_row_val.as_str()
    );

    // Undo again restores original
    undo.pop().unwrap().revert(&mut sheet);
    assert_eq!(sheet.raw(CellRef { row: 1, col: 0 }).unwrap(), "Rent");
}

#[test]
fn test_freeze_and_unfreeze_panes_with_undo() {
    let mut sheet = Sheet::new("FreezeTest");
    assert_eq!(sheet.freeze_rows, 0);
    assert_eq!(sheet.freeze_cols, 0);

    let before = sheet.clone();
    let mut after = sheet.clone();
    after.freeze_panes(1, 0);

    let tx = SheetTransaction::Snapshot {
        before: Box::new(before),
        after: Box::new(after),
    };

    tx.apply(&mut sheet);
    assert_eq!(sheet.freeze_rows, 1);

    tx.revert(&mut sheet);
    assert_eq!(sheet.freeze_rows, 0);
}

#[test]
fn test_deep_audit_formulae_and_calculation_engine() {
    let mut sheet = Sheet::new("AuditFormulae");
    sheet.set_str("A1", "10");
    sheet.set_str("A2", "20");
    sheet.set_str("A3", "30");

    // Arithmetic
    sheet.set_str("B1", "=A1 + A2 * 2");
    // Aggregate functions
    sheet.set_str("B2", "=SUM(A1:A3)");
    sheet.set_str("B3", "=AVERAGE(A1:A3)");
    sheet.set_str("B4", "=MIN(A1:A3)");
    sheet.set_str("B5", "=MAX(A1:A3)");

    // Division by zero error
    sheet.set_str("C1", "=A1 / 0");

    // Logical & conditional
    sheet.set_str("D1", "=IF(A1 > 5, 100, 200)");

    let results = evaluate(&sheet);

    assert_eq!(
        results.get(&CellRef::parse("B1").unwrap()),
        Some(&Value::Number(50.0))
    );
    assert_eq!(
        results.get(&CellRef::parse("B2").unwrap()),
        Some(&Value::Number(60.0))
    );
    assert_eq!(
        results.get(&CellRef::parse("B3").unwrap()),
        Some(&Value::Number(20.0))
    );
    assert_eq!(
        results.get(&CellRef::parse("B4").unwrap()),
        Some(&Value::Number(10.0))
    );
    assert_eq!(
        results.get(&CellRef::parse("B5").unwrap()),
        Some(&Value::Number(30.0))
    );

    // Error check
    assert_eq!(
        results.get(&CellRef::parse("C1").unwrap()),
        Some(&Value::Error(CalcError::DivZero))
    );

    // Conditional check
    assert_eq!(
        results.get(&CellRef::parse("D1").unwrap()),
        Some(&Value::Number(100.0))
    );

    // Formula reference shifting
    let shifted = shift_formula_references("=A1+B1", 1, 2);
    assert_eq!(shifted, "=B3+C3");
}

#[test]
fn test_deep_audit_charts_and_visualization_pipeline() {
    let spec = ChartSpec {
        kind: ChartKind::Bar,
        title: "Revenue".into(),
        series: vec![ChartSeries {
            name: "S1".into(),
            categories: vec!["A".into(), "B".into(), "C".into()],
            values: vec![100.0, 200.0, 300.0],
        }],
    };
    assert!(spec.validate().is_ok());
    let norm = spec.normalized_points().expect("normalized points");
    assert_eq!(norm, vec![vec![0.0, 0.5, 1.0]]);

    let line_spec = ChartSpec {
        kind: ChartKind::Line,
        title: "Trends".into(),
        series: vec![ChartSeries {
            name: "S1".into(),
            categories: vec!["A".into(), "B".into(), "C".into()],
            values: vec![10.0, 50.0, 90.0],
        }],
    };
    assert!(line_spec.validate().is_ok());
    assert_eq!(
        line_spec.normalized_points().unwrap(),
        vec![vec![0.0, 0.5, 1.0]]
    );

    let pie_spec = ChartSpec {
        kind: ChartKind::Pie,
        title: "Shares".into(),
        series: vec![ChartSeries {
            name: "S1".into(),
            categories: vec!["A".into(), "B".into()],
            values: vec![25.0, 75.0],
        }],
    };
    assert!(pie_spec.validate().is_ok());
}

#[test]
fn test_deep_audit_multi_sheet_and_undo_isolation() {
    let state = make_test_state();

    // Add Sheet 2 and Sheet 3
    let mut s2 = Sheet::new("Expenses");
    s2.set_str("A1", "Rent");
    state.sheets.borrow_mut().push(s2);
    state
        .sheet_histories
        .borrow_mut()
        .push((Vec::new(), Vec::new()));

    let mut s3 = Sheet::new("Summary");
    s3.set_str("A1", "Net");
    state.sheets.borrow_mut().push(s3);
    state
        .sheet_histories
        .borrow_mut()
        .push((Vec::new(), Vec::new()));

    assert_eq!(state.sheets.borrow().len(), 3);

    // Switch to Sheet 2 (index 1)
    let cur = state.current.borrow().clone();
    state.sheets.borrow_mut()[0] = cur;
    state.sheet_histories.borrow_mut()[0] = (
        state.undo_stack.borrow().clone(),
        state.redo_stack.borrow().clone(),
    );
    *state.active_sheet_index.borrow_mut() = 1;
    *state.current.borrow_mut() = state.sheets.borrow()[1].clone();
    state.undo_stack.borrow_mut().clear();
    state.redo_stack.borrow_mut().clear();

    // Mutate cell on Sheet 2 with undo recording
    let committed = commit_formula_edit(
        &mut state.current.borrow_mut(),
        &mut state.undo_stack.borrow_mut(),
        &mut state.redo_stack.borrow_mut(),
        CellRef::parse("A1").unwrap(),
        "Utilities",
    );
    assert!(committed);

    assert_eq!(
        state.current.borrow().raw(CellRef::parse("A1").unwrap()),
        Some("Utilities")
    );
    assert_eq!(state.undo_stack.borrow().len(), 1);

    // Undo on Sheet 2
    let tx = state.undo_stack.borrow_mut().pop().unwrap();
    tx.revert(&mut state.current.borrow_mut());
    assert_eq!(
        state.current.borrow().raw(CellRef::parse("A1").unwrap()),
        Some("Rent")
    );

    // Verify Sheet 1 was unaffected
    assert_eq!(
        state.sheets.borrow()[0].raw(CellRef::parse("A1").unwrap()),
        Some("Item")
    );

    // Rename active sheet
    state.current.borrow_mut().name = "Operating Expenses".to_string();
    assert_eq!(state.current.borrow().name, "Operating Expenses");

    // Remove active sheet from state
    let active = *state.active_sheet_index.borrow();
    state.sheets.borrow_mut().remove(active);
    state.sheet_histories.borrow_mut().remove(active);
    let next_idx = active.min(state.sheets.borrow().len().saturating_sub(1));
    *state.active_sheet_index.borrow_mut() = next_idx;
    *state.current.borrow_mut() = state.sheets.borrow()[next_idx].clone();

    assert_eq!(state.sheets.borrow().len(), 2);
    assert_eq!(*state.active_sheet_index.borrow(), 1);
    assert_eq!(state.current.borrow().name, "Summary");
}

#[test]
fn test_deep_audit_structural_mutations_and_sizing() {
    let state = make_test_state();

    // Initial starter sheet has 6 rows and 3 columns
    let initial_dims = state.current.borrow().dimensions();
    assert_eq!(initial_dims.rows, 6);
    assert_eq!(initial_dims.cols, 3);

    // Delete row 2
    let before = state.current.borrow().clone();
    let maybe_sheet = delete_row(&before, 2);
    assert!(maybe_sheet.is_some());
    let after = maybe_sheet.unwrap();
    assert_eq!(after.dimensions().rows, 5);

    let tx = SheetTransaction::Snapshot {
        before: Box::new(before),
        after: Box::new(after),
    };
    tx.apply(&mut state.current.borrow_mut());
    assert_eq!(state.current.borrow().dimensions().rows, 5);

    // Undo row deletion
    tx.revert(&mut state.current.borrow_mut());
    assert_eq!(state.current.borrow().dimensions().rows, 6);

    // Sizing adjustments
    state.current.borrow_mut().set_row_height(1, 32.0);
    assert_eq!(state.current.borrow().row_height(1), 32.0);

    state.current.borrow_mut().set_col_width(0, 120.0);
    assert_eq!(state.current.borrow().col_width(0), 120.0);
}

#[test]
fn test_deep_audit_clipboard_and_range_operations() {
    let mut sheet = Sheet::new("ClipboardAudit");
    sheet.set_str("A1", "Alpha");
    sheet.set_str("B1", "Beta");
    sheet.set_str("A2", "Gamma");
    sheet.set_str("B2", "Delta");

    // Copy 2x2 matrix
    let sel = GridSelection::new(CellRef::parse("A1").unwrap(), CellRef::parse("B2").unwrap());
    let matrix = copy_selection(&sheet, sel);
    assert_eq!(
        matrix,
        vec![
            vec!["Alpha".to_string(), "Beta".to_string()],
            vec!["Gamma".to_string(), "Delta".to_string()]
        ]
    );

    // Paste at offset C1
    let mut undo = Vec::new();
    let mut redo = Vec::new();
    let target_sel =
        GridSelection::new(CellRef::parse("C1").unwrap(), CellRef::parse("C1").unwrap());
    let cells: Vec<Vec<Cell>> = matrix
        .iter()
        .map(|row| row.iter().map(Cell::new).collect())
        .collect();
    let pasted_count = paste_selection(&mut sheet, &mut undo, &mut redo, target_sel, &cells, false);
    assert_eq!(pasted_count, 4);
    assert_eq!(sheet.raw(CellRef::parse("C1").unwrap()), Some("Alpha"));
    assert_eq!(sheet.raw(CellRef::parse("D1").unwrap()), Some("Beta"));
    assert_eq!(sheet.raw(CellRef::parse("C2").unwrap()), Some("Gamma"));
    assert_eq!(sheet.raw(CellRef::parse("D2").unwrap()), Some("Delta"));

    // Undo paste
    undo.pop().unwrap().revert(&mut sheet);
    assert_eq!(sheet.raw(CellRef::parse("C1").unwrap()), None);

    // Alignment test
    let align_changed = set_selection_alignment(
        &mut sheet,
        &mut undo,
        &mut redo,
        sel.range(),
        CellAlignment::Right,
    );
    assert!(align_changed);
    assert_eq!(
        sheet.cell_alignment(CellRef::parse("A1").unwrap()),
        CellAlignment::Right
    );

    // Undo alignment
    undo.pop().unwrap().revert(&mut sheet);
    assert_eq!(
        sheet.cell_alignment(CellRef::parse("A1").unwrap()),
        CellAlignment::General
    );
}

#[test]
fn test_deep_audit_data_interop_csv_and_xlsx() {
    let mut sheet = Sheet::new("InteropAudit");
    sheet.set_str("A1", "First Name");
    sheet.set_str("B1", "Notes, with comma");
    sheet.set_str("A2", "Jane");
    sheet.set_str("B2", "Multi\nLine");

    // CSV roundtrip
    let csv = to_csv(&sheet);
    let reloaded = from_csv("InteropAudit", &csv);
    assert_eq!(
        reloaded.raw(CellRef::parse("A1").unwrap()),
        Some("First Name")
    );
    assert_eq!(
        reloaded.raw(CellRef::parse("B1").unwrap()),
        Some("Notes, with comma")
    );
    assert_eq!(
        reloaded.raw(CellRef::parse("B2").unwrap()),
        Some("Multi\nLine")
    );

    // XLSX export
    let grid = vec![
        vec!["ID".to_string(), "Metric".to_string()],
        vec!["1".to_string(), "99.5".to_string()],
    ];
    let xlsx_bytes = export_xlsx_from_grid(&grid).expect("generate xlsx");
    assert!(!xlsx_bytes.is_empty());
    // Verify valid ZIP magic number
    assert_eq!(&xlsx_bytes[0..4], b"PK\x03\x04");
}

#[test]
fn test_native_menu_bar_reports_installation_status_and_preserves_actions() {
    let menu = NativeMenuBar::new();
    let bar = build_standard_menu_bar(
        "Loom Sheets",
        vec![
            MenuItem::action_with_shortcut(
                "file.export_csv",
                "Export CSV...",
                MenuShortcut::primary_shift("C"),
            ),
            MenuItem::action_with_shortcut(
                "file.export_xlsx",
                "Export Excel...",
                MenuShortcut::primary_shift("E"),
            ),
        ],
        vec![],
        vec![],
        vec![Menu::new(
            "Table",
            vec![
                MenuItem::action("table.add_row", "Add Row"),
                MenuItem::action("table.delete_row", "Delete Row"),
                MenuItem::action("table.add_col", "Add Column"),
                MenuItem::action("table.delete_col", "Delete Column"),
                MenuItem::Separator,
                MenuItem::action("table.sort_asc", "Sort Ascending"),
                MenuItem::action("table.sort_desc", "Sort Descending"),
            ],
        )],
    );

    // 1. Menu hierarchy structure
    assert!(bar.find_item("file.new").is_some());
    assert!(bar.find_item("file.save").is_some());
    assert!(bar.find_item("edit.undo").is_some());
    assert!(bar.find_item("table.sort_asc").is_some());
    assert!(bar.find_item("file.export_csv").is_some());

    // 2. Install the menu bar and honor only confirmed native installation.
    assert!(menu.install_menu_bar(&bar).is_ok());
    let installation_status = menu.installation_status();
    assert!(
        matches!(
            installation_status,
            loom_desktop::menu::NativeMenuInstallationStatus::Installed
                | loom_desktop::menu::NativeMenuInstallationStatus::MainThreadRequired
                | loom_desktop::menu::NativeMenuInstallationStatus::VerificationUnavailable
        ),
        "unexpected native menu installation status: {installation_status:?}"
    );
    assert_eq!(
        menu.is_installed(),
        installation_status == loom_desktop::menu::NativeMenuInstallationStatus::Installed,
        "is_installed must only report a confirmed native installation"
    );

    // 3. Action sink registration and invocation
    let dispatched = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let dispatched_ref = dispatched.clone();
    menu.register_action_sink(Arc::new(move |action: CommandAction| {
        dispatched_ref.lock().unwrap().push(action.id);
        Ok(())
    }))
    .expect("register sink");

    // Enabled action dispatches
    assert!(menu.dispatch_action("file.save").is_ok());
    assert_eq!(dispatched.lock().unwrap().as_slice(), &["file.save"]);

    // 4. State updates: disable an item and verify dispatch is rejected
    assert!(menu.update_item("file.save", false, None).is_ok());
    assert!(menu.dispatch_action("file.save").is_err());

    // Re-enable and verify dispatch succeeds
    assert!(menu.update_item("file.save", true, None).is_ok());
    assert!(menu.dispatch_action("file.save").is_ok());
    assert_eq!(
        dispatched.lock().unwrap().as_slice(),
        &["file.save", "file.save"]
    );

    // 5. Dynamic command projection update
    let cmd_state = CommandState::action("file.save", "Save Workbook")
        .with_shortcut(MenuShortcut::primary("S"))
        .with_enabled(true);
    assert!(menu.update_command_state(&cmd_state).is_ok());
    assert_eq!(
        menu.installed_menu_bar()
            .unwrap()
            .find_item("file.save")
            .unwrap()
            .label(),
        Some("Save Workbook")
    );
}

#[test]
fn test_plan_chart_validates_source_columns() {
    let mut sheet = Sheet::new("Sales");
    sheet.set_str("A1", "Quarter");
    sheet.set_str("B1", "Revenue");
    sheet.set_str("A2", "Q1");
    sheet.set_str("B2", "15000");

    let chart = plan_chart(&sheet, 0, 1).expect("plannable chart");
    assert_eq!(chart.kind, ChartKind::Bar);
    assert_eq!(chart.title, "Sales Chart");
    assert_eq!((chart.cat_col, chart.val_col), (0, 1));

    let empty = Sheet::new("Empty");
    let err = plan_chart(&empty, 0, 1).expect_err("needs data rows");
    assert!(err.contains("data row"), "unexpected hint: {err}");

    let mut text_only = Sheet::new("Text");
    text_only.set_str("A1", "Name");
    text_only.set_str("A2", "Alice");
    let err = plan_chart(&text_only, 0, 0).expect_err("needs numbers");
    assert!(err.contains('A'), "hint names columns: {err}");
}

#[test]
fn test_chart_path_builders_and_snapshot_undo() {
    let norm = vec![0.0f32, 0.5, 1.0];
    let line = line_path_commands(&norm);
    assert!(line.starts_with('M'));
    assert_eq!(line.matches('L').count(), 2);
    assert!(line_path_commands(&[]).is_empty());

    let wedges = pie_wedge_commands(&[1.0, 1.0, 2.0]);
    assert_eq!(wedges.len(), 3);
    for wedge in &wedges {
        assert!(wedge.starts_with("M50,50"), "wedge: {wedge}");
        assert!(wedge.contains('A'), "wedge: {wedge}");
    }
    let empty_pie = pie_wedge_commands(&[0.0, -1.0]);
    assert!(empty_pie.is_empty());

    // Inserting a chart is one Snapshot transaction: revert removes it.
    let mut sheet = Sheet::new("Snap");
    sheet.set_str("A2", "Q1");
    sheet.set_str("B2", "5");
    let before = sheet.clone();
    let mut after = before.clone();
    after.chart = Some(plan_chart(&before, 0, 1).expect("plan"));
    let mut undo = Vec::new();
    let mut redo = Vec::new();
    commit_transaction(
        &mut sheet,
        &mut undo,
        &mut redo,
        SheetTransaction::Snapshot {
            before: Box::new(before),
            after: Box::new(after),
        },
    );
    assert!(sheet.chart.is_some());
    let tx = undo.pop().expect("chart tx");
    tx.revert(&mut sheet);
    assert!(sheet.chart.is_none());
}

#[test]
fn test_plan_pivot_sheet_builds_live_cross_sheet_formulas() {
    let mut data = Sheet::new("Data");
    for (c, v) in [
        ("A1", "Category"),
        ("B1", "Amount"),
        ("A2", "Food"),
        ("B2", "10"),
        ("A3", "Rent"),
        ("B3", "20"),
        ("A4", "Food"),
        ("B4", "30"),
    ] {
        data.set_str(c, v);
    }

    let (pivot, groups) = plan_pivot_sheet(&data, 0, 1, PivotAggregation::Sum).expect("plan");
    assert_eq!(groups, 2);
    assert_eq!(pivot.name, "Pivot of Data");
    // Live SUMIF formulas against the source tab, first-appearance order.
    assert_eq!(
        pivot.raw(CellRef::parse("B2").unwrap()),
        Some("=SUMIF(Data!$A$2:$A$4,\"Food\",Data!$B$2:$B$4)")
    );
    assert_eq!(
        pivot.raw(CellRef::parse("B3").unwrap()),
        Some("=SUMIF(Data!$A$2:$A$4,\"Rent\",Data!$B$2:$B$4)")
    );
    let evaluated = loom_sheets_core::workbook::evaluate_workbook(&[data.clone(), pivot]);
    assert_eq!(
        evaluated[1]
            .get(&CellRef::parse("B2").unwrap())
            .map(|v| v.display())
            .as_deref(),
        Some("40")
    );
    assert_eq!(
        evaluated[1]
            .get(&CellRef::parse("B3").unwrap())
            .map(|v| v.display())
            .as_deref(),
        Some("20")
    );

    let (count_pivot, count_groups) =
        plan_pivot_sheet(&data, 0, 1, PivotAggregation::Count).expect("count plan");
    assert_eq!(count_groups, 2);
    assert_eq!(
        count_pivot.raw(CellRef::parse("B2").unwrap()),
        Some("=COUNTIF(Data!$A$2:$A$4,\"Food\")")
    );
    let counted = loom_sheets_core::workbook::evaluate_workbook(&[data.clone(), count_pivot]);
    assert_eq!(
        counted[1]
            .get(&CellRef::parse("B2").unwrap())
            .map(|v| v.display())
            .as_deref(),
        Some("2")
    );
}

#[test]
fn test_plan_pivot_validates_and_names_uniquely() {
    let empty = Sheet::new("Empty");
    let err = plan_pivot_sheet(&empty, 0, 1, PivotAggregation::Sum).expect_err("needs rows");
    assert!(err.contains("data row"), "unexpected hint: {err}");

    let mut text_only = Sheet::new("Text");
    text_only.set_str("A1", "Name");
    text_only.set_str("A2", "Alice");
    let err = plan_pivot_sheet(&text_only, 0, 0, PivotAggregation::Sum).expect_err("needs numbers");
    assert!(err.contains('A'), "hint names columns: {err}");

    let existing = vec![Sheet::new("Pivot of Data")];
    assert_eq!(
        unique_sheet_name("Pivot of Data", &existing),
        "Pivot of Data 2"
    );
    assert_eq!(unique_sheet_name("Fresh", &existing), "Fresh");
}

#[test]
fn test_borders_fill_and_font_size_toggle_undo() {
    use crate::formatting::{
        adjust_selection_font_size, cycle_selection_fill, set_selection_fill,
        toggle_selection_borders,
    };
    use loom_sheets_core::style::FillColor;

    let mut sheet = Sheet::new("style");
    let range = CellRange::parse("A1:B2").unwrap();
    let mut undo = Vec::new();
    let mut redo = Vec::new();
    let cell = CellRef::parse("A1").unwrap();

    assert!(toggle_selection_borders(
        &mut sheet, &mut undo, &mut redo, range
    ));
    assert!(sheet.cell_style(cell).borders.all());
    assert!(toggle_selection_borders(
        &mut sheet, &mut undo, &mut redo, range
    ));
    assert!(!sheet.cell_style(cell).borders.any());
    assert_eq!(undo.len(), 2);

    assert!(cycle_selection_fill(
        &mut sheet, &mut undo, &mut redo, range
    ));
    assert_eq!(sheet.cell_style(cell).fill, FillColor::Red);
    assert!(set_selection_fill(
        &mut sheet,
        &mut undo,
        &mut redo,
        range,
        FillColor::Blue
    ));
    assert_eq!(sheet.cell_style(cell).fill, FillColor::Blue);
    assert!(!set_selection_fill(
        &mut sheet,
        &mut undo,
        &mut redo,
        range,
        FillColor::Blue
    ));

    assert!(adjust_selection_font_size(
        &mut sheet, &mut undo, &mut redo, range, 1
    ));
    assert_eq!(sheet.cell_style(cell).font_size, Some(16));
    assert!(adjust_selection_font_size(
        &mut sheet, &mut undo, &mut redo, range, -1
    ));
    // Stepping back onto the theme size clears the override.
    assert_eq!(sheet.cell_style(cell).font_size, None);

    // Undo restores defaults in reverse order.
    while let Some(tx) = undo.pop() {
        tx.revert(&mut sheet);
    }
    assert!(sheet.cell_style(cell).is_default());
}

#[test]
fn chart_explicit_range_excludes_totals_and_stays_live() {
    let mut sheet = Sheet::new("Budget");
    for (cell, value) in [
        ("A1", "Item"),
        ("B1", "Amount (USD/month)"),
        ("A2", "Rent"),
        ("B2", "1200"),
        ("A3", "Food"),
        ("B3", "450"),
        ("A4", "Travel"),
        ("B4", "150"),
        ("A5", "Total"),
        ("B5", "=SUM(B2:B4)"),
    ] {
        sheet.set_str(cell, value);
    }
    let chart = crate::analysis::plan_chart_in_range(&sheet, 0, 1, 1, 3).unwrap();
    let points = crate::analysis::chart_points(&sheet, &chart);
    assert_eq!(points.len(), 3);
    assert_eq!(points.iter().map(|point| point.1).sum::<f64>(), 1800.0);
    sheet.set_str("B2", "1400");
    assert_eq!(crate::analysis::chart_points(&sheet, &chart)[0].1, 1400.0);
    sheet.chart = Some(chart.clone());
    let restored = loom_sheets_core::persistence::sheet_from_json(
        &loom_sheets_core::persistence::sheet_to_json(&sheet),
    )
    .unwrap();
    assert_eq!(restored.chart, Some(chart));
    assert_eq!(
        crate::analysis::chart_points(&restored, restored.chart.as_ref().unwrap()).len(),
        3
    );
}

/// Sorting used to move the Total and Average formula rows into the data, which
/// left `#REF!` and `#VALUE!` behind. Formula rows and everything under them must
/// stay put, and the formulas must still evaluate.
#[test]
fn sort_leaves_formula_rows_in_place_and_keeps_formulas_valid() {
    let state = make_test_state();
    let mut sheet = state.current.borrow_mut();
    let mut undo = state.undo_stack.borrow_mut();
    let mut redo = state.redo_stack.borrow_mut();
    let formulas_before: Vec<(CellRef, String)> = sheet
        .cells
        .iter()
        .filter(|(_, cell)| cell.is_formula())
        .map(|(at, cell)| (*at, cell.raw.clone()))
        .collect();
    assert!(
        !formulas_before.is_empty(),
        "the starter workbook has formula rows"
    );

    assert!(sort_table(&mut sheet, &mut undo, &mut redo, 1, false));

    for (at, raw) in &formulas_before {
        assert_eq!(
            sheet.raw(*at).unwrap(),
            raw.as_str(),
            "formula at {at:?} must not move"
        );
    }
    let values = loom_sheets_core::SheetModel::new(sheet.clone()).evaluate();
    assert!(
        !values
            .values()
            .any(|v| matches!(v, loom_sheets_core::Value::Error(_))),
        "no cell may evaluate to an error after sorting: {values:?}"
    );
    let status = sort_status(&sheet, Some(1), "descending");
    assert!(status.contains("formulas stayed in place"), "{status}");
}

#[test]
fn sort_keeps_a_text_header_row_and_orders_the_data_under_it() {
    let mut sheet = Sheet::new("Data");
    for (cell, raw) in [
        ("A1", "Item"),
        ("B1", "Price"),
        ("A2", "Apples"),
        ("B2", "3"),
        ("A3", "Pears"),
        ("B3", "1"),
        ("A4", "Figs"),
        ("B4", "2"),
    ] {
        sheet.set_str(cell, raw);
    }
    let (mut undo, mut redo) = (Vec::new(), Vec::new());
    assert_eq!(
        sort_table_with_keys(&mut sheet, &mut undo, &mut redo, 1, true, None),
        Some(1),
        "a text header over numbers is kept, so sorting starts at row 2"
    );
    let column: Vec<String> = (0..4)
        .map(|row| {
            sheet
                .raw(CellRef { row, col: 0 })
                .unwrap_or_default()
                .to_string()
        })
        .collect();
    assert_eq!(column, ["Item", "Pears", "Figs", "Apples"]);
}

#[test]
fn sort_moves_a_numeric_first_row_with_the_data() {
    let mut sheet = Sheet::new("Data");
    for (cell, raw) in [
        ("A1", "10"),
        ("B1", "c"),
        ("A2", "7"),
        ("B2", "b"),
        ("A3", "12"),
        ("B3", "a"),
    ] {
        sheet.set_str(cell, raw);
    }
    let (mut undo, mut redo) = (Vec::new(), Vec::new());
    assert_eq!(
        sort_table_with_keys(&mut sheet, &mut undo, &mut redo, 0, true, None),
        Some(0),
        "numbers in the first row are data, so every row sorts"
    );
    let column: Vec<String> = (0..3)
        .map(|row| {
            sheet
                .raw(CellRef { row, col: 0 })
                .unwrap_or_default()
                .to_string()
        })
        .collect();
    assert_eq!(column, ["7", "10", "12"]);
}

#[test]
fn sort_keeps_a_bold_first_row_as_the_header_without_numbers_below() {
    let mut sheet = Sheet::new("Data");
    for (cell, raw) in [("A1", "Name"), ("B1", "City"), ("A2", "Zed"), ("A3", "Amy")] {
        sheet.set_str(cell, raw);
    }
    for cell in ["A1", "B1"] {
        let cell = CellRef::parse(cell).expect("cell");
        sheet.set_cell_style(
            cell,
            loom_sheets_core::style::CellStyle {
                bold: true,
                ..loom_sheets_core::style::CellStyle::default()
            },
        );
    }
    let (mut undo, mut redo) = (Vec::new(), Vec::new());
    assert_eq!(
        sort_table_with_keys(&mut sheet, &mut undo, &mut redo, 0, true, None),
        Some(1)
    );
    assert_eq!(sheet.raw(CellRef::parse("A1").expect("cell")), Some("Name"));
    assert_eq!(sheet.raw(CellRef::parse("A2").expect("cell")), Some("Amy"));
}

#[test]
fn a_single_row_has_nothing_to_sort_even_without_a_header() {
    let mut sheet = Sheet::new("Data");
    sheet.set_str("A1", "5");
    let (mut undo, mut redo) = (Vec::new(), Vec::new());
    assert_eq!(
        sort_table_with_keys(&mut sheet, &mut undo, &mut redo, 0, true, None),
        None
    );
}

#[test]
fn insert_chart_undo_redo_restores_visible_chart() {
    use slint::Model as _;

    loom_test_support::capture::set_platform();
    let app = SheetsApp::new().expect("create SheetsApp");
    let state = make_test_state();
    let menu_service = std::sync::Arc::new(NativeMenuBar::new());
    register_sheet_actions(&app, &state, &menu_service);
    crate::chart_actions::register_chart_actions(&app, &state);
    crate::register_history_actions(&app, &state, &menu_service);
    apply_sheet(&app, &state);

    {
        let sheet = state.current.borrow();
        let values = evaluate(&sheet);
        crate::selection_projection::update_selection_range(
            &app,
            &sheet,
            &values,
            GridSelection::new(
                CellRef::parse("A1").expect("A1"),
                CellRef::parse("B4").expect("B4"),
            ),
        );
    }

    app.invoke_insert_chart();
    assert!(app.get_chart_exists());
    assert!(app.get_chart_visible());
    let expected_source = app.get_chart_source_range().to_string();
    let expected_title = app.get_chart_title().to_string();
    let expected_points = app.get_chart_normalized().row_count();
    let expected_categories: Vec<String> = app
        .get_chart_categories()
        .iter()
        .map(|s| s.to_string())
        .collect();
    let expected_values: Vec<String> = app
        .get_chart_values_display()
        .iter()
        .map(|s| s.to_string())
        .collect();
    assert!(!expected_source.is_empty());
    assert!(expected_points > 0);
    assert!(!expected_categories.is_empty());
    assert!(!expected_values.is_empty());

    app.invoke_undo();
    assert!(!app.get_chart_exists());
    assert!(!app.get_chart_visible());
    assert!(state.current.borrow().chart.is_none());
    assert_eq!(app.get_chart_normalized().row_count(), 0);
    assert_eq!(app.get_chart_categories().row_count(), 0);
    assert_eq!(app.get_chart_values_display().row_count(), 0);
    assert!(app.get_chart_source_range().is_empty());

    app.invoke_redo();
    assert!(
        app.get_chart_exists(),
        "redone chart must exist in sheet UI state"
    );
    assert!(
        app.get_chart_visible(),
        "redone chart must reopen visibly instead of staying hidden"
    );
    assert!(state.current.borrow().chart.is_some());
    assert_eq!(app.get_chart_source_range().as_str(), expected_source);
    assert_eq!(app.get_chart_title().as_str(), expected_title);
    assert_eq!(app.get_chart_normalized().row_count(), expected_points);
    let redone_categories: Vec<String> = app
        .get_chart_categories()
        .iter()
        .map(|s| s.to_string())
        .collect();
    let redone_values: Vec<String> = app
        .get_chart_values_display()
        .iter()
        .map(|s| s.to_string())
        .collect();
    assert_eq!(redone_categories, expected_categories);
    assert_eq!(redone_values, expected_values);
}

#[test]
fn blank_reference_formula_projects_zero_in_grid_and_selection() {
    use slint::Model as _;

    loom_test_support::capture::set_platform();
    let app = SheetsApp::new().expect("create SheetsApp");
    let state = make_test_state();
    state.install_workbook(vec![crate::blank_sheet()], 0);
    let menu_service = std::sync::Arc::new(NativeMenuBar::new());
    crate::register_cell_edit_action(&app, &state, &menu_service);
    apply_sheet(&app, &state);

    app.set_selected_cell("A1".into());
    app.set_selected_row(0);
    app.set_selected_col(0);
    app.invoke_commit_selected_cell("=B1".into());

    assert_eq!(
        app.get_cells().row_data(0).map(|s| s.to_string()),
        Some("0".to_string()),
        "grid cell A1 pointing to blank B1 must display 0"
    );
    assert_eq!(
        app.get_cells().row_data(1).map(|s| s.to_string()),
        Some(String::new()),
        "referenced blank cell B1 must remain blank"
    );
    assert_eq!(app.get_selection_value().as_str(), "0");
    assert_eq!(app.get_selection_formula().as_str(), "=B1");
    assert_eq!(
        app.get_cell_labels().row_data(0).map(|s| s.to_string()),
        Some("A1, value 0, formula =B1".to_string())
    );

    // Also verify workbook evaluation path feeds the same "0" into grid & selection projection.
    let (siblings, active) = crate::workbook_sheets(&state);
    let mut wb_values = loom_sheets_core::workbook::evaluate_workbook(&siblings);
    let active_values = wb_values.swap_remove(active);
    let a1 = CellRef::parse("A1").expect("A1");
    assert_eq!(active_values.get(&a1), Some(&Value::Number(0.0)));
    {
        let sheet = state.current.borrow();
        crate::project_sheet_inner(&app, &sheet, &active_values, true);
    }
    assert_eq!(
        app.get_cells().row_data(0).map(|s| s.to_string()),
        Some("0".to_string())
    );
    assert_eq!(app.get_selection_value().as_str(), "0");

    // Once B1 gets a value, the cached/workbook projection updates A1 away from 0.
    app.set_selected_cell("B1".into());
    app.set_selected_row(0);
    app.set_selected_col(1);
    app.invoke_commit_selected_cell("42".into());
    assert_eq!(
        app.get_cells().row_data(0).map(|s| s.to_string()),
        Some("42".to_string())
    );
}
