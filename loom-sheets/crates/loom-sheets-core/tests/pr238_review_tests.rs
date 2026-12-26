//! Regression tests for the PR #238 CodeRabbit findings on the Sheets core:
//! spaced range operators, whole-string case folding in wildcard criteria,
//! dynamic-array padding with no gaps, and lazy branches in dependencies.

use loom_sheets_core::{evaluate, CalcError, CellRef, Sheet, Value};

fn at(a1: &str) -> CellRef {
    CellRef::parse(a1).unwrap()
}

fn get(sheet: &Sheet, a1: &str) -> Option<Value> {
    evaluate(sheet).get(&at(a1)).cloned()
}

#[test]
fn range_colon_accepts_spaces_around_the_operator() {
    let mut sheet = Sheet::new("Main");
    sheet.set_str("A2", "2");
    sheet.set_str("A3", "3");
    sheet.set_str("B1", "=SUM($A$2 : $A$3)");
    // Row-only ranges live in row 1 so they do not include their own cell.
    sheet.set_str("C1", "=SUM($2 : $3)");
    sheet.set_str("D1", "=SUM($2:$3)");
    assert_eq!(get(&sheet, "B1"), Some(Value::Number(5.0)));
    assert_eq!(get(&sheet, "C1"), Some(Value::Number(5.0)));
    assert_eq!(get(&sheet, "C1"), get(&sheet, "D1"));
}

#[test]
fn range_colon_still_rejects_a_standalone_absolute_reference() {
    let mut sheet = Sheet::new("Main");
    sheet.set_str("A2", "2");
    sheet.set_str("B1", "=1+$A$2");
    sheet.set_str("B2", "=1+$2");
    assert_eq!(get(&sheet, "B1"), Some(Value::Number(3.0)));
    assert!(matches!(get(&sheet, "B2"), Some(Value::Error(_))));
}

#[test]
fn wildcard_criteria_matches_final_sigma_against_capital_sigma() {
    // Whole-string case folding maps a word-final capital sigma to final
    // sigma, so a wildcard criteria with lowercase final sigma finds the
    // capitalised text. Per-character folding would miss it.
    let mut sheet = Sheet::new("Main");
    sheet.set_str("A1", "ΟΔΟΣ");
    sheet.set_str("B1", "=COUNTIF(A1:A1,\"οδος*\")");
    assert_eq!(get(&sheet, "B1"), Some(Value::Number(1.0)));
}

#[test]
fn wrap_with_an_array_pad_and_no_gaps_is_accepted() {
    // Four values wrapped into two-row slices fill every cell: the pad is
    // never copied, so an array pad must not be refused.
    let mut sheet = Sheet::new("Main");
    sheet.set_str("A1", "=SUM(WRAPROWS({1,2,3,4},2,{9,10}))");
    sheet.set_str("A2", "=SUM(EXPAND({1,2},2,2,{9}))");
    assert_eq!(get(&sheet, "A1"), Some(Value::Number(10.0)));
    // The 2x2 result is {1,2;9,9}.
    assert_eq!(get(&sheet, "A2"), Some(Value::Number(21.0)));
}

#[test]
fn an_untaken_lazy_branch_is_not_a_circular_dependency() {
    let mut sheet = Sheet::new("Main");
    sheet.set_str("A1", "=IF(TRUE,1,A1)");
    sheet.set_str("B1", "=IFERROR(2,B1)");
    sheet.set_str("C1", "=IFS(TRUE,3,TRUE,C1)");
    sheet.set_str("D1", "=IFNA(4,D1)");
    assert_eq!(get(&sheet, "A1"), Some(Value::Number(1.0)));
    assert_eq!(get(&sheet, "B1"), Some(Value::Number(2.0)));
    assert_eq!(get(&sheet, "C1"), Some(Value::Number(3.0)));
    assert_eq!(get(&sheet, "D1"), Some(Value::Number(4.0)));
}

#[test]
fn a_taken_branch_that_loops_is_still_circular() {
    let mut sheet = Sheet::new("Main");
    sheet.set_str("A1", "=IF(TRUE,A1,1)");
    assert_eq!(get(&sheet, "A1"), Some(Value::Error(CalcError::Circular)));
}

#[test]
fn indirect_through_a_nested_let_sees_the_outer_binding() {
    use loom_sheets_core::workbook::evaluate_workbook;
    let mut main = Sheet::new("Main");
    main.set_str(
        "A1",
        "=LET(target,\"D!B1\",INDIRECT(LET(alias,target,alias)))",
    );
    main.set_str("A2", "=LET(t,\"A3\",LET(t,\"A4\",INDIRECT(LET(x,t,x))))");
    main.set_str("A3", "3");
    main.set_str("A4", "4");
    let mut d = Sheet::new("D");
    d.set_str("B1", "7");
    let results = evaluate_workbook(&[main, d]);
    assert_eq!(results[0].get(&at("A1")), Some(&Value::Number(7.0)));
    // The inner LET shadows the outer name, so the target is A4.
    assert_eq!(results[0].get(&at("A2")), Some(&Value::Number(4.0)));
}

#[test]
fn let_array_copies_of_long_text_are_budgeted_by_bytes() {
    // Each level doubles the text the previous array carries. Cells alone
    // stay far under the operation budget, so the bytes must be charged.
    let mut sheet = Sheet::new("Main");
    sheet.set_str(
        "A1",
        "=ROWS(LET(t,REPT(\"x\",32767),a,{t,t},b,{a,a},c,{b,b},d,{c,c},e,{d,d},\
         f,{e,e},g,{f,f},h,{g,g},i,{h,h},j,{i,i},k,{j,j},k))",
    );
    assert_eq!(get(&sheet, "A1"), Some(Value::Error(CalcError::Value)));
}

#[test]
fn let_keeps_small_array_bindings_working() {
    let mut sheet = Sheet::new("Main");
    sheet.set_str("A1", "=SUM(LET(t,2,a,{t,t},b,{a,a},b))");
    sheet.set_str("A2", "=LEN(LET(t,REPT(\"x\",100),a,{t,t},INDEX(a,1,2)))");
    assert_eq!(get(&sheet, "A1"), Some(Value::Number(8.0)));
    assert_eq!(get(&sheet, "A2"), Some(Value::Number(100.0)));
}

#[test]
fn a_multi_cell_foreign_offset_spills_its_array() {
    use loom_sheets_core::workbook::evaluate_workbook;
    let mut main = Sheet::new("Main");
    main.set_str("A1", "=OFFSET(Other!A1,0,0,2,2)");
    main.set_str("D1", "=SUM(OFFSET(Other!A1,0,0,2,2))");
    main.set_str("E1", "=OFFSET(Other!A1,0,0,1,1)");
    let mut other = Sheet::new("Other");
    for (a1, raw) in [("A1", "1"), ("B1", "2"), ("A2", "3"), ("B2", "4")] {
        other.set_str(a1, raw);
    }
    let results = evaluate_workbook(&[main, other]);
    let main = &results[0];
    // The anchor holds the array, as a local OFFSET does; the rest spill.
    assert_eq!(
        main.get(&at("A1")),
        Some(&Value::Array(
            vec![
                Value::Number(1.0),
                Value::Number(2.0),
                Value::Number(3.0),
                Value::Number(4.0)
            ],
            2,
            2
        ))
    );
    assert_eq!(main.get(&at("B1")), Some(&Value::Number(2.0)));
    assert_eq!(main.get(&at("A2")), Some(&Value::Number(3.0)));
    assert_eq!(main.get(&at("B2")), Some(&Value::Number(4.0)));
    assert_eq!(main.get(&at("D1")), Some(&Value::Number(10.0)));
    assert_eq!(main.get(&at("E1")), Some(&Value::Number(1.0)));
}

#[test]
fn a_computed_argument_foreign_offset_spills_its_array() {
    use loom_sheets_core::workbook::evaluate_workbook;
    let mut main = Sheet::new("Main");
    main.set_str("A1", "=OFFSET(Other!A1,0,0,C1,2)");
    main.set_str("C1", "=1+1");
    let mut other = Sheet::new("Other");
    for (a1, raw) in [("A1", "1"), ("B1", "2"), ("A2", "3"), ("B2", "4")] {
        other.set_str(a1, raw);
    }
    let results = evaluate_workbook(&[main, other]);
    let main = &results[0];
    // The height is a formula, so the area is named only at evaluation time;
    // it must still be the array anchor that spills.
    assert_eq!(
        main.get(&at("A1")),
        Some(&Value::Array(
            vec![
                Value::Number(1.0),
                Value::Number(2.0),
                Value::Number(3.0),
                Value::Number(4.0)
            ],
            2,
            2
        ))
    );
    assert_eq!(main.get(&at("B1")), Some(&Value::Number(2.0)));
}
