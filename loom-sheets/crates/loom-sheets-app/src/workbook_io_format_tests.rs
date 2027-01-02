use super::*;

#[test]
fn tsv_and_xlsm_files_open_and_macros_are_reported() {
    use loom_sheets_core::{CellRef, XlsxImportWarning};
    let dir = std::env::temp_dir().join(format!("loom-sheets-formats-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");

    // A comma inside a cell must not turn the tab-separated file into CSV.
    let tsv = dir.join("cities.tsv");
    std::fs::write(&tsv, "\u{feff}Paris, France\t2\n").expect("write tsv");
    let loaded = load_workbook_with_report(&tsv).expect("open tsv");
    let sheet = &loaded.workbook.sheets[0];
    assert_eq!(sheet.raw(CellRef { row: 0, col: 0 }), Some("Paris, France"));
    assert_eq!(sheet.raw(CellRef { row: 0, col: 1 }), Some("2"));

    let xlsm = dir.join("book.XLSM");
    let bytes = loom_sheets_core::export_xlsx_sheets(&loaded.workbook.sheets).expect("xlsx");
    let mut package = PackageArchive::from_bytes(&bytes).expect("zip");
    package
        .add("xl/vbaProject.bin", vec![1])
        .expect("add macros");
    let bytes = package.to_bytes().expect("zip");
    std::fs::write(&xlsm, bytes).expect("write xlsm");
    let loaded = load_workbook_with_report(&xlsm).expect("open xlsm");
    assert!(loaded.warnings.contains(&XlsxImportWarning::Macros));

    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn a_tsv_wider_than_the_grid_is_refused_not_cut() {
    let path = std::env::temp_dir().join(format!("loom-sheets-wide-{}.tsv", std::process::id()));
    std::fs::write(&path, "x\t".repeat(16_385)).expect("write tsv");
    let error = load_workbook(&path).expect_err("too wide");
    std::fs::remove_file(&path).ok();
    assert!(error.contains("16384 columns"), "{error}");
}
