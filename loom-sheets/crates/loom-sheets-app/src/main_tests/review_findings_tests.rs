use super::*;
use loom_sheets_core::{SheetChart, SheetTable};

fn at(a1: &str) -> CellRef {
    CellRef::parse(a1).unwrap()
}

#[test]
fn keyboard_navigation_reaches_merged_cells_and_tables() {
    let mut sheet = Sheet::new("Data");
    sheet.set_str("A1", "title");
    sheet
        .merged_ranges
        .push(loom_sheets_core::CellRange::new(at("B2"), at("D5")));
    assert_eq!((sheet.dimensions().rows, sheet.dimensions().cols), (5, 4));
    sheet.tables.push(SheetTable {
        id: "t".into(),
        name: "T".into(),
        start_row: 3,
        start_col: 4,
        rows: 6,
        cols: 2,
        style: Default::default(),
        show_title: true,
        alternating_rows: true,
        header_rows: 1,
        header_cols: 0,
        footer_rows: 0,
    });
    assert_eq!((sheet.dimensions().rows, sheet.dimensions().cols), (9, 6));
}

#[test]
fn a_new_chart_source_keeps_the_settings_the_user_chose() {
    let existing = SheetChart {
        title: "Mine".into(),
        val_col: 1,
        show_legend: false,
        x_axis_label: "Month".into(),
        y_axis_label: "USD".into(),
        series_name: "Spend".into(),
        bounds: Some([1.0, 2.0, 300.0, 200.0]),
        ..Default::default()
    };
    let planned = SheetChart {
        title: "Data Chart".into(),
        val_col: 1,
        start_row: 4,
        end_row: Some(9),
        ..Default::default()
    };
    let same_column = crate::analysis::with_new_source(existing.clone(), planned.clone());
    assert_eq!(
        same_column,
        SheetChart {
            start_row: 4,
            end_row: Some(9),
            ..existing.clone()
        }
    );
    let other_column = crate::analysis::with_new_source(
        existing,
        SheetChart {
            val_col: 3,
            ..planned
        },
    );
    assert_eq!(
        other_column.series_name, "",
        "the name belonged to column B"
    );
    assert_eq!(other_column.title, "Mine");
}

#[test]
fn a_copied_chart_uses_the_custom_series_name() {
    let mut chart = SheetChart {
        series_name: " Spend ".into(),
        ..Default::default()
    };
    assert_eq!(
        crate::chart_actions::series_label(&chart, "Amount (USD)"),
        "Spend"
    );
    chart.series_name.clear();
    assert_eq!(
        crate::chart_actions::series_label(&chart, "Amount (USD)"),
        "Amount"
    );
}

/// Data in A1:B3 plus an empty merge far below it. Navigation may reach the
/// merge, but sort, pivot and chart work must stop at the populated rows.
fn sheet_with_distant_empty_merge() -> Sheet {
    let mut sheet = Sheet::new("Data");
    sheet.set_str("A1", "Category");
    sheet.set_str("B1", "Value");
    sheet.set_str("A2", "x");
    sheet.set_str("B2", "10");
    sheet.set_str("A3", "y");
    sheet.set_str("B3", "20");
    sheet
        .merged_ranges
        .push(loom_sheets_core::CellRange::new(at("D10"), at("E10")));
    sheet
}

#[test]
fn sort_bounds_stop_at_populated_rows_not_empty_merges() {
    let sheet = sheet_with_distant_empty_merge();
    assert_eq!(sheet.dimensions().rows, 10);
    assert_eq!(crate::actions::sortable_last_row(&sheet), 2);
}

#[test]
fn pivot_ranges_stop_at_populated_rows_not_empty_merges() {
    let mut sheet = Sheet::new("Data");
    sheet.set_str("A1", "Category");
    sheet.set_str("B1", "Value");
    sheet.set_str("B2", "10");
    sheet
        .merged_ranges
        .push(loom_sheets_core::CellRange::new(at("D5"), at("E5")));
    let (pivot, _) =
        crate::analysis::plan_pivot_sheet(&sheet, 0, 1, loom_sheets_core::PivotAggregation::Count)
            .expect("pivot plans from the populated rows");
    let formulas: Vec<String> = (0..8)
        .flat_map(|row| (0..4).map(move |col| CellRef { row, col }))
        .filter_map(|cell| pivot.raw(cell).map(str::to_string))
        .filter(|raw| raw.starts_with('='))
        .collect();
    assert!(!formulas.is_empty(), "pivot wrote no formulas");
    assert!(
        formulas.iter().all(|raw| !raw.contains("$A$5")),
        "formulas reach the empty merge: {formulas:?}"
    );
}

#[test]
fn chart_end_row_stops_at_populated_rows_not_empty_merges() {
    let sheet = sheet_with_distant_empty_merge();
    let chart = crate::analysis::plan_chart(&sheet, 0, 1).expect("chart plans");
    assert_eq!(chart.end_row, Some(2));
}
