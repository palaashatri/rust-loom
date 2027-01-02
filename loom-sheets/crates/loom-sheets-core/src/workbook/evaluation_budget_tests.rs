//! Workbook-level regressions for issue #198: foreign ranges beyond the dense
//! budget either aggregate exactly or fail with the budget #NUM!, never with a
//! wrong value or a reference error.

use std::collections::HashMap;

use crate::workbook::evaluate_workbook;
use crate::{CalcError, CellRef, Sheet, Value};

fn cell(values: &[HashMap<CellRef, Value>], sheet: usize, at: &str) -> Value {
    values[sheet]
        .get(&CellRef::parse(at).expect("valid cell"))
        .cloned()
        .unwrap_or(Value::Empty)
}

fn number(values: &[HashMap<CellRef, Value>], sheet: usize, at: &str) -> f64 {
    match cell(values, sheet, at) {
        Value::Number(n) => n,
        other => panic!("{at} should be a number, got {other:?}"),
    }
}

#[test]
fn over_budget_range_fails_with_budget_error_not_a_wrong_value() {
    // 250 001 occupied cells exceed the dense budget. A consumer that needs
    // the whole shape must get the budget #NUM!: a per-reference error would
    // let COUNTA count it as a value and MATCH report "not found".
    let mut data = Sheet::new("Data");
    for row in 0..250_001u32 {
        data.set_raw(CellRef { row, col: 0 }, "1");
    }
    let mut report = Sheet::new("Report");
    report.set_str("A1", "=COUNTA(Data!A1:XFD1048576)");
    report.set_str("A2", "=MATCH(1,Data!A1:XFD1048576,0)");
    let values = evaluate_workbook(&[data, report]);

    assert_eq!(cell(&values, 1, "A1"), Value::Error(CalcError::Num));
    assert_eq!(cell(&values, 1, "A2"), Value::Error(CalcError::Num));
}

#[test]
fn sparse_range_aggregates_exactly_and_budgets_shape_consumers() {
    // Two occupied cells far apart: the bounding box is over the dense budget.
    let mut data = Sheet::new("Data");
    data.set_str("A1", "1");
    data.set_str("A300000", "2");
    let mut report = Sheet::new("Report");
    report.set_str("A1", "=COUNTA(Data!A1:A300000)");
    report.set_str("A2", "=SUM(Data!A1:A300000)");
    report.set_str("A3", "=MATCH(2,Data!A1:A300000,0)");
    let values = evaluate_workbook(&[data, report]);

    assert_eq!(number(&values, 1, "A1"), 2.0);
    assert_eq!(number(&values, 1, "A2"), 3.0);
    assert_eq!(cell(&values, 1, "A3"), Value::Error(CalcError::Num));
}

#[test]
fn empty_over_budget_range_reports_the_budget_error_for_shape_consumers() {
    // Aggregates over an empty range are exact; shape-needing consumers get
    // the budget #NUM!, not a reference error or a #VALUE! from an empty array.
    let empty = Sheet::new("Empty");
    let mut report = Sheet::new("Report");
    report.set_str("A1", "=SUM(Empty!A1:XFD1048576)");
    report.set_str("A2", "=COUNTA(Empty!A1:XFD1048576)");
    report.set_str("A3", "=COUNTBLANK(Empty!A1:XFD1048576)");
    report.set_str("A4", "=VLOOKUP(1,Empty!A1:XFD1048576,1,FALSE)");
    let values = evaluate_workbook(&[empty, report]);

    assert_eq!(number(&values, 1, "A1"), 0.0);
    assert_eq!(number(&values, 1, "A2"), 0.0);
    assert_eq!(cell(&values, 1, "A3"), Value::Error(CalcError::Num));
    assert_eq!(cell(&values, 1, "A4"), Value::Error(CalcError::Num));
}
