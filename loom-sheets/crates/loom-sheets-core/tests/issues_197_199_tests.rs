use loom_sheets_core::input_parse::parse_user_input;
use loom_sheets_core::workbook::evaluate_workbook;
use loom_sheets_core::{evaluate, CellRef, Sheet, Value};

fn at(cell: &str) -> CellRef {
    CellRef::parse(cell).unwrap()
}

fn sheet(name: &str, cells: &[(&str, &str)]) -> Sheet {
    let mut sheet = Sheet::new(name);
    for (cell, raw) in cells {
        sheet.set_raw(at(cell), *raw);
    }
    sheet
}

#[test]
fn let_bindings_are_evaluated_once_around_indirect() {
    let cells = [
        ("A1", "B1"),
        ("B1", "5"),
        ("C1", "=LET(r,RAND(),x,INDIRECT(A1),r-r+x)"),
        ("C2", "=LET(a,\"B1\",x,INDIRECT(a),x)"),
    ];
    let values = evaluate(&sheet("S", &cells));
    assert_eq!(values[&at("C1")], Value::Number(5.0));
    assert_eq!(values[&at("C2")], Value::Number(5.0));
}

#[test]
fn array_constants_and_broadcasts_spill() {
    let cells = [
        ("A1", "1"),
        ("A2", "2"),
        ("B1", "=A1:A2*2"),
        ("D1", "={1,2}"),
    ];
    let values = evaluate_workbook(&[sheet("S", &cells)]);
    assert_eq!(values[0][&at("B2")], Value::Number(4.0));
    assert_eq!(values[0][&at("E1")], Value::Number(2.0));
    let blocked = [("A2", " "), ("A1", "={1;2}")];
    let values = evaluate_workbook(&[sheet("S", &blocked)]);
    assert_eq!(
        values[0][&at("A1")],
        Value::Error(loom_sheets_core::CalcError::Spill)
    );
}

#[test]
fn typed_input_rejects_malformed_numbers_dates_and_times() {
    for text in [
        "(-$5)",
        "($-5)",
        "$1,2",
        "$12,34,5",
        "2026-02-31",
        "04/31/2026",
        "1 -1/2",
        "-1 -1/2",
        "1e3 1/2",
        "+14:+30",
        "2026-+01-+02",
    ] {
        assert_eq!(parse_user_input(text).raw, text);
    }
    assert_eq!(parse_user_input("-0 1/2").raw, "-0.5");
    assert_eq!(parse_user_input("$1,234.50").raw, "1234.5");
    assert_eq!(parse_user_input("$1.5e2").decimal_places, Some(1));
    assert_eq!(parse_user_input("1900-02-29").raw, "60");
}

#[test]
fn review_findings_on_typed_input_stay_fixed() {
    use loom_sheets_core::input_parse::parse_user_input;
    assert_eq!(parse_user_input("+1 1/2").raw, "1.5");
}
