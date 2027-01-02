//! Import regressions against workbooks authored in real Microsoft Excel.
//!
//! The three fixtures under `tests/fixtures/` were written by Excel (COM
//! automation, `tests/excel/author_import_fixtures.ps1`) and contain no
//! third-party content. The tests need no Excel; they pin what the importer
//! must read from what Excel actually writes.

use crate::style::{CellAlignment, FillColor};
use crate::workbook::evaluate_workbook;
use crate::{CellRef, NumberFormat, Sheet, SheetObjectKind, Value};

use super::{import_xlsx_sheets, XlsxImport, XlsxImportWarning};

fn fixture(name: &str) -> XlsxImport {
    let path = format!("{}/tests/fixtures/{name}.xlsx", env!("CARGO_MANIFEST_DIR"));
    let bytes = std::fs::read(&path).unwrap_or_else(|error| panic!("{path}: {error}"));
    import_xlsx_sheets(&bytes).expect("Excel workbook imports")
}

fn at(a1: &str) -> CellRef {
    CellRef::parse(a1).expect("cell reference")
}

fn raw<'a>(sheet: &'a Sheet, a1: &str) -> Option<&'a str> {
    sheet.raw(at(a1))
}

fn has(import: &XlsxImport, warning: XlsxImportWarning) -> bool {
    import.warnings.contains(&warning)
}

#[test]
fn excel_values_text_and_numbers_import_exactly() {
    let import = fixture("excel_basic");
    let sheet = &import.sheets[0];
    assert_eq!(sheet.name, "Data & Q1");
    assert_eq!(raw(sheet, "A1"), Some("Item"));
    assert_eq!(raw(sheet, "A4"), Some("Caf\u{e9} \u{65e5}\u{672c}"));
    // Excel stores 0.256 as 0.25600000000000001; the user must see 0.256.
    assert_eq!(raw(sheet, "F2"), Some("0.256"));
    assert_eq!(raw(sheet, "F4"), Some("1234567.891"));
    assert_eq!(raw(sheet, "B2"), Some("1200.5"));
    assert_eq!(
        raw(sheet, "G1"),
        Some("007"),
        "text keeps its leading zeros"
    );
    assert_eq!(raw(sheet, "C2"), Some("TRUE"));
    assert_eq!(raw(sheet, "C3"), Some("FALSE"));
    // Excel stores the line break as CRLF; XML reads it as one line feed.
    assert_eq!(raw(sheet, "F3"), Some("line one\nline two"));
    assert_eq!(raw(sheet, "H1"), Some("plain bold"));
}

#[test]
fn excel_formulas_shared_fills_and_cross_sheet_references_calculate() {
    let import = fixture("excel_basic");
    // D2:D4 was filled down, which Excel stores as one shared formula.
    let sheet = &import.sheets[0];
    assert_eq!(raw(sheet, "D2"), Some("=B2*2"));
    assert_eq!(raw(sheet, "D3"), Some("=B3*2"));
    assert_eq!(raw(sheet, "D4"), Some("=B4*2"));
    let values = evaluate_workbook(&import.sheets);
    assert_eq!(values[0][&at("D3")], Value::Number(900.0));
    assert_eq!(values[0][&at("B5")], Value::Number(1650.6));
    assert_eq!(values[0][&at("E3")], Value::Text("yes".to_string()));
    assert!(matches!(values[0][&at("E1")], Value::Error(_)));
    // Cross-sheet references, including a sheet name with `&` and spaces.
    assert_eq!(raw(&import.sheets[1], "B1"), Some("='Data & Q1'!B2*2"));
    assert_eq!(values[1][&at("B1")], Value::Number(2401.0));
    assert_eq!(values[1][&at("B2")], Value::Text("Other".to_string()));
}

#[test]
fn excel_number_formats_and_dates_map_to_loom_formats() {
    let import = fixture("excel_basic");
    let sheet = &import.sheets[0];
    let currency = sheet.cell_style(at("B2"));
    assert_eq!(currency.number_format, NumberFormat::Currency);
    assert_eq!(currency.decimal_places, Some(2));
    assert_eq!(
        sheet.cell_style(at("F2")).number_format,
        NumberFormat::Percentage
    );
    assert_eq!(
        sheet.cell_style(at("F4")).number_format,
        NumberFormat::Scientific
    );
    assert_eq!(
        sheet.cell_style(at("G1")).number_format,
        NumberFormat::PlainText
    );
    // The date is a serial number with a date format; the grid shows the date.
    let date = sheet.cell_style(at("F1"));
    assert_eq!(date.number_format, NumberFormat::DateIso);
    assert_eq!(raw(sheet, "F1"), Some("45292"));
    assert_eq!(date.format_value("45292"), "2024-01-01");
    assert_eq!(
        sheet.cell_style(at("B2")).format_value("1200.5"),
        "$1,200.50"
    );
}

#[test]
fn excel_formulas_loom_now_calculates_agree_with_excels_stored_results() {
    // NA(), TEXT() and the & operator calculate in Loom like in Excel, so the
    // audit that compares Excel's stored results finds no difference. The
    // reporting path itself is covered in `import_audit` unit tests.
    let import = fixture("excel_basic");
    assert!(!has(&import, XlsxImportWarning::FormulaResultsDiffer));
}

#[test]
fn excel_hidden_sheet_row_and_column_are_reported() {
    let import = fixture("excel_basic");
    assert_eq!(import.sheets.len(), 3);
    assert_eq!(import.sheets[2].name, "Secret");
    assert!(has(&import, XlsxImportWarning::HiddenContent));
    assert!(has(&import, XlsxImportWarning::RichTextRuns));
}

#[test]
fn excel_cell_formatting_widths_heights_and_freeze_panes_import() {
    let import = fixture("excel_features");
    let sheet = &import.sheets[0];
    let header = sheet.cell_style(at("A1"));
    assert!(header.bold && header.italic && header.underline);
    assert_eq!(header.fill, FillColor::Yellow);
    assert_eq!(header.font_size, Some(21), "16 pt is 21 px");
    assert_eq!(sheet.cell_alignment(at("A1")), CellAlignment::Center);
    assert_eq!(sheet.cell_alignment(at("A2")), CellAlignment::Right);
    assert!(sheet.cell_style(at("A3")).borders.any());
    // Number formats keep their decimals: `0.000`, `#,##0` and `0%`.
    assert_eq!(sheet.cell_style(at("B1")).format_value("5"), "5.000");
    assert_eq!(sheet.cell_style(at("B2")).format_value("5"), "5");
    assert_eq!(sheet.cell_style(at("B3")).format_value("0.5"), "50%");
    // `[$EUR] #,##0.00` is not scientific notation and not dollars.
    let euro = sheet.cell_style(at("B4"));
    assert_eq!(euro.number_format, NumberFormat::Number);
    assert_eq!(euro.decimal_places, Some(2));
    // Column A is 30 characters wide and row 2 is 40 points high in Excel.
    let width = sheet.col_widths[&0];
    assert!(
        (width - 215.0).abs() < 8.0,
        "30 characters is about 215 px, got {width}"
    );
    assert!((sheet.row_heights[&1] - 40.0 / 0.75).abs() < 0.5);
    assert_eq!((sheet.freeze_rows, sheet.freeze_cols), (1, 1));
}

#[test]
fn excel_features_loom_cannot_keep_are_reported() {
    let import = fixture("excel_features");
    assert!(has(&import, XlsxImportWarning::MergedCells));
    assert!(has(&import, XlsxImportWarning::DefinedNames));
    assert!(has(&import, XlsxImportWarning::ConditionalFormatting));
    assert!(has(&import, XlsxImportWarning::DataValidation));
    assert!(has(&import, XlsxImportWarning::ArrayFormulas));
    assert!(has(&import, XlsxImportWarning::NotesAndLinks));
    assert!(has(&import, XlsxImportWarning::TablesAndFilters));
    // The euro symbol of `[$EUR] #,##0.00` cannot be shown.
    assert!(has(&import, XlsxImportWarning::UnsupportedNumberFormats));
    // Frozen panes and sizes are imported, so they are no longer "lost".
    let labels: Vec<_> = import.warnings.iter().map(|w| w.label()).collect();
    assert!(!labels.iter().any(|label| label.contains("frozen")));
    assert!(!labels.iter().any(|label| label.contains("row heights")));
}

#[test]
fn excel_defined_names_that_point_at_cells_keep_calculating() {
    let import = fixture("excel_features");
    let sheet = &import.sheets[0];
    assert_eq!(raw(sheet, "G1"), Some("=Styled!$B$1*2"));
    let values = evaluate_workbook(&import.sheets);
    assert_eq!(values[0][&at("G1")], Value::Number(10.0));
}

#[test]
fn excel_chart_picture_and_shape_import_with_their_real_sizes() {
    let import = fixture("excel_visuals");
    assert!(import.warnings.is_empty(), "{:?}", import.warnings);
    let sheet = &import.sheets[0];
    let chart = sheet.chart.as_ref().expect("chart imports");
    assert_eq!((chart.cat_col, chart.val_col), (0, 1));
    assert_eq!((chart.start_row, chart.end_row), (1, Some(3)));
    assert_eq!(chart.title, "Spend");
    let image = sheet
        .objects
        .iter()
        .find(|object| object.kind == SheetObjectKind::Image)
        .expect("picture imports");
    assert!(image
        .embedded
        .as_ref()
        .is_some_and(|bytes| bytes.starts_with(b"\x89PNG")));
    // The picture is 40 pt square (about 53 px), not the 240x112 default.
    assert_eq!((image.width, image.height), (53, 53));
    let shape = sheet
        .objects
        .iter()
        .find(|object| object.kind == SheetObjectKind::Shape)
        .expect("shape imports");
    assert_eq!(shape.label, "Note box");
    assert_eq!((shape.width, shape.height), (160, 53));
}

#[test]
fn excel_newer_functions_dynamic_arrays_and_quoted_sheet_names() {
    let import = fixture("excel_edge");
    let sheet = &import.sheets[0];
    assert_eq!(sheet.name, "It's 100%");
    // Excel writes `_xlfn.CONCAT(`; Loom knows the plain function name.
    assert_eq!(raw(sheet, "B1"), Some("=CONCAT(A1,A2)"));
    assert_eq!(raw(sheet, "B2"), Some("=TEXTJOIN(\"-\",TRUE,A1:A2)"));
    assert_eq!(raw(&import.sheets[1], "A1"), Some("='It''s 100%'!C3+1"));
    // The spilled results Excel stored next to =SEQUENCE are not imported:
    // they would block Loom's own spill.
    assert_eq!(raw(sheet, "D1"), Some("=SEQUENCE(2,2)"));
    assert_eq!(raw(sheet, "E1"), None);
    assert_eq!(raw(sheet, "E2"), None);
    let values = evaluate_workbook(&import.sheets);
    assert_eq!(values[0][&at("B1")], Value::Text("xy".to_string()));
    assert_eq!(values[0][&at("B2")], Value::Text("x-y".to_string()));
    assert_eq!(values[0][&at("B3")], Value::Text("none".to_string()));
    assert_eq!(
        values[0][&at("D1")],
        Value::Array(
            vec![
                Value::Number(1.0),
                Value::Number(2.0),
                Value::Number(3.0),
                Value::Number(4.0)
            ],
            2,
            2
        ),
        "the formula spills into D1:E2 by itself"
    );
    assert_eq!(values[1][&at("A1")], Value::Number(10.0));
    assert!(!has(&import, XlsxImportWarning::ArrayFormulas));
}

#[test]
fn excel_unrepresentable_values_and_formats_are_reported() {
    let import = fixture("excel_edge");
    // STDEV.S calculates in Loom (same result as Excel's stored value); the
    // text "=not a formula" would be read as a formula; a time of day cannot
    // be shown.
    assert!(!has(&import, XlsxImportWarning::FormulaResultsDiffer));
    assert!(!has(&import, XlsxImportWarning::TextReadAsValue));
    assert!(has(&import, XlsxImportWarning::UnsupportedNumberFormats));
    let sheet = &import.sheets[0];
    assert_eq!(
        sheet.cell_style(at("F2")).number_format,
        NumberFormat::DateIso
    );
    assert_eq!(
        sheet.cell_style(at("F2")).format_value("45292.75"),
        "2024-01-01"
    );
}

#[test]
fn excel_1904_date_system_is_reported() {
    let import = fixture("excel_1904");
    assert!(has(&import, XlsxImportWarning::Date1904System));
    assert_eq!(raw(&import.sheets[0], "A1"), Some("100"));
}

#[test]
fn a_workbook_exported_by_loom_imports_without_any_warning() {
    use crate::style::CellStyle;
    let mut first = Sheet::new("First");
    first.set_str("A1", "10");
    first.set_str("B1", "=A1*2");
    first.set_str("C1", "text with é and \"quotes\"");
    first.set_cell_style(
        at("A1"),
        CellStyle {
            bold: true,
            fill: FillColor::Green,
            number_format: NumberFormat::Currency,
            decimal_places: Some(2),
            ..CellStyle::default()
        },
    );
    first.set_col_width(0, 140.0);
    first.set_row_height(2, 36.0);
    first.freeze_panes(1, 0);
    let mut second = Sheet::new("Second");
    second.set_str("A1", "=First!B1+5");
    let bytes = super::export_xlsx_sheets(&[first.clone(), second]).unwrap();
    let import = import_xlsx_sheets(&bytes).unwrap();
    assert!(import.warnings.is_empty(), "{:?}", import.warnings);
    let back = &import.sheets[0];
    assert_eq!(raw(back, "B1"), Some("=A1*2"));
    assert_eq!(raw(back, "C1"), first.raw(at("C1")));
    assert_eq!(back.cell_style(at("A1")), first.cell_style(at("A1")));
    assert_eq!((back.freeze_rows, back.freeze_cols), (1, 0));
    assert!((back.col_widths[&0] - 140.0).abs() < 1.0);
    assert!((back.row_heights[&2] - 36.0).abs() < 1.0);
    assert_eq!(raw(&import.sheets[1], "A1"), Some("=First!B1+5"));
}

#[test]
fn prefixed_namespace_package_imports_by_local_name() {
    // #136: the same workbook with every prefix renamed (`zz:` for the
    // spreadsheet namespace, `rel:` for officeDocument relationships)
    // must import identically — resolution is by local name / namespace
    // URI, never by literal prefix.
    use loom_package::zip::PackageArchive;

    const MAIN: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
    const REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    const PREL: &str = "http://schemas.openxmlformats.org/package/2006/relationships";
    let mut archive = PackageArchive::new();
    let mut add = |path: &str, xml: String| {
        archive.add(path, xml.into_bytes()).expect("part adds");
    };
    add(
        "[Content_Types].xml",
        "<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\">\
         <Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/>\
         <Default Extension=\"xml\" ContentType=\"application/xml\"/>\
         <Override PartName=\"/xl/workbook.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml\"/>\
         <Override PartName=\"/xl/worksheets/sheet1.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml\"/>\
         </Types>"
            .to_string(),
    );
    add(
        "_rels/.rels",
        format!(
            "<rel:Relationships xmlns:rel=\"{PREL}\">\
             <rel:Relationship Id=\"rId1\" Type=\"{REL}/officeDocument\" Target=\"xl/workbook.xml\"/>\
             </rel:Relationships>"
        ),
    );
    add(
        "xl/workbook.xml",
        format!(
            "<zz:workbook xmlns:zz=\"{MAIN}\" xmlns:rel=\"{REL}\">\
             <zz:sheets><zz:sheet name=\"Data\" sheetId=\"1\" rel:id=\"rId1\"/></zz:sheets>\
             </zz:workbook>"
        ),
    );
    add(
        "xl/_rels/workbook.xml.rels",
        format!(
            "<rel:Relationships xmlns:rel=\"{PREL}\">\
             <rel:Relationship Id=\"rId1\" Type=\"{REL}/worksheet\" Target=\"worksheets/sheet1.xml\"/>\
             </rel:Relationships>"
        ),
    );
    add(
        "xl/worksheets/sheet1.xml",
        format!(
            "<zz:worksheet xmlns:zz=\"{MAIN}\"><zz:sheetData>\
             <zz:row r=\"1\">\
             <zz:c r=\"A1\" t=\"inlineStr\"><zz:is><zz:t>hello</zz:t></zz:is></zz:c>\
             <zz:c r=\"B1\"><zz:v>42</zz:v></zz:c>\
             <zz:c r=\"C1\"><zz:f>1+2</zz:f><zz:v>3</zz:v></zz:c>\
             </zz:row></zz:sheetData></zz:worksheet>"
        ),
    );
    let bytes = archive.to_bytes().expect("package serializes");
    let import = import_xlsx_sheets(&bytes).expect("prefixed package imports");
    assert_eq!(import.sheets.len(), 1);
    let sheet = &import.sheets[0];
    assert_eq!(sheet.name, "Data");
    assert_eq!(raw(sheet, "A1"), Some("hello"));
    assert_eq!(raw(sheet, "B1"), Some("42"));
    assert_eq!(raw(sheet, "C1"), Some("=1+2"));
}

#[test]
fn a_vba_project_is_reported_by_its_workbook_relationship() {
    // The project part may carry any name: the workbook's vbaProject
    // relationship is what marks the macros, not the file name.
    use loom_package::zip::PackageArchive;

    let mut first = Sheet::new("First");
    first.set_str("A1", "1");
    let bytes = super::export_xlsx_sheets(&[first]).unwrap();
    let mut archive = PackageArchive::from_bytes(&bytes).expect("zip");
    let rels_path = "xl/_rels/workbook.xml.rels";
    let rels = String::from_utf8(archive.get(rels_path).expect("rels").to_vec()).unwrap();
    let rels = rels.replace(
        "</Relationships>",
        "<Relationship Id=\"rIdVba\" Type=\"http://schemas.microsoft.com/office/2006/relationships/vbaProject\" Target=\"macros/code.bin\"/></Relationships>",
    );
    archive
        .replace(rels_path, rels.into_bytes())
        .expect("rels replace");
    archive
        .add("xl/macros/code.bin", b"not a real project".to_vec())
        .expect("project adds");
    let bytes = archive.to_bytes().expect("zip out");

    let import = import_xlsx_sheets(&bytes).expect("workbook with macros imports");
    assert!(has(&import, XlsxImportWarning::Macros));
}

#[test]
fn spill_children_stay_suppressed_after_the_cumulative_budget_is_spent() {
    // Each spill claim fits the evaluator's dense limit on its own, but the
    // two together exceed it. The second claim is not materialised, yet its
    // stored child values must still not be imported as literals.
    use loom_package::zip::PackageArchive;

    let mut first = Sheet::new("First");
    first.set_str("A1", "1");
    let bytes = super::export_xlsx_sheets(&[first]).unwrap();
    let mut archive = PackageArchive::from_bytes(&bytes).expect("zip");
    let sheet_path = "xl/worksheets/sheet1.xml";
    assert!(archive.get(sheet_path).is_some(), "sheet part");
    let sheet_xml =
        "<worksheet xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\">\
        <sheetData>\
        <row r=\"1\"><c r=\"A1\"><f t=\"array\" ref=\"A1:Z8000\">SEQUENCE(8000,26)</f><v>1</v></c>\
        <c r=\"AB1\"><f t=\"array\" ref=\"AB1:BA8000\">SEQUENCE(8000,26)</f><v>1</v></c></row>\
        <row r=\"2\"><c r=\"A2\"><v>7</v></c><c r=\"AB2\"><v>5</v></c></row>\
        </sheetData></worksheet>";
    archive
        .replace(sheet_path, sheet_xml.as_bytes().to_vec())
        .expect("sheet replace");
    let bytes = archive.to_bytes().expect("zip out");

    let import = import_xlsx_sheets(&bytes).expect("workbook imports");
    let sheet = &import.sheets[0];
    assert_eq!(
        raw(sheet, "A2"),
        None,
        "the first claim's child is suppressed"
    );
    assert_eq!(
        raw(sheet, "AB2"),
        None,
        "the over-budget claim's child is suppressed too"
    );
    assert!(has(&import, XlsxImportWarning::ArrayFormulas));
}

/// Imports a one-sheet workbook whose worksheet part is replaced by `sheet_xml`.
#[cfg(test)]
fn import_with_sheet_xml(sheet_xml: &str) -> XlsxImport {
    use loom_package::zip::PackageArchive;

    let mut first = Sheet::new("First");
    first.set_str("A1", "1");
    let bytes = super::export_xlsx_sheets(&[first]).unwrap();
    let mut archive = PackageArchive::from_bytes(&bytes).expect("zip");
    archive
        .replace("xl/worksheets/sheet1.xml", sheet_xml.as_bytes().to_vec())
        .expect("sheet replace");
    let bytes = archive.to_bytes().expect("zip out");
    import_xlsx_sheets(&bytes).expect("workbook imports")
}

#[test]
fn full_grid_array_formula_is_bounded_and_warned() {
    // A 1 KB file claiming all 17 billion cells must not be expanded.
    let import = import_with_sheet_xml(
        "<worksheet xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\">\
        <sheetData><row r=\"1\">\
        <c r=\"A1\"><f t=\"array\" ref=\"A1:XFD1048576\">SEQUENCE(1048576,16384)</f><v>1</v></c>\
        </row><row r=\"2\"><c r=\"A2\"><v>9</v></c></row></sheetData></worksheet>",
    );
    let sheet = &import.sheets[0];
    assert!(has(&import, XlsxImportWarning::ArrayFormulas));
    assert_eq!(
        raw(sheet, "A2"),
        None,
        "over-budget children are not imported"
    );
    assert!(
        sheet.cells.len() < 100,
        "no spill expansion: {} cells",
        sheet.cells.len()
    );
}

#[test]
fn every_dynamic_array_function_suppresses_its_spilled_children() {
    for function in crate::functions::ARRAY_RESULT_FUNCTIONS {
        let import = import_with_sheet_xml(&format!(
            "<worksheet xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\">\
            <sheetData><row r=\"1\">\
            <c r=\"A1\"><f t=\"array\" ref=\"A1:B2\">{function}(1)</f><v>1</v></c>\
            <c r=\"B1\"><v>2</v></c></row>\
            <row r=\"2\"><c r=\"A2\"><v>3</v></c><c r=\"B2\"><v>4</v></c></row>\
            </sheetData></worksheet>"
        ));
        let sheet = &import.sheets[0];
        assert_eq!(
            raw(sheet, "B1"),
            None,
            "{function} child B1 leaked as a value"
        );
        assert_eq!(
            raw(sheet, "A2"),
            None,
            "{function} child A2 leaked as a value"
        );
        assert_eq!(
            raw(sheet, "B2"),
            None,
            "{function} child B2 leaked as a value"
        );
    }
}

#[test]
fn cell_without_a_reference_gets_a_sequential_coordinate() {
    let import = import_with_sheet_xml(
        "<worksheet xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\">\
        <sheetData><row r=\"1\"><c><v>5</v></c><c><v>6</v></c></row></sheetData></worksheet>",
    );
    let sheet = &import.sheets[0];
    assert_eq!(raw(sheet, "A1"), Some("5"));
    assert_eq!(raw(sheet, "B1"), Some("6"));
}

#[test]
fn extension_elements_with_spreadsheet_local_names_are_not_cells() {
    // x14 extension markup reuses the local names `c` and `pane`; it must
    // not create cells or freeze panes.
    let import = import_with_sheet_xml(
        "<worksheet xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\" \
        xmlns:x14=\"http://schemas.microsoft.com/office/spreadsheetml/2009/9/main\">\
        <sheetData><row r=\"1\"><c r=\"A1\"><v>5</v></c></row>\
        <extLst><ext uri=\"{X}\"><x14:extra><x14:c r=\"Z9\"><x14:v>99</x14:v></x14:c></x14:extra></ext></extLst>\
        </sheetData></worksheet>",
    );
    let sheet = &import.sheets[0];
    assert_eq!(raw(sheet, "A1"), Some("5"));
    assert_eq!(raw(sheet, "Z9"), None, "extension <c> is not a cell");
}

#[test]
fn commented_out_markup_is_not_read_as_cells() {
    // #199: a comment that contains a complete cell must not create it.
    let import = import_with_sheet_xml(
        "<worksheet xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\">\
        <sheetData><!-- <row r=\"5\"><c r=\"Z9\"><v>1</v></c></row> -->\
        <row r=\"1\"><c r=\"A1\"><v>5</v></c></row></sheetData></worksheet>",
    );
    let sheet = &import.sheets[0];
    assert_eq!(raw(sheet, "A1"), Some("5"));
    assert_eq!(raw(sheet, "Z9"), None, "a commented-out cell is not a cell");
}

#[test]
fn inline_string_ignores_foreign_text_children() {
    // #199: text in a foreign element inside a spreadsheet <t> is not cell text.
    let import = import_with_sheet_xml(
        "<worksheet xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\">\
        <sheetData><row r=\"1\"><c r=\"A1\" t=\"inlineStr\"><is>\
        <t>good<x:ext xmlns:x=\"urn:example:ext\">BAD</x:ext></t></is></c></row>\
        </sheetData></worksheet>",
    );
    let sheet = &import.sheets[0];
    assert_eq!(raw(sheet, "A1"), Some("good"));
}

#[test]
fn inline_string_ignores_foreign_namespace_runs() {
    // #199: a foreign <t> next to the spreadsheet <t> is not the cell text.
    let import = import_with_sheet_xml(
        "<worksheet xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\">\
        <sheetData><row r=\"1\"><c r=\"A1\" t=\"inlineStr\"><is>\
        <x:t xmlns:x=\"urn:example:ext\">BAD</x:t><t>good</t></is></c></row>\
        </sheetData></worksheet>",
    );
    let sheet = &import.sheets[0];
    assert_eq!(raw(sheet, "A1"), Some("good"));
}

#[test]
fn iso_date_cells_import_as_date_serials() {
    // #199: t="d" is an ISO 8601 date, not text.
    let import = import_with_sheet_xml(
        "<worksheet xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\">\
        <sheetData><row r=\"1\"><c r=\"A1\" t=\"d\"><v>2026-01-02T00:00:00</v></c>\
        <c r=\"B1\" t=\"d\"><v>2026-02-31</v></c></row></sheetData></worksheet>",
    );
    let sheet = &import.sheets[0];
    assert_eq!(
        raw(sheet, "A1"),
        Some("46024"),
        "2026-01-02 is serial 46024"
    );
    assert_eq!(
        raw(sheet, "B1"),
        Some("2026-02-31"),
        "an impossible ISO date stays text"
    );
}

#[test]
fn columns_past_the_last_grid_column_are_neither_sized_nor_hidden() {
    let import = import_with_sheet_xml(
        "<worksheet xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\">\
        <cols><col min=\"16385\" max=\"16390\" width=\"12\" customWidth=\"1\"/>\
        <col min=\"16384\" max=\"16400\" hidden=\"1\"/></cols>\
        <sheetData><row r=\"1\"><c r=\"A1\"><v>1</v></c></row></sheetData></worksheet>",
    );
    let sheet = &import.sheets[0];
    let last = crate::MAX_COLUMNS - 1;
    let widths_past_grid: Vec<u32> = sheet
        .col_widths
        .keys()
        .copied()
        .filter(|col| *col > last)
        .collect();
    assert!(
        widths_past_grid.is_empty(),
        "widths stored past the grid: {widths_past_grid:?}"
    );
    assert_eq!(
        sheet.hidden_cols.iter().copied().collect::<Vec<_>>(),
        vec![last],
        "hidden range must clamp to the last grid column"
    );
}

#[test]
fn cells_without_a_usable_position_are_reported_not_silently_dropped() {
    let import = import_with_sheet_xml(
        "<worksheet xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\">\
        <sheetData><row r=\"1\"><c r=\"A1\"><v>1</v></c><c r=\"XFE1\"><v>2</v></c>\
        <c r=\"B1\"><v>3</v></c></row>\
        <row r=\"2\"><c r=\"XFD2\"><v>4</v></c><c><v>5</v></c></row></sheetData></worksheet>",
    );
    let sheet = &import.sheets[0];
    assert_eq!(raw(sheet, "A1"), Some("1"));
    assert_eq!(raw(sheet, "B1"), Some("3"));
    assert!(
        has(&import, XlsxImportWarning::UnplacedCells),
        "dropped cells must be reported: {:?}",
        import.warnings
    );
}

#[test]
fn shape_label_keeps_every_paragraph_and_run() {
    use loom_package::zip::PackageArchive;

    let mut first = Sheet::new("First");
    first.set_str("A1", "1");
    let bytes = super::export_xlsx_sheets(&[first]).unwrap();
    let mut archive = PackageArchive::from_bytes(&bytes).expect("zip");
    archive
        .replace(
            "xl/worksheets/sheet1.xml",
            b"<worksheet xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\" \
            xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\">\
            <sheetData><row r=\"1\"><c r=\"A1\"><v>1</v></c></row></sheetData>\
            <drawing r:id=\"rId1\"/></worksheet>"
                .to_vec(),
        )
        .expect("sheet replace");
    archive
        .add(
            "xl/worksheets/_rels/sheet1.xml.rels",
            b"<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\
            <Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/drawing\" \
            Target=\"../drawings/drawing1.xml\"/></Relationships>"
                .to_vec(),
        )
        .expect("sheet rels");
    archive
        .add(
            "xl/drawings/drawing1.xml",
            b"<xdr:wsDr xmlns:xdr=\"http://schemas.openxmlformats.org/drawingml/2006/spreadsheetDrawing\" \
            xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\">\
            <xdr:twoCellAnchor><xdr:from><xdr:col>1</xdr:col><xdr:row>1</xdr:row></xdr:from>\
            <xdr:to><xdr:col>3</xdr:col><xdr:row>4</xdr:row></xdr:to>\
            <xdr:sp><xdr:txBody><a:bodyPr/>\
            <a:p><a:r><a:t>First</a:t></a:r><a:r><a:t> run</a:t></a:r></a:p>\
            <a:p><a:r><a:t>Second</a:t></a:r></a:p>\
            </xdr:txBody></xdr:sp></xdr:twoCellAnchor></xdr:wsDr>"
                .to_vec(),
        )
        .expect("drawing");
    let bytes = archive.to_bytes().expect("zip out");
    let import = super::import_xlsx_sheets(&bytes).expect("workbook imports");
    let labels: Vec<&str> = import.sheets[0]
        .objects
        .iter()
        .map(|object| object.label.as_str())
        .collect();
    assert_eq!(labels, vec!["First run\nSecond"]);
}

#[test]
fn plain_range_formulas_keep_their_excel_meaning() {
    // A dynamic `=C1:C2` round-trips as a spill. An ordinary `=C1:C3` in row 2
    // is Excel's implicit intersection, not a spill.
    let imported = import_with_sheet_xml(
        "<worksheet xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\">\
         <sheetData><row r=\"1\"><c r=\"A1\"><f t=\"array\" ref=\"A1:A2\">C1:C2</f><v>5</v></c>\
         <c r=\"C1\"><v>5</v></c></row>\
         <row r=\"2\"><c r=\"A2\"><v>6</v></c><c r=\"B2\"><f>C1:C3</f><v>6</v></c>\
         <c r=\"C2\"><v>6</v></c></row></sheetData></worksheet>",
    );
    let sheet = &imported.sheets[0];
    assert_eq!(raw(sheet, "A1"), Some("=C1:C2"));
    assert_eq!(raw(sheet, "A2"), None);
    assert_eq!(raw(sheet, "B2"), Some("=C2"));
    assert!(imported.warnings.is_empty(), "{:?}", imported.warnings);
}
