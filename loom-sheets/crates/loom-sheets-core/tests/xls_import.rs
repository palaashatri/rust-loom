//! `.xls` import against a workbook written by LibreOffice.

use loom_sheets_core::{import_xls_sheets, CellRef, XlsxImportWarning};

#[test]
fn an_xls_workbook_keeps_its_values_text_and_formulas() {
    let imported = import_xls_sheets(include_bytes!("fixtures/basic.xls")).expect("import");
    let names: Vec<_> = imported.sheets.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, ["Data", "Other"]);
    assert_eq!(imported.warnings, [XlsxImportWarning::XlsUnreadContent]);

    let data = &imported.sheets[0];
    let cell = |name: &str| CellRef::parse(name).unwrap();
    assert_eq!(data.raw(cell("A2")), Some("=not a formula"));
    assert!(!data.cells.get(&cell("A2")).unwrap().is_formula());
    assert_eq!(data.raw(cell("A3")), Some("007"));
    assert_eq!(data.raw(cell("C2")), Some("=SUM(B1:B2)"));
    assert_eq!(imported.sheets[1].raw(cell("A1")), Some("=Data!B1+1"));
}

#[test]
fn references_are_read_and_a_formula_using_a_name_keeps_its_result() {
    let imported = import_xls_sheets(include_bytes!("fixtures/rich.xls")).expect("import");
    let main = &imported.sheets[0];
    let raw = |name: &str| main.raw(CellRef::parse(name).unwrap()).unwrap().to_string();
    assert_eq!(raw("C8"), "=$A$1+A8");
    assert_eq!(raw("D8"), "=SUM(A$1:A8)");
    assert_eq!(raw("A9"), "=IF(A1>0,\"yes\",\"no\")");
    assert_eq!(raw("A10"), "=SUM('My Data'!A1:A2)");
    assert_eq!(raw("D10"), "=VLOOKUP(2,A1:B8,2,0)");
    // Defined names are not imported, so this one keeps what was saved.
    assert_eq!(raw("C10"), "6");
    assert!(imported
        .warnings
        .contains(&XlsxImportWarning::XlsFormulasAsValues));
}

#[test]
fn a_file_that_is_not_xls_is_refused() {
    assert!(import_xls_sheets(b"not a workbook").is_err());
}
