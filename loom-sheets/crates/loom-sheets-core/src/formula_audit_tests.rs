//! Regression checks for the 2026-12 Sheets formula audit (issue #194).
//! Each test pins one reported behaviour; a test that passes on current
//! code records that the finding is already fixed.

use crate::{evaluate, CalcError, CalculationCache, CellRef, Sheet, Value};

fn eval_with(setup: &[(&str, &str)], formula: &str) -> Value {
    let mut sheet = Sheet::new("t");
    for (at, raw) in setup {
        sheet.set_str(at, raw);
    }
    sheet.set_str("Z1", formula);
    evaluate(&sheet)
        .get(&CellRef::parse("Z1").unwrap())
        .cloned()
        .unwrap_or(Value::Empty)
}

#[test]
fn xlookup_and_xmatch_reject_out_of_range_match_mode() {
    let setup = [("A1", "1"), ("B1", "2")];
    assert_eq!(
        eval_with(&setup, "=XLOOKUP(1,A1,B1,\"none\",99)"),
        Value::Error(CalcError::Value)
    );
    assert_eq!(
        eval_with(&setup, "=XMATCH(1,A1,99)"),
        Value::Error(CalcError::Value)
    );
}

#[test]
fn next_smaller_match_uses_exact_order_without_epsilon() {
    let setup = [("A1", "0"), ("A2", "1"), ("B1", "a"), ("B2", "b")];
    assert_eq!(
        eval_with(&setup, "=XLOOKUP(1E-11,A1:A2,B1:B2,\"none\",-1)"),
        Value::Text("a".to_string())
    );
}

#[test]
fn rows_of_offset_reports_its_full_height() {
    assert_eq!(
        eval_with(&[], "=ROWS(OFFSET(A1,0,0,500000,1))"),
        Value::Number(500000.0)
    );
}

#[test]
fn conditional_aggregates_accept_offset_ranges() {
    let setup = [("A1", "1"), ("A2", "2"), ("A3", "3")];
    assert_eq!(
        eval_with(&setup, "=COUNTIF(OFFSET(A1,0,0,3,1),\">1\")"),
        Value::Number(2.0)
    );
    assert_eq!(
        eval_with(&setup, "=SUMIF(OFFSET(A1,0,0,3,1),\">1\")"),
        Value::Number(5.0)
    );
    assert_eq!(
        eval_with(&setup, "=COUNTBLANK(OFFSET(A1,0,0,4,1))"),
        Value::Number(1.0)
    );
}

#[test]
fn parser_rejects_stray_dollar_and_double_equals() {
    assert_eq!(eval_with(&[], "=$SUM(1,2)"), Value::Error(CalcError::Parse));
    assert_eq!(eval_with(&[], "=1+$2"), Value::Error(CalcError::Parse));
    assert_eq!(eval_with(&[], "=1==1"), Value::Error(CalcError::Parse));
}

#[test]
fn array_constant_references_are_recalculated() {
    let mut sheet = Sheet::new("t");
    sheet.set_str("A1", "1");
    sheet.set_str("B1", "2");
    sheet.set_str("Z1", "=SUM({A1,B1})");
    let mut cache = CalculationCache::default();
    cache.rebuild(&sheet);
    assert_eq!(
        cache.values[&CellRef::parse("Z1").unwrap()],
        Value::Number(3.0)
    );
    sheet.set_str("A1", "10");
    cache.recalculate(&sheet, &[CellRef::parse("A1").unwrap()]);
    assert_eq!(
        cache.values[&CellRef::parse("Z1").unwrap()],
        Value::Number(12.0)
    );
}

#[test]
fn dollar_of_a_tiny_negative_rounds_without_a_sign() {
    assert_eq!(
        eval_with(&[], "=DOLLAR(-0.001,2)"),
        Value::Text("$0.00".to_string())
    );
}

#[test]
fn fixed_of_a_huge_number_does_not_become_infinite() {
    match eval_with(&[], "=FIXED(1E305,10)") {
        Value::Text(text) => {
            assert!(!text.contains("inf") && !text.contains("NaN"), "{text}");
        }
        other => panic!("expected text, got {other:?}"),
    }
}

#[test]
fn format_with_hundreds_of_decimal_placeholders_stays_finite() {
    let code = format!("0.{}", "0".repeat(310));
    let text = crate::functions_format::format_number(1.5, &code).expect("formats");
    assert!(!text.contains("NaN") && !text.contains("inf"), "{text}");
}

#[test]
fn wildcard_pattern_with_many_stars_terminates_quickly() {
    let long = "a".repeat(5000);
    let setup = [("A1", long.as_str())];
    assert_eq!(
        eval_with(&setup, "=COUNTIF(A1,\"*a*a*a*a*a*a*a*a*b\")"),
        Value::Number(0.0)
    );
}

#[test]
fn workday_and_networkdays_over_a_huge_span_hit_the_ops_budget() {
    // 2.9M day steps exceed MAX_EVAL_OPS (2M); the check runs before the loop.
    assert!(matches!(
        eval_with(&[], "=WORKDAY(1,2900000)"),
        Value::Error(_)
    ));
    assert!(matches!(
        eval_with(&[], "=NETWORKDAYS(1,2900000)"),
        Value::Error(_)
    ));
}

#[test]
fn mode_over_a_quarter_million_cells_is_linear_and_correct() {
    let cells: Vec<(String, String)> = (1..=250_000)
        .map(|row| (format!("A{row}"), format!("{}", row % 1000)))
        .collect();
    let setup: Vec<(&str, &str)> = cells
        .iter()
        .map(|(a, b)| (a.as_str(), b.as_str()))
        .collect();
    assert_eq!(eval_with(&setup, "=MODE(A1:A250000)"), Value::Number(1.0));
}

#[test]
fn cycle_through_iferror_is_circular_in_both_cells_and_both_orders() {
    // A cycle with IFERROR on either side must not resolve by cell order.
    for (a, b) in [("=IFERROR(B1,5)", "=A1+1"), ("=B1+1", "=IFERROR(A1,5)")] {
        let mut sheet = Sheet::new("t");
        sheet.set_str("A1", a);
        sheet.set_str("B1", b);
        let values = evaluate(&sheet);
        for cell in ["A1", "B1"] {
            let value = values.get(&CellRef::parse(cell).unwrap()).cloned();
            assert_eq!(value, Some(Value::Error(CalcError::Circular)), "{cell}");
        }
    }
}

#[test]
fn incremental_recalc_of_a_cycle_through_iferror_matches_full_evaluation() {
    let mut sheet = Sheet::new("t");
    sheet.set_str("A1", "1");
    sheet.set_str("B1", "=IFERROR(C1,5)");
    sheet.set_str("C1", "=B1+A1");
    let mut cache = CalculationCache::default();
    cache.rebuild(&sheet);
    sheet.set_str("A1", "2");
    cache.recalculate(&sheet, &[CellRef::parse("A1").unwrap()]);
    let full = evaluate(&sheet);
    for cell in ["B1", "C1"] {
        let at = CellRef::parse(cell).unwrap();
        assert_eq!(cache.values.get(&at), full.get(&at), "{cell}");
    }
}
