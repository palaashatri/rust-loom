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
