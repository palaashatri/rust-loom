use loom_sheets_core::workbook::evaluate_workbook;
use loom_sheets_core::{CalcError, CellRef, Sheet, Value};

fn sheet(name: &str, cells: &[(&str, &str)]) -> Sheet {
    let mut sheet = Sheet::new(name);
    for (cell, raw) in cells {
        sheet.set_raw(CellRef::parse(cell).unwrap(), *raw);
    }
    sheet
}

fn cross_sheet(formula: &str) -> Value {
    let main = sheet("S", &[("A1", formula)]);
    let data = sheet("D", &[("A5", "42"), ("B1", "1"), ("B2", "2")]);
    evaluate_workbook(&[main, data])[0][&CellRef::parse("A1").unwrap()].clone()
}

#[test]
fn foreign_ranges_keep_their_shape() {
    for (formula, want) in [
        ("=INDEX(D!A1:A10,5)", 42.0),
        ("=MATCH(42,D!A1:A10,0)", 5.0),
        ("=COUNTBLANK(D!A1:A10)", 9.0),
        ("=COUNTBLANK(D!C1:C4)", 4.0),
        ("=COUNTIF(D!C1:C4,\"\")", 4.0),
        ("=SUMIF(D!A1:A10,\">0\",D!B1:B10)", 0.0),
        ("=SUMPRODUCT(D!A1:A10,D!A1:A10)", 1764.0),
    ] {
        assert_eq!(cross_sheet(formula), Value::Number(want), "{formula}");
    }
    assert_eq!(
        cross_sheet("=VLOOKUP(1,D!C1:D4,1,FALSE)"),
        Value::Error(CalcError::NA)
    );
}

#[test]
fn a_missing_sheet_only_fails_the_branch_that_reads_it() {
    assert_eq!(
        cross_sheet("=IFERROR(SUM(Missing!A1:A2),9)"),
        Value::Number(9.0)
    );
    assert_eq!(
        cross_sheet("=IF(FALSE,SUM(Missing!A1:A2),8)"),
        Value::Number(8.0)
    );
    assert_eq!(
        cross_sheet("=SUM(Missing!A1:A2)"),
        Value::Error(CalcError::Ref)
    );
}
