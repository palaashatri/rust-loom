//! Regressions: reads of spilled dynamic-array results, directly, through
//! dynamic `INDIRECT` ranges and across sheets.

use std::collections::HashMap;

use crate::workbook::evaluate_workbook;
use crate::{CellRef, Sheet, Value};

fn number(values: &[HashMap<CellRef, Value>], sheet: usize, at: &str) -> f64 {
    match values[sheet].get(&CellRef::parse(at).expect("valid cell")) {
        Some(Value::Number(n)) => *n,
        other => panic!("{at} should be a number, got {other:?}"),
    }
}

#[test]
fn sum_of_indirect_text_range_sees_spilled_cells() {
    let mut sheet = Sheet::new("Main");
    sheet.set_str("C1", "=SEQUENCE(3)");
    sheet.set_str("E1", "C1:C3");
    sheet.set_str("F1", "=SUM(INDIRECT(E1))");
    let values = evaluate_workbook(&[sheet]);

    assert_eq!(number(&values, 0, "F1"), 6.0);
}

#[test]
fn direct_range_and_anchor_reads_take_the_anchor_element() {
    let mut sheet = Sheet::new("Main");
    sheet.set_str("C1", "=SEQUENCE(3)");
    sheet.set_str("F1", "=SUM(C1:C3)");
    sheet.set_str("F2", "=C1");
    sheet.set_str("F3", "=C1+C2+C3");
    let values = evaluate_workbook(&[sheet]);

    assert_eq!(number(&values, 0, "F1"), 6.0);
    assert_eq!(number(&values, 0, "F2"), 1.0);
    assert_eq!(number(&values, 0, "F3"), 6.0);
}

#[test]
fn downstream_of_indirect_over_spill_recomputes_and_follows_resize() {
    let mut sheet = Sheet::new("Main");
    sheet.set_str("B1", "4");
    sheet.set_str("C1", "=SEQUENCE(B1)");
    sheet.set_str("E1", "C1:C4");
    sheet.set_str("F1", "=SUM(INDIRECT(E1))");
    sheet.set_str("G1", "=F1*10");
    let values = evaluate_workbook(&[sheet]);

    assert_eq!(number(&values, 0, "F1"), 10.0);
    assert_eq!(number(&values, 0, "G1"), 100.0);
}

#[test]
fn cross_sheet_indirect_over_spill_on_another_sheet() {
    let mut data = Sheet::new("Data");
    data.set_str("C1", "=SEQUENCE(3)");
    let mut report = Sheet::new("Report");
    report.set_str("A1", "Data!C1:C3");
    report.set_str("B1", "=SUM(INDIRECT(A1))");
    report.set_str("B2", "=SUM(Data!C1:C3)");
    report.set_str("B3", "=INDIRECT(\"Data!C1\")+INDIRECT(\"Data!C2\")");
    let values = evaluate_workbook(&[data, report]);

    assert_eq!(number(&values, 1, "B1"), 6.0);
    assert_eq!(number(&values, 1, "B2"), 6.0);
    assert_eq!(number(&values, 1, "B3"), 3.0);
}
