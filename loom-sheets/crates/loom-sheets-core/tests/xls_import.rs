//! `.xls` import against a workbook written by LibreOffice.

use loom_sheets_core::{import_xls_sheets, CellRef, XlsxImportWarning};

#[test]
fn an_xls_workbook_keeps_its_values_and_text() {
    let imported = import_xls_sheets(include_bytes!("fixtures/basic.xls")).expect("import");
    let names: Vec<_> = imported.sheets.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, ["Data", "Other"]);
    assert_eq!(imported.warnings, [XlsxImportWarning::XlsValuesOnly]);

    let data = &imported.sheets[0];
    let cell = |name: &str| CellRef::parse(name).unwrap();
    assert_eq!(data.raw(cell("A2")), Some("=not a formula"));
    assert!(!data.cells.get(&cell("A2")).unwrap().is_formula());
    assert_eq!(data.raw(cell("A3")), Some("007"));
    // Formula cells hold the result that was saved.
    assert_eq!(data.raw(cell("C2")), Some("5"));
    assert_eq!(data.raw(cell("C3")), Some("9"));
    assert_eq!(imported.sheets[1].raw(cell("A1")), Some("3"));
}

#[test]
fn a_file_that_is_not_xls_is_refused() {
    assert!(import_xls_sheets(b"not a workbook").is_err());
}
