use loom_package::zip::PackageArchive;
use loom_sheets_core::{
    evaluate, export_xlsx_sheets, from_csv, import_xlsx_sheets, parse_literal, to_csv, CellRef,
    Sheet, Value,
};

#[test]
fn non_finite_strings_stay_text_in_parse_literal_and_sum() {
    for raw in [
        "Nan",
        "NaN",
        "nan",
        "inf",
        "-inf",
        "Infinity",
        "-Infinity",
        "1e400",
    ] {
        assert_eq!(
            parse_literal(raw),
            Value::Text(raw.to_string()),
            "expected {raw:?} to remain text"
        );
    }

    let mut sheet = Sheet::new("Names");
    sheet.set_str("A1", "Nan");
    sheet.set_str("A2", "Infinity");
    sheet.set_str("A3", "10");
    sheet.set_str("A4", "20");
    sheet.set_str("A5", "=SUM(A1:A4)");
    let vals = evaluate(&sheet);
    assert_eq!(
        vals.get(&CellRef::parse("A1").unwrap()),
        Some(&Value::Text("Nan".into()))
    );
    assert_eq!(
        vals.get(&CellRef::parse("A5").unwrap()),
        Some(&Value::Number(30.0))
    );
}

#[test]
fn csv_round_trip_preserves_nan_and_infinity_as_text() {
    let csv = "Name,Note\nNan,inf\nInfinity,1e400\n";
    let sheet = from_csv("S", csv);
    let out = to_csv(&sheet);
    assert!(out.contains("Nan,inf"), "got:\n{out}");
    assert!(out.contains("Infinity,1e400"), "got:\n{out}");
}

#[test]
fn xlsx_string_cells_round_trip_without_becoming_num_error() {
    let mut arch = PackageArchive::new();
    arch.add(
        "[Content_Types].xml",
        br#"<?xml version="1.0" encoding="UTF-8"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/>
  <Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>
  <Override PartName="/xl/sharedStrings.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sharedStrings+xml"/>
</Types>"#.to_vec(),
    ).unwrap();
    arch.add(
        "_rels/.rels",
        br#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/>
</Relationships>"#.to_vec(),
    ).unwrap();
    arch.add(
        "xl/workbook.xml",
        br#"<?xml version="1.0" encoding="UTF-8"?>
<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <sheets><sheet name="Sheet1" sheetId="1" r:id="rId1"/></sheets>
</workbook>"#.to_vec(),
    ).unwrap();
    arch.add(
        "xl/_rels/workbook.xml.rels",
        br#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/>
  <Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/sharedStrings" Target="sharedStrings.xml"/>
</Relationships>"#.to_vec(),
    ).unwrap();
    arch.add(
        "xl/sharedStrings.xml",
        br#"<?xml version="1.0" encoding="UTF-8"?>
<sst xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" count="3" uniqueCount="3">
  <si><t>Nan</t></si>
  <si><t>inf</t></si>
  <si><t>00123</t></si>
</sst>"#
            .to_vec(),
    )
    .unwrap();
    arch.add(
        "xl/worksheets/sheet1.xml",
        br#"<?xml version="1.0" encoding="UTF-8"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <sheetData>
    <row r="1">
      <c r="A1" t="s"><v>0</v></c>
      <c r="A2" t="s"><v>1</v></c>
      <c r="A3" t="inlineStr"><is><t>Infinity</t></is></c>
      <c r="A4" t="s"><v>2</v></c>
    </row>
  </sheetData>
</worksheet>"#
            .to_vec(),
    )
    .unwrap();

    let bytes = arch.to_bytes().unwrap();
    let imported = import_xlsx_sheets(&bytes).unwrap();
    let exported = export_xlsx_sheets(&imported.sheets).unwrap();
    let reimported = import_xlsx_sheets(&exported).unwrap();
    let vals = evaluate(&reimported.sheets[0]);

    for (a1, expected) in [
        ("A1", "Nan"),
        ("A2", "inf"),
        ("A3", "Infinity"),
        ("A4", "00123"),
    ] {
        assert_eq!(
            vals.get(&CellRef::parse(a1).unwrap()),
            Some(&Value::Text(expected.to_string())),
            "cell {a1} failed round-trip"
        );
    }
}
