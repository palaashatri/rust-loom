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

fn value_at(cells: &[(&str, &str)], at: &str) -> Value {
    loom_sheets_core::evaluate(&sheet("S", cells))[&CellRef::parse(at).unwrap()].clone()
}

#[test]
fn audit_leftovers() {
    let data = [("A2", "1"), ("A3", "2")];
    let with = |formula: &str| {
        let mut cells = data.to_vec();
        cells.push(("C1", formula));
        value_at(&cells, "C1")
    };
    assert_eq!(
        with("=COUNTIF(OFFSET(A2,0,0,2,1),\">0\")"),
        Value::Number(2.0)
    );
    assert_eq!(
        with("=SUMIF(OFFSET(A2,0,0,2,1),\">1\")"),
        Value::Number(2.0)
    );
    assert_eq!(with("=COUNTBLANK(OFFSET(A2,0,0,4,1))"), Value::Number(2.0));
    assert_eq!(with("=$A$2+A$3+$A3"), Value::Number(5.0));
    for bad in ["=$SUM(1,2)", "=1+$2", "=1==1"] {
        assert_eq!(with(bad), Value::Error(CalcError::Parse), "{bad}");
    }
    for bad in [
        "=XLOOKUP(1,{1,2},{3,4},0,99)",
        "=XLOOKUP(1,{1,2},{3,4},0,0,7)",
    ] {
        assert_eq!(with(bad), Value::Error(CalcError::Value), "{bad}");
    }
    assert_eq!(with("=MODE(1,2,2,3,3)"), Value::Number(2.0));
    assert_eq!(
        with("=TEXT(1,\"0.\"&REPT(\"0\",400))=\"NaN.\""),
        Value::Bool(false)
    );
    assert_ne!(with("=FIXED(1E+305,10)"), Value::Text("inf".into()));
}

#[test]
fn recalculation_follows_dynamic_references_and_array_elements() {
    let mut s = sheet(
        "S",
        &[
            ("A1", "=INDIRECT(B1)"),
            ("B1", "C1"),
            ("C1", "1"),
            ("D1", "=SUM({C1,2})"),
        ],
    );
    let mut cache = loom_sheets_core::CalculationCache::default();
    cache.rebuild(&s);
    let c1 = CellRef::parse("C1").unwrap();
    s.set_raw(c1, "5");
    cache.recalculate(&s, &[c1]);
    assert_eq!(
        cache.values[&CellRef::parse("A1").unwrap()],
        Value::Number(5.0)
    );
    assert_eq!(
        cache.values[&CellRef::parse("D1").unwrap()],
        Value::Number(7.0)
    );
}

#[test]
fn review_findings_stay_fixed() {
    // An array pad would be copied into every gap.
    assert_eq!(
        value_at(&[("A1", "=ROWS(EXPAND(1,500,500,SEQUENCE(10000)))")], "A1"),
        Value::Error(CalcError::Value)
    );
    assert_eq!(
        value_at(&[("A1", "=SUM(WRAPROWS(SEQUENCE(3),2,0))")], "A1"),
        Value::Number(6.0)
    );
    // The inner `x` hides the outer one, also for INDIRECT.
    assert_eq!(
        value_at(
            &[
                ("B1", "5"),
                ("C1", "9"),
                ("A1", "=LET(x,\"B1\",LET(x,\"C1\",INDIRECT(x)))"),
            ],
            "A1"
        ),
        Value::Number(9.0)
    );
    assert_eq!(
        cross_sheet("=LET(flag,TRUE,IF(flag,INDIRECT(\"D!A\"&1),0))"),
        cross_sheet("=D!A1")
    );
    let mut nested = String::from("=LET(q_0,{1,1}");
    for i in 1..25 {
        nested.push_str(&format!(",q_{i},{{q_{p},q_{p}}}", p = i - 1));
    }
    nested.push_str(",SUM(q_24))");
    assert_eq!(
        value_at(&[("A1", &nested)], "A1"),
        Value::Error(CalcError::Num)
    );
}

#[test]
fn foreign_range_budget_and_sheet_name_case() {
    assert_eq!(
        cross_sheet("=SUM(D!A1:A2)+SUM(d!A1:A2)"),
        cross_sheet("=2*SUM(D!A1:A2)")
    );
    // Over the shared budget the second range is summed sparsely.
    assert_eq!(
        cross_sheet("=SUM(D!A1:A250000,D!B1:B250000)"),
        cross_sheet("=SUM(D!A1:A250000)+SUM(D!B1:B250000)")
    );
}

#[test]
fn textsplit_with_many_rows_and_a_long_delimiter_is_quick() {
    let formula = "=ROWS(TEXTSPLIT(REPT(\";\",16000),REPT(\"x\",16000),\";\"))";
    let started = std::time::Instant::now();
    value_at(&[("A1", formula)], "A1");
    assert!(started.elapsed() < std::time::Duration::from_secs(5));
}

#[test]
fn ranges_past_the_shared_dense_budget_are_not_materialized() {
    let formula = "=SUM(D!A1:A250000)+SUM(D!B1:B250000)+SUM(D!C1:C250000)\
                   +SUM(D!D1:D250000)+INDEX(D!E1:E250000,250000)";
    let sheets = [
        sheet("Main", &[("A1", formula)]),
        sheet("D", &[("A1", "1"), ("E250000", "2")]),
    ];
    let results = evaluate_workbook(&sheets);
    // A dense fifth block would let INDEX answer; the sparse path cannot.
    assert_eq!(
        results[0][&CellRef::parse("A1").unwrap()],
        Value::Error(CalcError::Num)
    );
}

#[test]
fn two_large_ranges_that_each_fit_are_both_read_in_full() {
    let sheets = [
        sheet(
            "Main",
            &[("A1", "=SUMIF(D!A1:A130000,\">0\",D!B1:B130000)")],
        ),
        sheet("D", &[("A130000", "1"), ("B130000", "7")]),
    ];
    let results = evaluate_workbook(&sheets);
    assert_eq!(
        results[0][&CellRef::parse("A1").unwrap()],
        Value::Number(7.0)
    );
}

#[test]
fn lookup_offset_and_cycle_leftovers() {
    let value = |formula: &str| value_at(&[("A1", formula)], "A1");
    for (formula, want) in [
        ("=ROWS(OFFSET(B1,0,0,500000,1))", 500000.0),
        ("=COLUMNS(OFFSET(B1,0,0,1,500))", 500.0),
        ("=XLOOKUP(\"b\",{\"c\",\"a\"},{1,2},0,-1)", 2.0),
        ("=XLOOKUP(\"b\",{\"c\",\"a\"},{1,2},0,1)", 1.0),
        ("=XLOOKUP(0.00000000002,{0,0.00000000001},{1,2},0,-1)", 2.0),
    ] {
        assert_eq!(value(formula), Value::Number(want), "{formula}");
    }
    assert_eq!(value("=DOLLAR(-0.001,2)"), Value::Text("$0.00".into()));

    for (formula, want) in [
        ("=OFFSET(D!A1,4,0)", 42.0),
        ("=SUM(OFFSET(D!B1,0,0,2,1))", 3.0),
        ("=COUNTIF(OFFSET(D!B1,0,0,2,1),\">0\")", 2.0),
    ] {
        assert_eq!(cross_sheet(formula), Value::Number(want), "{formula}");
    }
}
