//! Workbook-level regressions for foreign ranges, spill placement, LET with
//! INDIRECT and sparse aggregates (tracked in issue #198).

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
fn foreign_range_keeps_its_full_extent_for_lookups_and_counts() {
    // Only A5 is occupied; the range must not shrink to its bounding box.
    let mut data = Sheet::new("Data");
    data.set_str("A5", "42");
    data.set_str("B1", "7");
    let mut report = Sheet::new("Report");
    report.set_str("A1", "=INDEX(Data!A1:A10,5)");
    report.set_str("A2", "=MATCH(42,Data!A1:A10,0)");
    report.set_str("A3", "=COUNTBLANK(Data!A1:A10)");
    report.set_str("A4", "=SUMPRODUCT(Data!A1:A10)");
    let values = evaluate_workbook(&[data, report]);

    assert_eq!(number(&values, 1, "A1"), 42.0);
    assert_eq!(number(&values, 1, "A2"), 5.0);
    assert_eq!(number(&values, 1, "A3"), 9.0);
    assert_eq!(number(&values, 1, "A4"), 42.0);
}

#[test]
fn empty_foreign_range_counts_its_blank_cells() {
    let empty = Sheet::new("Empty");
    let mut report = Sheet::new("Report");
    report.set_str("A1", "=COUNTBLANK(Empty!A1:A3)");
    report.set_str("A2", "=COUNTIF(Empty!A1:A3,\"\")");
    report.set_str("A3", "=VLOOKUP(1,Empty!A1:B3,2,FALSE)");
    let values = evaluate_workbook(&[empty, report]);

    assert_eq!(number(&values, 1, "A1"), 3.0);
    assert_eq!(number(&values, 1, "A2"), 3.0);
    assert_eq!(
        cell(&values, 1, "A3"),
        Value::Error(CalcError::NA),
        "a missing key in a blank table is #N/A"
    );
}

#[test]
fn unknown_foreign_sheet_errors_stay_inside_iferror() {
    let mut report = Sheet::new("Report");
    report.set_str("A1", "=IFERROR(SUM(Missing!A1:A3),7)");
    report.set_str("A2", "=IF(ISERROR(SUM(Missing!A1:A3)),1,2)");
    report.set_str("A3", "=IFERROR(Missing!A1,8)");
    let values = evaluate_workbook(&[report]);

    assert_eq!(number(&values, 0, "A1"), 7.0);
    assert_eq!(number(&values, 0, "A2"), 1.0);
    assert_eq!(number(&values, 0, "A3"), 8.0);
}

#[test]
fn offset_from_another_sheet_moves_by_the_requested_rows() {
    let mut data = Sheet::new("Data");
    data.set_str("A1", "10");
    data.set_str("A2", "20");
    let mut report = Sheet::new("Report");
    report.set_str("A1", "=OFFSET(Data!A1,1,0)");
    let values = evaluate_workbook(&[data, report]);

    assert_eq!(number(&values, 1, "A1"), 20.0);
}

#[test]
fn let_with_random_and_indirect_evaluates_each_binding_once() {
    // r - r must be exactly zero: RAND() is drawn once, not once per use.
    let mut sheet = Sheet::new("Let");
    sheet.set_str("A1", "10");
    sheet.set_str("B1", "=LET(r, RAND(), x, INDIRECT(\"A1\"), r - r + x)");
    let values = evaluate_workbook(&[sheet]);

    assert_eq!(number(&values, 0, "B1"), 10.0);
}

#[test]
fn let_doubling_chain_with_indirect_stays_bounded() {
    // Letter-only names: `v1` would be a cell reference, not a name.
    let name = |i: usize| char::from(b'a' + i as u8).to_string();
    let mut sheet = Sheet::new("Chain");
    sheet.set_str("A1", "1");
    let mut formula = format!("=LET({}, INDIRECT(\"A1\")", name(0));
    for i in 1..=24 {
        formula.push_str(&format!(", {}, {p}+{p}", name(i), p = name(i - 1)));
    }
    formula.push_str(&format!(", {})", name(24)));
    sheet.set_str("B1", &formula);
    let values = evaluate_workbook(&[sheet]);

    assert_eq!(number(&values, 0, "B1"), 16_777_216.0);
}

#[test]
fn array_constant_formula_spills() {
    let mut sheet = Sheet::new("Const");
    sheet.set_str("A1", "={1,2;3,4}");
    let values = evaluate_workbook(&[sheet]);

    assert_eq!(number(&values, 0, "B2"), 4.0);
    assert_eq!(number(&values, 0, "A2"), 3.0);
}

#[test]
fn broadcast_range_formula_spills() {
    let mut sheet = Sheet::new("Broadcast");
    sheet.set_str("A1", "1");
    sheet.set_str("A2", "2");
    sheet.set_str("A3", "3");
    sheet.set_str("C1", "=A1:A3*2");
    let values = evaluate_workbook(&[sheet]);

    assert!(matches!(cell(&values, 0, "C1"), Value::Array(_, 3, 1)));
    assert_eq!(number(&values, 0, "C2"), 4.0);
    assert_eq!(number(&values, 0, "C3"), 6.0);
}

#[test]
fn spill_past_the_last_row_is_spill_error() {
    let mut sheet = Sheet::new("Edge");
    sheet.set_str("A1048576", "=SEQUENCE(2,1)");
    let values = evaluate_workbook(&[sheet]);

    assert_eq!(
        cell(&values, 0, "A1048576"),
        Value::Error(CalcError::Spill),
        "a spill beyond MAX_ROWS is blocked"
    );
}

#[test]
fn whitespace_text_blocks_a_spill() {
    let mut sheet = Sheet::new("Blank");
    sheet.set_str("A1", "=SEQUENCE(1,2)");
    sheet.set_str("B1", " ");
    let values = evaluate_workbook(&[sheet]);

    assert_eq!(
        cell(&values, 0, "A1"),
        Value::Error(CalcError::Spill),
        "a literal space is occupied, not free"
    );
}

#[test]
fn sparse_stdev_var_and_median_are_aggregated_without_the_dense_budget() {
    let mut big = Sheet::new("Big");
    big.set_str("A1", "1");
    big.set_str("A2", "2");
    big.set_str("A3", "3");
    let mut report = Sheet::new("Report");
    report.set_str("A1", "=STDEV(Big!A1:XFD1048576)");
    report.set_str("A2", "=VAR(Big!A1:XFD1048576)");
    report.set_str("A3", "=MEDIAN(Big!A1:XFD1048576)");
    let values = evaluate_workbook(&[big, report]);

    assert!((number(&values, 1, "A1") - 1.0).abs() < 1e-12);
    assert!((number(&values, 1, "A2") - 1.0).abs() < 1e-12);
    assert_eq!(number(&values, 1, "A3"), 2.0);
}

#[test]
fn mutual_indirect_cycle_is_circular_like_a_direct_cycle() {
    let mut sheet = Sheet::new("Cycle");
    sheet.set_str("A1", "=INDIRECT(\"B1\")");
    sheet.set_str("B1", "=INDIRECT(\"A1\")");
    let values = evaluate_workbook(&[sheet]);

    assert_eq!(cell(&values, 0, "A1"), Value::Error(CalcError::Circular));
    assert_eq!(cell(&values, 0, "B1"), Value::Error(CalcError::Circular));
}

// Verification of the open items in issue #191 (sparse AVERAGEIF, error
// propagation in LEFT, parity of large ISEVEN/ISODD, UNIQUE identity, LET
// with array constants, INDIRECT in lazy IF-family calls, accented sheet
// names and unary plus).

#[test]
fn sparse_averageif_uses_numeric_count_as_denominator() {
    let mut sheet = Sheet::new("Sparse");
    sheet.set_str("A1", "10");
    sheet.set_str("A2", "20");
    sheet.set_str("B1", "=AVERAGEIF(A:A,\"<>foo\")");
    let values = evaluate_workbook(&[sheet]);

    assert_eq!(number(&values, 0, "B1"), 15.0);
}

#[test]
fn left_propagates_argument_errors() {
    let mut sheet = Sheet::new("Left");
    sheet.set_str("A1", "=LEFT(\"abc\",1/0)");
    sheet.set_str("A2", "=RIGHT(\"abc\",1/0)");
    sheet.set_str("A3", "=MID(\"abc\",1/0,1)");
    let values = evaluate_workbook(&[sheet]);

    assert_eq!(cell(&values, 0, "A1"), Value::Error(CalcError::DivZero));
    assert_eq!(cell(&values, 0, "A2"), Value::Error(CalcError::DivZero));
    assert_eq!(cell(&values, 0, "A3"), Value::Error(CalcError::DivZero));
}

#[test]
fn iseven_and_isodd_are_exact_beyond_i64() {
    let mut sheet = Sheet::new("Parity");
    sheet.set_str("A1", "=ISEVEN(1E20)");
    sheet.set_str("A2", "=ISODD(1E20)");
    let values = evaluate_workbook(&[sheet]);

    assert_eq!(cell(&values, 0, "A1"), Value::Bool(true));
    assert_eq!(cell(&values, 0, "A2"), Value::Bool(false));
}

#[test]
fn unique_distinguishes_number_from_text_and_folds_case() {
    let mut sheet = Sheet::new("Unique");
    sheet.set_str("A1", "1");
    sheet.set_str("A2", "1");
    sheet.set_str("A3", "=\"1\"");
    sheet.set_str("C1", "=ROWS(UNIQUE(A1:A3))");
    sheet.set_str("B1", "a");
    sheet.set_str("B2", "A");
    sheet.set_str("D1", "=ROWS(UNIQUE(B1:B2))");
    let values = evaluate_workbook(&[sheet]);

    assert_eq!(
        number(&values, 0, "C1"),
        2.0,
        "number 1 and text \"1\" differ"
    );
    assert_eq!(number(&values, 0, "D1"), 1.0, "UNIQUE is case-insensitive");
}

#[test]
fn indirect_in_lazy_if_family_does_not_create_false_cycle() {
    let mut sheet = Sheet::new("Lazy");
    sheet.set_str("A1", "=IFNA(1,INDIRECT(\"A1\"))");
    sheet.set_str("A2", "=IF(TRUE,1,INDIRECT(\"A2\"))");
    let values = evaluate_workbook(&[sheet]);

    assert_eq!(number(&values, 0, "A1"), 1.0);
    assert_eq!(number(&values, 0, "A2"), 1.0);
}

#[test]
fn let_substitutes_inside_array_constants() {
    let mut sheet = Sheet::new("LetArr");
    sheet.set_str("A1", "=LET(x,5,SUM({x,2}))");
    let values = evaluate_workbook(&[sheet]);

    assert_eq!(number(&values, 0, "A1"), 7.0);
}

#[test]
fn accented_sheet_names_resolve_case_insensitively() {
    let mut data = Sheet::new("Données");
    data.set_str("A1", "3");
    let mut report = Sheet::new("Report");
    report.set_str("A1", "=DONNÉES!A1");
    report.set_str("A2", "=données!A1");
    let values = evaluate_workbook(&[data, report]);

    assert_eq!(number(&values, 1, "A1"), 3.0);
    assert_eq!(number(&values, 1, "A2"), 3.0);
}

#[test]
fn unary_plus_is_accepted_as_a_no_op() {
    let mut sheet = Sheet::new("Plus");
    sheet.set_str("A1", "4");
    sheet.set_str("B1", "=+A1");
    sheet.set_str("B2", "=+1+2");
    sheet.set_str("B3", "=1*+2");
    let values = evaluate_workbook(&[sheet]);

    assert_eq!(number(&values, 0, "B1"), 4.0);
    assert_eq!(number(&values, 0, "B2"), 3.0);
    assert_eq!(number(&values, 0, "B3"), 2.0);
}

#[test]
fn criteria_and_products_over_two_differently_occupied_columns_keep_positions() {
    // A5 and B5 are the only values in A and B; B1 sits beside a blank A1.
    let mut data = Sheet::new("Data");
    data.set_str("A5", "5");
    data.set_str("B5", "10");
    data.set_str("B1", "3");
    let mut report = Sheet::new("Report");
    report.set_str("A1", "=SUMIF(Data!A1:A10,\">0\",Data!B1:B10)");
    report.set_str("A2", "=SUMIF(Data!A1:A10,\"\",Data!B1:B10)");
    report.set_str("A3", "=SUMPRODUCT(Data!A1:A10,Data!B1:B10)");
    let values = evaluate_workbook(&[data, report]);

    assert_eq!(number(&values, 1, "A1"), 10.0);
    assert_eq!(number(&values, 1, "A2"), 3.0);
    assert_eq!(number(&values, 1, "A3"), 50.0);
}
