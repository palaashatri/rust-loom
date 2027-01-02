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
        Some(Value::Array(
            [1.0, 2.0, 3.0, 4.0].map(Value::Number).to_vec(),
            4,
            1
        )),
        "a plain range spills"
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
        Some(Value::Number(10.0)),
        "dynamic cross-sheet INDIRECT resolves via workbook rewrite pass"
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

#[test]
fn dynamic_cross_sheet_indirect_resolves_in_workbook() {
    use loom_sheets_core::CalcError;

    let mut data = Sheet::new("Sheet2");
    data.set_str("A1", "10");
    data.set_str("A2", "20");
    data.set_str("A3", "5");
    data.set_str("B2", "1");
    data.set_str("B3", "2");
    // Formula-cell target: after the rewrite pass the reader gains a real
    // dependency edge, so this must read the evaluated 20, never a stale
    // blank from the pass that discovered the target.
    data.set_str("D2", "=A1*2");
    data.set_str("F1", "Sheet2");

    let mut spaced = Sheet::new("My Sheet");
    spaced.set_str("A1", "100");

    let mut main = Sheet::new("Main");
    main.set_str("A1", "Sheet2");
    main.set_str("S1", "2");
    main.set_str("K1", "Sheet2!A1");
    main.set_str("Q1", "'My Sheet'!A1");
    main.set_str("B9", "Sheet2!D2");
    main.set_str("M1", "Missing");
    main.set_str("R1", "Sheet2!A1:B2:C3");
    main.set_str("G1", "Sheet2!B2:B5");
    main.set_str("A2", r#"=SUM(INDIRECT(A1&"!A:A"))"#);
    main.set_str("A3", "=INDIRECT(K1)");
    main.set_str("A4", r#"=INDIRECT("Sheet"&S1&"!A2")"#);
    main.set_str("A5", "=INDIRECT(B9)+1");
    main.set_str("A6", r#"=SUM(INDIRECT(M1&"!A:A"))"#);
    main.set_str("A7", "=INDIRECT(R1)");
    main.set_str("A8", "=INDIRECT(Q1)");
    main.set_str("A9", "=INDIRECT(G1)");
    main.set_str("A10", r#"=SUMPRODUCT(INDIRECT(A1&"!A1:A3"))"#);
    main.set_str("A11", r#"=SUM(INDIRECT(K1&":A3"))"#);
    main.set_str("A12", r#"=INDIRECT(A1&"!A1",FALSE)"#);
    // Chained dynamic: C1's text comes from another dynamic INDIRECT, so
    // A13 can only lock its target on a later pass (deferred, not frozen
    // on the first pass's #REF! placeholder).
    main.set_str("K4", "Sheet2!F1");
    main.set_str("C1", "=INDIRECT(K4)");
    main.set_str("A13", r#"=INDIRECT(C1&"!A1")"#);

    let vals = evaluate_workbook(&[main, data, spaced]);
    let get = |a1: &str| vals[0].get(&CellRef::parse(a1).unwrap()).cloned();

    assert_eq!(
        get("A2"),
        Some(Value::Number(35.0)),
        "dynamic whole-col SUM"
    );
    assert_eq!(get("A3"), Some(Value::Number(10.0)), "scalar via text cell");
    assert_eq!(
        get("A4"),
        Some(Value::Number(20.0)),
        "concat-built sheet name"
    );
    assert_eq!(
        get("A5"),
        Some(Value::Number(21.0)),
        "formula-cell target reads evaluated value, not stale pass value"
    );
    assert_eq!(
        get("A6"),
        Some(Value::Error(CalcError::Ref)),
        "dynamic unknown sheet in SUM"
    );
    assert_eq!(
        get("A7"),
        Some(Value::Error(CalcError::Ref)),
        "dynamic malformed ref text"
    );
    assert_eq!(
        get("A8"),
        Some(Value::Number(100.0)),
        "dynamic quoted sheet"
    );
    assert_eq!(
        get("A9"),
        Some(Value::Error(CalcError::Spill)),
        "a dynamic plain range spills, and A10 is in its way"
    );
    assert_eq!(
        get("A10"),
        Some(Value::Number(35.0)),
        "dynamic SUMPRODUCT range"
    );
    assert_eq!(
        get("A11"),
        Some(Value::Number(35.0)),
        "cell text plus range suffix"
    );
    assert_eq!(
        get("A12"),
        Some(Value::Error(CalcError::Ref)),
        "dynamic R1C1-style FALSE stays #REF!"
    );
    assert_eq!(
        get("A13"),
        Some(Value::Number(10.0)),
        "chained dynamic INDIRECT resolves on a later pass"
    );
}

#[test]
fn huge_dynamic_cross_sheet_indirect_whole_column_stays_sparse() {
    use loom_sheets_core::CalcError;

    let mut data = Sheet::new("Data");
    data.set_str("A1", "5");
    data.set_str("A2", "7");
    let mut summary = Sheet::new("Summary");
    summary.set_str("D1", "Data");
    summary.set_str("A1", r#"=SUM(INDIRECT(D1&"!A:A"))"#);
    summary.set_str("A2", r#"=SUM(INDIRECT(D1&"!A1:XFD1048576"))"#);
    summary.set_str("A3", r#"=INDIRECT(D1&"!A:A")"#);

    let vals = evaluate_workbook(&[data, summary]);
    assert_eq!(
        vals[1].get(&CellRef::parse("A1").unwrap()),
        Some(&Value::Number(12.0)),
        "dynamic whole-col INDIRECT intersects the used range, not #NUM!"
    );
    assert_eq!(
        vals[1].get(&CellRef::parse("A2").unwrap()),
        Some(&Value::Number(12.0))
    );
    assert_eq!(
        vals[1].get(&CellRef::parse("A3").unwrap()),
        Some(&Value::Array(
            vec![Value::Number(5.0), Value::Number(7.0)],
            2,
            1
        )),
        "dynamic whole-col spills the used rows, not a dense #NUM!"
    );
    assert_ne!(
        vals[1].get(&CellRef::parse("A3").unwrap()),
        Some(&Value::Error(CalcError::Num))
    );
}

#[test]
fn dynamic_indirect_cycles_are_clean_circular_errors() {
    use loom_sheets_core::CalcError;

    // Direct self-reference through an own-sheet-qualified dynamic target.
    let mut main = Sheet::new("Main");
    main.set_str("A1", "=INDIRECT(B1)");
    main.set_str("B1", "Main!A1");

    // Mutual dynamic cycle across two sheets: each INDIRECT names the
    // other sheet's formula cell.
    let mut first = Sheet::new("First");
    first.set_str("A1", "=INDIRECT(B1)");
    first.set_str("B1", "Second!A1");
    let mut second = Sheet::new("Second");
    second.set_str("A1", "=INDIRECT(B1)");
    second.set_str("B1", "First!A1");

    let vals = evaluate_workbook(&[main, first, second]);
    for (sheet, label) in [(0, "own-sheet self"), (1, "mutual A"), (2, "mutual B")] {
        let value = vals[sheet].get(&CellRef::parse("A1").unwrap());
        assert_eq!(
            value,
            Some(&Value::Error(CalcError::Circular)),
            "{label} cycle must be a clean circular error, not a hang"
        );
        assert_eq!(value.unwrap().display(), "#REF!", "{label} display");
    }
}

#[test]
fn indirect_in_unselected_if_branch_adds_no_dependency_edge() {
    use loom_sheets_core::CalcError;
    let mut main_sheet = Sheet::new("Main");
    main_sheet.set_str("A1", "=IF(FALSE,INDIRECT(B1),7)");
    main_sheet.set_str("B1", "Other!A1");
    let mut other = Sheet::new("Other");
    other.set_str("A1", "=Main!A1");
    let evaluated = evaluate_workbook(&[main_sheet.clone(), other.clone()]);
    assert_eq!(
        evaluated[0].get(&CellRef::parse("A1").unwrap()),
        Some(&Value::Number(7.0)),
        "unselected INDIRECT branch must not create a cycle"
    );
    assert_eq!(
        evaluated[1].get(&CellRef::parse("A1").unwrap()),
        Some(&Value::Number(7.0))
    );

    let mut main_sel = main_sheet;
    main_sel.set_str("A1", "=IF(TRUE,INDIRECT(B1),7)");
    let evaluated = evaluate_workbook(&[main_sel, other]);
    assert_eq!(
        evaluated[0].get(&CellRef::parse("A1").unwrap()),
        Some(&Value::Error(CalcError::Circular)),
        "selected INDIRECT branch keeps its real cycle edge"
    );
    assert_eq!(
        evaluated[1].get(&CellRef::parse("A1").unwrap()),
        Some(&Value::Error(CalcError::Circular))
    );
}

#[test]
fn indirect_inside_array_const_resolves_foreign_target() {
    let mut data = Sheet::new("Data");
    data.set_str("A1", "=2*3");
    let mut main_sheet = Sheet::new("Main");
    main_sheet.set_str("B1", "Data!A1");
    main_sheet.set_str("A1", "=SUM({INDIRECT(B1),INDIRECT(B1)})");
    let evaluated = evaluate_workbook(&[data, main_sheet]);
    assert_eq!(
        evaluated[1].get(&CellRef::parse("A1").unwrap()),
        Some(&Value::Number(12.0))
    );
}

#[test]
fn indirect_argument_resolves_let_binding() {
    let mut data = Sheet::new("Data");
    data.set_str("A1", "10");
    let mut main_sheet = Sheet::new("Main");
    main_sheet.set_str("B1", "Data!A1");
    main_sheet.set_str("A1", "=LET(target,B1,INDIRECT(target))");
    let evaluated = evaluate_workbook(&[data, main_sheet]);
    assert_eq!(
        evaluated[1].get(&CellRef::parse("A1").unwrap()),
        Some(&Value::Number(10.0))
    );
}

#[test]
fn indirect_iferror_does_not_lock_fallback_for_temporary_error() {
    let mut data = Sheet::new("Data");
    data.set_str("A1", "42");
    data.set_str("E1", "Data!A1");
    let mut fallback = Sheet::new("Fallback");
    fallback.set_str("A1", "99");
    let make_main = |c1: &str| {
        let mut main_sheet = Sheet::new("Main");
        main_sheet.set_str("B1", "Data!E1");
        main_sheet.set_str("C1", c1);
        main_sheet.set_str("A1", "=INDIRECT(IFERROR(C1,\"Fallback!A1\"))");
        main_sheet
    };
    // C1 resolves to the text "Data!A1" only after its own dynamic
    // INDIRECT rewrites on a later pass; the fallback must not lock.
    let evaluated =
        evaluate_workbook(&[make_main("=INDIRECT(B1)"), data.clone(), fallback.clone()]);
    assert_eq!(
        evaluated[0].get(&CellRef::parse("A1").unwrap()),
        Some(&Value::Number(42.0)),
        "temporary #REF! from a pending dynamic INDIRECT must defer locking"
    );
    // A genuine error settles immediately: the fallback locks.
    let evaluated = evaluate_workbook(&[make_main("=1/0"), data, fallback]);
    assert_eq!(
        evaluated[0].get(&CellRef::parse("A1").unwrap()),
        Some(&Value::Number(99.0)),
        "genuine error keeps the IFERROR fallback"
    );
}

#[test]
fn row_of_dynamic_indirect_keeps_original_coordinates() {
    let mut data = Sheet::new("Data");
    data.set_str("A2", "5");
    let mut main_sheet = Sheet::new("Main");
    main_sheet.set_str("B1", "Data!A2");
    main_sheet.set_str("A1", "=ROW(INDIRECT(B1))");
    main_sheet.set_str("A2", "=COLUMN(INDIRECT(B1))");
    let evaluated = evaluate_workbook(&[data, main_sheet]);
    assert_eq!(
        evaluated[1].get(&CellRef::parse("A1").unwrap()),
        Some(&Value::Number(2.0)),
        "ROW keeps the target row, not the synthetic overlay row"
    );
    assert_eq!(
        evaluated[1].get(&CellRef::parse("A2").unwrap()),
        Some(&Value::Number(1.0))
    );
}

#[test]
fn dynamic_foreign_ranges_handle_empty_sparse_and_spilled_cells() {
    // Empty intersection: disjoint range must not read A1.
    let mut data = Sheet::new("Data");
    data.set_str("A1", "5");
    let mut main_sheet = Sheet::new("Main");
    main_sheet.set_str("B1", "Data!B1:B2");
    main_sheet.set_str("A1", "=SUM(INDIRECT(B1))");
    let evaluated = evaluate_workbook(&[data.clone(), main_sheet.clone()]);
    assert_eq!(
        evaluated[1].get(&CellRef::parse("A1").unwrap()),
        Some(&Value::Number(0.0)),
        "disjoint foreign range sums to zero"
    );

    // Sparse far-apart occupied cells: aggregate iterates occupied only.
    let mut sparse = Sheet::new("Data");
    sparse.set_str("A1", "5");
    sparse.set_str("A1048576", "7");
    let mut main_sparse = Sheet::new("Main");
    main_sparse.set_str("B1", "Data!A:A");
    main_sparse.set_str("A1", "=SUM(INDIRECT(B1))");
    let evaluated = evaluate_workbook(&[sparse, main_sparse]);
    assert_eq!(
        evaluated[1].get(&CellRef::parse("A1").unwrap()),
        Some(&Value::Number(12.0)),
        "sparse whole-column aggregate sums occupied cells"
    );

    // Spilled cells inside the requested range are read.
    let mut spilling = Sheet::new("Data");
    spilling.set_str("B2", "=SEQUENCE(2)");
    let mut main_spill = Sheet::new("Main");
    main_spill.set_str("B1", "Data!B3:B4");
    main_spill.set_str("A1", "=SUM(INDIRECT(B1))");
    let evaluated = evaluate_workbook(&[spilling, main_spill]);
    assert_eq!(
        evaluated[1].get(&CellRef::parse("A1").unwrap()),
        Some(&Value::Number(2.0)),
        "spilled B3=2 is inside Data!B3:B4"
    );
}
