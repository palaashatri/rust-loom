//! #198: over-budget foreign ranges, repeated whole-column aggregates, and a
//! formula that is a plain range spilling as in Excel 365.

use loom_sheets_core::{workbook::evaluate_workbook, CalcError, CellRef, Sheet, Value};

fn at(cell: &str) -> CellRef {
    CellRef::parse(cell).unwrap()
}

fn sheet(name: &str, cells: &[(&str, &str)]) -> Sheet {
    let mut sheet = Sheet::new(name);
    for (cell, raw) in cells {
        sheet.set_str(cell, raw);
    }
    sheet
}

#[test]
fn over_budget_foreign_ranges_keep_their_full_shape_for_blank_counting() {
    let data = sheet("Data", &[("A1", "5"), ("A3", "x")]);
    let main = sheet(
        "Main",
        &[
            ("A1", "=COUNTBLANK(Data!A1:A1048576)"),
            ("A2", "=COUNTIF(Data!A1:A1048576,\"\")"),
            ("A3", "=COUNTBLANK(Data!A1:B1048576)+SUM(Data!A1:A1048576)"),
            ("A4", "=SUMIF(Data!A1:A1048576,\">1\")"),
        ],
    );
    let values = evaluate_workbook(&[main, data]).remove(0);
    for (cell, expected) in [
        ("A1", 1_048_574.0),
        ("A2", 1_048_574.0),
        ("A3", 2_097_150.0 + 5.0),
        ("A4", 5.0),
    ] {
        assert_eq!(values[&at(cell)], Value::Number(expected), "{cell}");
    }
}

#[test]
fn an_over_budget_reference_can_be_handled_by_if_and_iferror() {
    // Far-apart cells: too large for a consumer that needs the shape.
    let data = sheet("Data", &[("A1", "1"), ("XFD1048576", "2")]);
    let huge = "Data!A1:XFD1048576";
    let main = sheet(
        "Main",
        &[
            ("A1", &format!("=IFERROR(INDEX({huge},1,1),7)")),
            ("A2", &format!("=IF(1>0,3,INDEX({huge},1,1))")),
            ("A3", &format!("=SUM(IFERROR(INDEX({huge},1,1),4),1)")),
            ("A4", &format!("=INDEX({huge},1,1)")),
            // Nothing may count the failed reference as a value.
            ("A5", &format!("=COUNTA(INDEX({huge},1,1)&\"\")")),
        ],
    );
    let values = evaluate_workbook(&[main, data]).remove(0);
    assert_eq!(values[&at("A1")], Value::Number(7.0));
    assert_eq!(values[&at("A2")], Value::Number(3.0));
    assert_eq!(values[&at("A3")], Value::Number(5.0));
    assert_eq!(values[&at("A4")], Value::Error(CalcError::Num));
    assert_eq!(values[&at("A5")], Value::Error(CalcError::Num));
}

#[test]
fn many_whole_column_sums_share_one_read() {
    let mut data = Sheet::new("Data");
    for row in 0..5_000 {
        data.set_raw(CellRef { row, col: 0 }, "1");
    }
    let mut main = Sheet::new("Main");
    for row in 0..500 {
        main.set_raw(CellRef { row, col: 0 }, "=SUM(Data!A1:A1048576)");
    }
    let values = evaluate_workbook(&[main, data]).remove(0);
    // Without the memo the later ones ran out of the evaluation budget.
    for row in 0..500 {
        assert_eq!(values[&CellRef { row, col: 0 }], Value::Number(5_000.0));
    }
}

#[test]
fn a_plain_range_spills_like_excel_and_never_overwrites() {
    let data = sheet("Data", &[("A1", "1"), ("A3", "3")]);
    let main = sheet(
        "Main",
        &[
            ("A1", "10"),
            ("A2", "20"),
            ("C1", "=A1:A3"),
            ("E1", "=Data!A1:A3"),
            ("G1", "=A1:A2"),
            ("G2", "keep"),
            ("H5", "=H6:H8"),
        ],
    );
    let values = evaluate_workbook(&[main.clone(), data]).remove(0);
    for (cell, expected) in [("C2", 20.0), ("C3", 0.0), ("E2", 0.0), ("E3", 3.0)] {
        assert_eq!(values[&at(cell)], Value::Number(expected), "{cell}");
    }
    assert_eq!(values[&at("G1")], Value::Error(CalcError::Spill));
    assert_eq!(values[&at("G2")], Value::Text("keep".into()));
    assert_eq!(values[&at("H5")], Value::Error(CalcError::Circular));
    assert_eq!(main.raw(at("G2")), Some("keep"));
}
