//! Regression tests for the PR #251 CodeRabbit findings on the Sheets core:
//! per-character caseless wildcard matching, the LET text budget for nested
//! scopes, and lexical bindings for LET arguments passed to INDIRECT.

use loom_sheets_core::workbook::evaluate_workbook;
use loom_sheets_core::{evaluate, CalcError, CellRef, Sheet, Value};

fn at(a1: &str) -> CellRef {
    CellRef::parse(a1).unwrap()
}

fn get(sheet: &Sheet, a1: &str) -> Option<Value> {
    evaluate(sheet).get(&at(a1)).cloned()
}

#[test]
fn wildcard_star_counts_the_original_sigma_characters() {
    // The literal `ΟΣ` must match `ΟΣ` in the cell whatever the wildcard
    // after it consumes: folding the pattern as a whole string turned its
    // capital sigma into final sigma and missed the cell.
    let mut sheet = Sheet::new("Main");
    sheet.set_str("A1", "ΟΣΑ");
    sheet.set_str("B1", "=COUNTIF(A1:A1,\"ΟΣ*\")");
    assert_eq!(get(&sheet, "B1"), Some(Value::Number(1.0)));
}

#[test]
fn wildcard_literal_sigma_matches_the_whole_word() {
    let mut sheet = Sheet::new("Main");
    sheet.set_str("A1", "ΟΣ");
    sheet.set_str("B1", "=COUNTIF(A1:A1,\"ΟΣ\")");
    assert_eq!(get(&sheet, "B1"), Some(Value::Number(1.0)));
}

#[test]
fn question_mark_consumes_one_source_character_when_folding_case() {
    // Lowercasing `İ` yields two characters; `?` must still match the one
    // character the cell holds.
    let mut sheet = Sheet::new("Main");
    sheet.set_str("A1", "İ");
    sheet.set_str("B1", "=COUNTIF(A1:A1,\"?\")");
    assert_eq!(get(&sheet, "B1"), Some(Value::Number(1.0)));
}

#[test]
fn final_sigma_and_capital_sigma_stay_equal_per_character() {
    let mut sheet = Sheet::new("Main");
    sheet.set_str("A1", "ΟΔΟΣ");
    sheet.set_str("B1", "=COUNTIF(A1:A1,\"οδος*\")");
    sheet.set_str("B2", "=COUNTIF(A1:A1,\"ΟΔΟΣ*\")");
    assert_eq!(get(&sheet, "B1"), Some(Value::Number(1.0)));
    assert_eq!(get(&sheet, "B2"), Some(Value::Number(1.0)));
}

#[test]
fn nested_let_scopes_are_charged_to_the_text_budget() {
    // Seven doubling bindings carry about 8 MB of text. Each nested LET
    // copies the whole scope, so the scopes alone pass the 16 MiB budget
    // even though the innermost calculation reads no bound name.
    let mut sheet = Sheet::new("Main");
    sheet.set_str(
        "A1",
        "=LET(t,REPT(\"x\",32767),a,{t,t},b,{a,a},c,{b,b},d,{c,c},e,{d,d},f,{e,e},\
         g,{f,f},LET(u,1,LET(v,1,LET(w,1,0))))",
    );
    assert_eq!(get(&sheet, "A1"), Some(Value::Error(CalcError::Value)));
}

#[test]
fn small_nested_let_scopes_still_evaluate() {
    let mut sheet = Sheet::new("Main");
    sheet.set_str("A1", "=LET(t,\"abc\",LET(u,1,LET(v,2,LEN(t)+u+v)))");
    assert_eq!(get(&sheet, "A1"), Some(Value::Number(6.0)));
}

#[test]
fn an_outer_alias_keeps_its_lexical_value_under_a_shadowing_let() {
    // `u` was bound to `t` while `t` was "B1". The inner LET rebinds `t` to
    // "C1", but `u` must still name B1.
    let mut main = Sheet::new("Main");
    main.set_str(
        "A1",
        "=LET(t,\"B1\",u,t,LET(t,\"C1\",INDIRECT(LET(x,u,x))))",
    );
    main.set_str("B1", "1");
    main.set_str("C1", "2");
    let results = evaluate_workbook(&[main]);
    assert_eq!(results[0].get(&at("A1")), Some(&Value::Number(1.0)));
}

#[test]
fn exact_match_wildcard_counts_the_original_characters() {
    let mut sheet = Sheet::new("Main");
    sheet.set_str("A1", "İ");
    sheet.set_str("B1", "=MATCH(\"?\",A1:A1,0)");
    assert_eq!(get(&sheet, "B1"), Some(Value::Number(1.0)));
}

#[test]
fn a_volatile_binding_is_drawn_once_when_indirect_reads_it() {
    // The INDIRECT target and the subtraction must see the same draw.
    let mut data = Sheet::new("D");
    data.set_str("A1", "1");
    data.set_str("A2", "2");
    for formula in [
        "=LET(row,RANDBETWEEN(1,2),INDIRECT(LET(alias,row,\"D!A\"&alias))-row)",
        "=LET(row,RANDBETWEEN(1,2),INDIRECT(\"D!A\"&row)-row)",
        "=LET(row,RANDBETWEEN(1,2),addr,\"D!A\"&row,INDIRECT(addr)-row)",
    ] {
        for _ in 0..60 {
            let mut main = Sheet::new("Main");
            main.set_str("A1", formula);
            let results = evaluate_workbook(&[main, data.clone()]);
            assert_eq!(
                results[0].get(&at("A1")),
                Some(&Value::Number(0.0)),
                "{formula}"
            );
        }
    }
}
