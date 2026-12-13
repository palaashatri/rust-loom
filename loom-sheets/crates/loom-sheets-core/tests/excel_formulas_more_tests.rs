use loom_package::zip::PackageArchive;
use loom_sheets_core::{evaluate, import_xlsx_sheets, CellRef, Sheet, Value};

#[test]
fn issue_100_whole_col_row_array_const_empty_args_and_functions() {
    let mut sheet = Sheet::new("S");
    for i in 1..=5 {
        sheet.set_str(&format!("A{i}"), &i.to_string());
    }
    sheet.set_str("B1", "10");
    sheet.set_str("B2", "20");
    sheet.set_str("C1", "=SUM(A:A)");
    sheet.set_str("C2", "=SUBTOTAL(9,A1:A5)");
    sheet.set_str("C3", "=SUM(1:1)");
    sheet.set_str("C4", "=ROW()");
    sheet.set_str("C5", "=SUMPRODUCT({1,2},{3,4})");
    sheet.set_str("C6", "=SUM(1,,2)");
    sheet.set_str("C7", "=NOW()-NOW()");
    sheet.set_str("C8", "=FACT(5)");
    sheet.set_str("C9", "=GCD(12,18)");
    sheet.set_str("C10", "=LCM(4,6)");
    sheet.set_str("C11", "=COMBIN(5,2)");
    sheet.set_str("C12", "=SUMSQ(3,4)");
    sheet.set_str("C13", "=EVEN(3)");
    sheet.set_str("C14", "=ODD(4)");
    sheet.set_str("C15", "=ISEVEN(4)");
    sheet.set_str("C16", "=ISODD(3)");
    sheet.set_str("C17", "=TYPE(\"hi\")");
    sheet.set_str("C18", "=T(\"hi\")");
    sheet.set_str("C19", "=FIXED(1234.567,1)");
    sheet.set_str("C20", "=DOLLAR(-12.3,2)");
    sheet.set_str("C21", "=NUMBERVALUE(\"1.234,56\",\",\",\".\")");
    sheet.set_str("C22", "=ISFORMULA(C1)");
    sheet.set_str("C23", "=FORMULATEXT(C1)");
    sheet.set_str("C24", "=ADDRESS(2,3)");
    sheet.set_str("C25", "=COLUMN()");
    sheet.set_str("C26", "=OFFSET(A1,2,0)");
    sheet.set_str("C27", "=INDIRECT(\"B2\")");

    let vals = evaluate(&sheet);
    let get = |a1: &str| vals.get(&CellRef::parse(a1).unwrap()).cloned();

    assert_eq!(get("C1"), Some(Value::Number(15.0)));
    assert_eq!(get("C2"), Some(Value::Number(15.0)));
    assert_eq!(get("C3"), Some(Value::Number(26.0)));
    assert_eq!(get("C4"), Some(Value::Number(4.0)));
    assert_eq!(get("C5"), Some(Value::Number(11.0)));
    assert_eq!(get("C6"), Some(Value::Number(3.0)));
    assert_eq!(get("C7"), Some(Value::Number(0.0)));
    assert_eq!(get("C8"), Some(Value::Number(120.0)));
    assert_eq!(get("C9"), Some(Value::Number(6.0)));
    assert_eq!(get("C10"), Some(Value::Number(12.0)));
    assert_eq!(get("C11"), Some(Value::Number(10.0)));
    assert_eq!(get("C12"), Some(Value::Number(25.0)));
    assert_eq!(get("C13"), Some(Value::Number(4.0)));
    assert_eq!(get("C14"), Some(Value::Number(5.0)));
    assert_eq!(get("C15"), Some(Value::Bool(true)));
    assert_eq!(get("C16"), Some(Value::Bool(true)));
    assert_eq!(get("C17"), Some(Value::Number(2.0)));
    assert_eq!(get("C18"), Some(Value::Text("hi".into())));
    assert_eq!(get("C19"), Some(Value::Text("1,234.6".into())));
    assert_eq!(get("C20"), Some(Value::Text("($12.30)".into())));
    assert_eq!(get("C21"), Some(Value::Number(1234.56)));
    assert_eq!(get("C22"), Some(Value::Bool(true)));
    assert_eq!(get("C23"), Some(Value::Text("=SUM(A:A)".into())));
    assert_eq!(get("C24"), Some(Value::Text("$C$2".into())));
    assert_eq!(get("C25"), Some(Value::Number(3.0)));
    assert_eq!(get("C26"), Some(Value::Number(3.0)));
    assert_eq!(get("C27"), Some(Value::Number(20.0)));
}

#[test]
fn unsupported_xlsx_formula_keeps_cached_value_instead_of_name_error() {
    let mut arch = PackageArchive::new();
    arch.add(
        "[Content_Types].xml",
        br#"<?xml version="1.0" encoding="UTF-8"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/>
  <Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>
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
</Relationships>"#.to_vec(),
    ).unwrap();
    arch.add(
        "xl/worksheets/sheet1.xml",
        br#"<?xml version="1.0" encoding="UTF-8"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <sheetData>
    <row r="1">
      <c r="A1" t="str"><f>WEBSERVICE("https://example.com")</f><v>cached-ok</v></c>
    </row>
  </sheetData>
</worksheet>"#
            .to_vec(),
    )
    .unwrap();

    let imported = import_xlsx_sheets(&arch.to_bytes().unwrap()).unwrap();
    let vals = evaluate(&imported.sheets[0]);
    assert_eq!(
        vals.get(&CellRef::parse("A1").unwrap()),
        Some(&Value::Text("cached-ok".into()))
    );
}

#[test]
fn hostile_magnitudes_do_not_panic() {
    use loom_sheets_core::CalcError;
    let mut sheet = Sheet::new("S");
    // Each of these overflowed a cast/add in debug builds (panic) before D3.
    sheet.set_str("A1", "=EVEN(1E19)");
    sheet.set_str("A2", "=ODD(-1E19)");
    sheet.set_str("A3", "=OFFSET(A2,1,0,1E19,1)");
    sheet.set_str("A4", "=OFFSET(A1,1E19,0)");
    sheet.set_str("A5", "=OFFSET(A1,0,0,1,1E19)");
    sheet.set_str("A6", "=1e400");
    sheet.set_str("A7", "=EVEN(3)");
    sheet.set_str("A8", "=OFFSET(A7,0,0,1,1)");
    sheet.set_str("A9", "=OFFSET(A1,-1E19,0)");
    sheet.set_str("A10", "=OFFSET(A1,0,-1E19)");
    sheet.set_str("A11", "=OFFSET(A1,0,0,-1E19,1)");

    let vals = evaluate(&sheet);
    let get = |a1: &str| vals.get(&CellRef::parse(a1).unwrap()).cloned();
    assert_eq!(get("A1"), Some(Value::Error(CalcError::Num)), "EVEN(1E19)");
    assert_eq!(get("A2"), Some(Value::Error(CalcError::Num)), "ODD(-1E19)");
    assert_eq!(
        get("A3"),
        Some(Value::Error(CalcError::Ref)),
        "OFFSET huge height"
    );
    assert_eq!(
        get("A4"),
        Some(Value::Error(CalcError::Ref)),
        "OFFSET huge row shift"
    );
    assert_eq!(
        get("A5"),
        Some(Value::Error(CalcError::Ref)),
        "OFFSET huge width"
    );
    assert_eq!(
        get("A6"),
        Some(Value::Error(CalcError::Num)),
        "=1e400 literal"
    );
    assert_eq!(get("A7"), Some(Value::Number(4.0)), "EVEN(3) unaffected");
    assert_eq!(
        get("A9"),
        Some(Value::Error(CalcError::Ref)),
        "OFFSET negative huge row shift"
    );
    assert_eq!(
        get("A10"),
        Some(Value::Error(CalcError::Ref)),
        "OFFSET negative huge col shift"
    );
    assert_eq!(
        get("A11"),
        Some(Value::Error(CalcError::Ref)),
        "OFFSET negative huge height"
    );
}

#[test]
fn sparse_sumif_sumifs_and_indirect_whole_column() {
    let mut sheet = Sheet::new("S");
    for (i, v) in [10, 20, 5].iter().enumerate() {
        sheet.set_str(&format!("A{}", i + 1), &v.to_string());
        sheet.set_str(&format!("B{}", i + 1), &v.to_string());
    }
    sheet.set_str("C1", "=SUMIF(A:A,\">15\",B:B)");
    sheet.set_str("C2", "=SUMIFS(B:B,A:A,\">15\")");
    sheet.set_str("C3", "=COUNTIFS(A:A,\">15\")");
    sheet.set_str("C4", "=AVERAGEIF(A:A,\">15\",B:B)");
    sheet.set_str("C5", "=SUM(INDIRECT(\"A:A\"))");
    sheet.set_str("C6", "=SUM(INDIRECT(\"A1:A3\"))");
    sheet.set_str("C7", "=COUNTA(INDIRECT(\"A:A\"))");
    sheet.set_str("C8", "=SORT(A:A)");

    let vals = evaluate(&sheet);
    let get = |a1: &str| vals.get(&CellRef::parse(a1).unwrap()).cloned();
    assert_eq!(
        get("C1"),
        Some(Value::Number(20.0)),
        "3-arg SUMIF whole-col"
    );
    assert_eq!(get("C2"), Some(Value::Number(20.0)), "SUMIFS whole-col");
    assert_eq!(get("C3"), Some(Value::Number(1.0)), "COUNTIFS whole-col");
    assert_eq!(get("C4"), Some(Value::Number(20.0)), "3-arg AVERAGEIF");
    assert_eq!(get("C5"), Some(Value::Number(35.0)), "SUM(INDIRECT(A:A))");
    assert_eq!(get("C6"), Some(Value::Number(35.0)), "SUM(INDIRECT(A1:A3))");
    assert_eq!(
        get("C7"),
        Some(Value::Number(3.0)),
        "COUNTA(INDIRECT(A:A)) = A1:A3"
    );
    assert_eq!(
        get("C8"),
        Some(Value::Error(loom_sheets_core::CalcError::Num)),
        "SORT(A:A) dense budget, not silent truncation"
    );
}

#[test]
fn recalc_cache_falls_back_to_cached_value() {
    use loom_sheets_core::{CachedFormulaValue, CalculationCache, Cell};
    let mut sheet = Sheet::new("S");
    let a1 = CellRef::parse("A1").unwrap();
    sheet.cells.insert(
        a1,
        Cell::with_cached_value("=WEBSERVICE(\"x\")", CachedFormulaValue::Text("ok".into())),
    );
    sheet.set_str("A2", "5");
    let mut cache = CalculationCache::default();
    cache.rebuild(&sheet);
    assert_eq!(cache.values.get(&a1), Some(&Value::Text("ok".into())));
    // Incremental path (not just full evaluate) keeps the cached fallback.
    sheet.set_str("A2", "6");
    cache.recalculate(&sheet, &[CellRef::parse("A2").unwrap(), a1]);
    assert_eq!(cache.values.get(&a1), Some(&Value::Text("ok".into())));
}

#[test]
fn incremental_recalc_orders_literal_range_precedents() {
    use loom_sheets_core::CalculationCache;
    // Regression for the flaky stale-read: a changed literal inside a
    // formula's range must be re-evaluated before the dependent, every time.
    for _ in 0..20 {
        let mut sheet = Sheet::new("S");
        sheet.set_str("A1", "10");
        sheet.set_str("A2", "20");
        sheet.set_str("C1", "=SUM(A1:A1048576)");
        sheet.set_str("C2", "=SUM(A1:A3)+A1");
        let mut cache = CalculationCache::default();
        cache.rebuild(&sheet);
        sheet.set_str("A1", "100");
        cache.recalculate(&sheet, &[CellRef::parse("A1").unwrap()]);
        assert_eq!(
            cache.values.get(&CellRef::parse("C1").unwrap()),
            Some(&Value::Number(120.0))
        );
        assert_eq!(
            cache.values.get(&CellRef::parse("C2").unwrap()),
            Some(&Value::Number(220.0))
        );
    }
}
