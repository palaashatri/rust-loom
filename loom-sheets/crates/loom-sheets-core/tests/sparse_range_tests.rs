use loom_sheets_core::{
    evaluate, workbook::evaluate_workbook, CalculationCache, CellRef, Sheet, Value,
};

#[test]
fn huge_empty_and_sparse_ranges_evaluate_fast_without_oom() {
    let mut sheet = Sheet::new("Big");
    sheet.set_str("A1", "10");
    sheet.set_str("A2", "20");
    sheet.set_str("B1", "alpha");
    sheet.set_str("B2", "beta");
    sheet.set_str("C1", "=SUM(A1:B1048576)");
    sheet.set_str("C2", "=AVERAGE(A1:B1048576)");
    sheet.set_str("C3", "=COUNT(A1:B1048576)");
    sheet.set_str("C4", "=COUNTA(A1:B1048576)");
    sheet.set_str("C5", "=COUNTBLANK(A1:A1048576)");
    sheet.set_str("C6", "=COUNTIF(A1:A1048576, \">15\")");
    sheet.set_str("C7", "=VLOOKUP(\"beta\", B1:B1048576, 1, FALSE)");

    let vals = evaluate(&sheet);
    assert_eq!(
        vals.get(&CellRef::parse("C1").unwrap()),
        Some(&Value::Number(30.0))
    );
    assert_eq!(
        vals.get(&CellRef::parse("C2").unwrap()),
        Some(&Value::Number(15.0))
    );
    assert_eq!(
        vals.get(&CellRef::parse("C3").unwrap()),
        Some(&Value::Number(2.0))
    );
    // A1, A2, B1, B2 + C1..C7 (if C1..C7 are inside A1:XFD1048576!)
    assert!(
        matches!(vals.get(&CellRef::parse("C4").unwrap()), Some(Value::Number(n)) if *n >= 4.0)
    );
    assert_eq!(
        vals.get(&CellRef::parse("C5").unwrap()),
        Some(&Value::Number((1_048_576 - 2) as f64))
    );
    assert_eq!(
        vals.get(&CellRef::parse("C6").unwrap()),
        Some(&Value::Number(1.0))
    );
    assert_eq!(
        vals.get(&CellRef::parse("C7").unwrap()),
        Some(&Value::Text("beta".into()))
    );

    let mut cache = CalculationCache::default();
    cache.rebuild(&sheet);
    sheet.set_str("A3", "30");
    let affected = cache.recalculate(&sheet, &[CellRef::parse("A3").unwrap()]);
    assert!(affected.contains(&CellRef::parse("C1").unwrap()));
    assert_eq!(
        cache.values.get(&CellRef::parse("C1").unwrap()),
        Some(&Value::Number(60.0))
    );
}

#[test]
fn huge_foreign_range_and_dense_materialization_budget() {
    let mut data = Sheet::new("Data");
    data.set_str("A1", "5");
    data.set_str("A2", "7");
    let mut summary = Sheet::new("Summary");
    summary.set_str("A1", "=SUM(Data!A1:XFD1048576)");
    summary.set_str("A2", "=TRANSPOSE(B1:XFD1048576)");

    let vals = evaluate_workbook(&[data, summary]);
    assert_eq!(
        vals[1].get(&CellRef::parse("A1").unwrap()),
        Some(&Value::Number(12.0))
    );
    assert_eq!(
        vals[1]
            .get(&CellRef::parse("A2").unwrap())
            .map(Value::display)
            .as_deref(),
        Some("#NUM!")
    );
}

#[test]
fn cross_sheet_literal_indirect_resolves_in_workbook() {
    use loom_sheets_core::CalcError;

    let mut data = Sheet::new("Sheet2");
    data.set_str("A1", "10");
    data.set_str("A2", "20");
    data.set_str("A3", "5");
    data.set_str("B2", "1");
    data.set_str("B3", "2");
    data.set_str("B4", "3");
    data.set_str("B5", "4");
    data.set_str("C1", "7");
    // Formula-cell target: the workbook graph must order this before its
    // cross-sheet INDIRECT reader on Main.
    data.set_str("D2", "=A1*2");

    let mut spaced = Sheet::new("My Sheet");
    spaced.set_str("A1", "100");
    spaced.set_str("A2", "23");

    let mut main = Sheet::new("Main");
    main.set_str("H1", "30");
    main.set_str("H2", "12");
    main.set_str("K1", "H:H");
    main.set_str("K2", "Sheet2!A1");
    main.set_str("A1", r#"=SUM(INDIRECT("Sheet2!A:A"))"#);
    main.set_str("A2", r#"=SUM(INDIRECT("Sheet2!B2:B5"))"#);
    main.set_str("A3", r#"=INDIRECT("Sheet2!A1")"#);
    main.set_str("A4", r#"=SUM(INDIRECT("Sheet2!1:1"))"#);
    main.set_str("A5", r#"=INDIRECT("Sheet2!D2")+1"#);
    main.set_str("A6", r#"=INDIRECT("'My Sheet'!A1")"#);
    main.set_str("A7", r#"=SUM(INDIRECT("'My Sheet'!A:A"))"#);
    main.set_str("A8", r#"=SUM(INDIRECT("Sheet2!"&"A:A"))"#);
    main.set_str("A9", r#"=SUM(INDIRECT("Main!H:H"))"#);
    main.set_str("A10", r#"=INDIRECT("Sheet2!B2:B5")"#);
    main.set_str("B1", r#"=SUM(INDIRECT("Missing!A:A"))"#);
    main.set_str("B2", r#"=INDIRECT("Missing!A1")"#);
    main.set_str("B3", r#"=INDIRECT("Sheet2!A1:B2:C3")"#);
    main.set_str("B4", "=SUM(INDIRECT(K1))");
    main.set_str("B5", "=INDIRECT(K2)");
    main.set_str("B6", r#"=COUNTA(INDIRECT("Sheet2!A:A"))"#);
    main.set_str("B7", r#"=SUM(INDIRECT("Sheet2!A:A",TRUE))"#);
    main.set_str("B8", r#"=SUM(INDIRECT("sheet2!a:a"))"#);
    main.set_str("B9", r#"=SUM(INDIRECT("Sheet2!$A:$A"))"#);
    main.set_str("B10", r#"=INDIRECT("Sheet2!$A$1")"#);
    main.set_str("B11", r#"=INDIRECT(" Sheet2!A2 ")"#);
    main.set_str("B12", r#"=SUM(INDIRECT("Sheet2!A:A",1))"#);
    main.set_str("B13", r#"=INDIRECT("Sheet2!A1",FALSE)"#);
    main.set_str("B14", r#"=SUMPRODUCT(INDIRECT("Sheet2!A1:A3"))"#);
    main.set_str("B15", r#"=VLOOKUP(20,INDIRECT("Sheet2!A1:B3"),2,FALSE)"#);

    let vals = evaluate_workbook(&[main, data, spaced]);
    let get = |a1: &str| vals[0].get(&CellRef::parse(a1).unwrap()).cloned();

    assert_eq!(get("A1"), Some(Value::Number(35.0)), "whole-col SUM");
    assert_eq!(get("A2"), Some(Value::Number(10.0)), "bounded range SUM");
    assert_eq!(get("A3"), Some(Value::Number(10.0)), "scalar INDIRECT");
    assert_eq!(get("A4"), Some(Value::Number(17.0)), "whole-row SUM");
    assert_eq!(get("A5"), Some(Value::Number(21.0)), "formula-cell target");
    assert_eq!(get("A6"), Some(Value::Number(100.0)), "quoted sheet name");
    assert_eq!(get("A7"), Some(Value::Number(123.0)), "quoted whole-col");
    assert_eq!(get("A8"), Some(Value::Number(35.0)), "concat of literals");
    assert_eq!(get("A9"), Some(Value::Number(42.0)), "own-sheet name form");
    assert_eq!(
        get("A10"),
        Some(Value::Number(1.0)),
        "scalar range top-left"
    );
    assert_eq!(
        get("B1"),
        Some(Value::Error(CalcError::Ref)),
        "unknown sheet in SUM"
    );
    assert_eq!(
        get("B2"),
        Some(Value::Error(CalcError::Ref)),
        "unknown sheet scalar"
    );
    assert_eq!(
        get("B3"),
        Some(Value::Error(CalcError::Ref)),
        "malformed ref string"
    );
    assert_eq!(
        get("B4"),
        Some(Value::Number(42.0)),
        "dynamic same-sheet INDIRECT still resolves"
    );
    assert_eq!(
        get("B5"),
        Some(Value::Error(CalcError::Ref)),
        "dynamic cross-sheet INDIRECT stays #REF!"
    );
    assert_eq!(get("B6"), Some(Value::Number(3.0)), "COUNTA whole-col");
    assert_eq!(
        get("B7"),
        Some(Value::Number(35.0)),
        "explicit A1-style TRUE"
    );
    assert_eq!(get("B8"), Some(Value::Number(35.0)), "lowercase sheet/ref");
    assert_eq!(get("B9"), Some(Value::Number(35.0)), "absolute whole-col");
    assert_eq!(get("B10"), Some(Value::Number(10.0)), "absolute scalar");
    assert_eq!(get("B11"), Some(Value::Number(20.0)), "surrounding spaces");
    assert_eq!(get("B12"), Some(Value::Number(35.0)), "numeric A1-style 1");
    assert_eq!(
        get("B13"),
        Some(Value::Error(CalcError::Ref)),
        "R1C1 style FALSE stays #REF!"
    );
    assert_eq!(get("B14"), Some(Value::Number(35.0)), "SUMPRODUCT range");
    assert_eq!(get("B15"), Some(Value::Number(1.0)), "VLOOKUP table range");
}

#[test]
fn huge_cross_sheet_indirect_whole_column_stays_sparse() {
    let mut data = Sheet::new("Data");
    data.set_str("A1", "5");
    data.set_str("A2", "7");
    let mut summary = Sheet::new("Summary");
    summary.set_str("A1", r#"=SUM(INDIRECT("Data!A:A"))"#);
    summary.set_str("A2", r#"=SUM(INDIRECT("Data!A1:XFD1048576"))"#);

    let vals = evaluate_workbook(&[data, summary]);
    assert_eq!(
        vals[1].get(&CellRef::parse("A1").unwrap()),
        Some(&Value::Number(12.0)),
        "whole-col INDIRECT intersects the used range, not #NUM!"
    );
    assert_eq!(
        vals[1].get(&CellRef::parse("A2").unwrap()),
        Some(&Value::Number(12.0))
    );
}
