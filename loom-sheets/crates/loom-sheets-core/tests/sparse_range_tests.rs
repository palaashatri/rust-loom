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
