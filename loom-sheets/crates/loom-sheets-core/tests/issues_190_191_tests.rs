use loom_sheets_core::{evaluate, CalcError, CellRef, Sheet, Value};

fn eval(cells: &[(&str, &str)], at: &str) -> Value {
    let mut sheet = Sheet::new("S");
    for (cell, raw) in cells {
        sheet.set_raw(CellRef::parse(cell).unwrap(), *raw);
    }
    evaluate(&sheet)[&CellRef::parse(at).unwrap()].clone()
}

fn one(formula: &str) -> Value {
    eval(&[("Z1", formula)], "Z1")
}

fn text(s: &str) -> Value {
    Value::Text(s.into())
}

#[test]
fn hostile_formulas_return_errors_quickly() {
    let split = "=ROWS(TEXTSPLIT(REPT(\"a,\",9000)&REPT(\";\",9000),\",\",\";\"))";
    assert_eq!(one(split), Value::Error(CalcError::Value));
    let pad = "=ROWS(EXPAND(1,500,500,REPT(\"a\",32767)))";
    assert_eq!(one(pad), Value::Error(CalcError::Value));
    assert_eq!(
        one("=DDB(100,10,1E+12,1E+12)"),
        Value::Error(CalcError::Num)
    );
    let stars = "=COUNTIF(A1,REPT(\"*a\",60)&\"b\")";
    let a = "a".repeat(2000);
    assert_eq!(eval(&[("A1", &a), ("Z1", stars)], "Z1"), Value::Number(0.0));
    assert_eq!(one("=REPLACE(\"hello\",2,1E+30,\"x\")"), text("hx"));
}

#[test]
fn wildcards_still_match() {
    assert_eq!(one("=SEARCH(\"b*d\",\"abcd\")"), Value::Number(2.0));
    assert_eq!(one("=SEARCH(\"~*\",\"a*b\")"), Value::Number(2.0));
    let cells = [("A1", "abcXdef"), ("Z1", "=COUNTIF(A1,\"a?c*f\")")];
    assert_eq!(eval(&cells, "Z1"), Value::Number(1.0));
}

#[test]
fn averageif_ignores_blank_and_text_matches() {
    let cells = [
        ("A1", "10"),
        ("A2", "20"),
        ("B1", "=AVERAGEIF(A:A,\"<>foo\")"),
    ];
    assert_eq!(eval(&cells, "B1"), Value::Number(15.0));
}

#[test]
fn text_functions_pass_errors_through() {
    assert_eq!(one("=LEFT(\"abc\",1/0)"), Value::Error(CalcError::DivZero));
    assert_eq!(one("=MID(\"abc\",1/0,1)"), Value::Error(CalcError::DivZero));
    assert_eq!(one("=RIGHT(\"abc\",\"2\")"), text("bc"));
}

#[test]
fn parity_of_huge_numbers() {
    assert_eq!(one("=ISEVEN(1E+20)"), Value::Bool(true));
    assert_eq!(one("=ISODD(1E+20)"), Value::Bool(false));
}

#[test]
fn unique_is_typed_and_ignores_case() {
    assert_eq!(one("=ROWS(UNIQUE({1;\"1\"}))"), Value::Number(2.0));
    assert_eq!(one("=ROWS(UNIQUE({\"a\";\"A\"}))"), Value::Number(1.0));
}

#[test]
fn unary_plus_and_let_array_names() {
    assert_eq!(one("=+1+2"), Value::Number(3.0));
    assert_eq!(one("=1*+2"), Value::Number(2.0));
    assert_eq!(one("=LET(x,5,SUM({1,2})+x)"), Value::Number(8.0));
}

#[test]
fn accented_sheet_names_are_case_insensitive() {
    let mut main = Sheet::new("Main");
    main.set_raw(CellRef::parse("A1").unwrap(), "=DONNÉES!A1");
    let mut data = Sheet::new("Données");
    data.set_raw(CellRef::parse("A1").unwrap(), "7");
    let values = loom_sheets_core::workbook::evaluate_workbook(&[main, data]);
    assert_eq!(
        values[0][&CellRef::parse("A1").unwrap()],
        Value::Number(7.0)
    );
}

#[test]
fn indirect_in_lazy_branches() {
    let own = [("A1", "=IFNA(1,INDIRECT(\"A1\"))")];
    assert_eq!(eval(&own, "A1"), Value::Number(1.0));
    let taken = [("A1", "=IFNA(NA(),INDIRECT(\"B1\"))"), ("B1", "=2+3")];
    assert_eq!(eval(&taken, "A1"), Value::Number(5.0));
}

/// A 32 KB text copied into ~1,000 output cells is about 32 MB of text.
/// The dynamic-array producers must refuse it instead of copying it all.
#[test]
fn repeated_long_text_in_dynamic_arrays_is_capped() {
    let picks = vec!["1"; 1000].join(",");
    let choose = format!("=ROWS(CHOOSEROWS(REPT(\"a\",32767),{picks}))");
    assert_eq!(one(&choose), Value::Error(CalcError::Value));
    let long = "a".repeat(32767);
    let refs = vec!["A1"; 2000].join(",");
    let vstack = format!("=ROWS(VSTACK({refs}))");
    assert_eq!(
        eval(&[("A1", &long), ("Z1", &vstack)], "Z1"),
        Value::Error(CalcError::Value)
    );
}

/// Ordinary long text that fits the budget still works.
#[test]
fn moderate_long_text_in_dynamic_arrays_still_works() {
    let picks = vec!["1"; 100].join(",");
    let choose = format!("=ROWS(CHOOSEROWS(REPT(\"a\",32767),{picks}))");
    assert_eq!(one(&choose), Value::Number(100.0));
    assert_eq!(
        one("=ROWS(EXPAND(REPT(\"a\",32767),500,500))"),
        Value::Number(500.0)
    );
}
