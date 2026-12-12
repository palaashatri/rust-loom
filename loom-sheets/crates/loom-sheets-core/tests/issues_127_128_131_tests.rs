//! Regression tests for the 2026-12-12 hostile-review issues:
//! #127 same-sheet INDIRECT to formula cells, #128 text/array memory
//! limits, and #131 COUNTIF cost (and the broadcast-budget consequence
//! for the SUMPRODUCT-transpose workload).

use loom_sheets_core::workbook::evaluate_workbook;
use loom_sheets_core::{evaluate, CalcError, CalculationCache, CellRef, Sheet, Value};
use std::time::Instant;

fn on_small_stack<F: FnOnce() + Send + 'static>(f: F) {
    let handle = std::thread::Builder::new()
        .stack_size(2 << 20)
        .spawn(f)
        .expect("spawn 2 MiB stack thread");
    handle.join().expect("thread should not panic or overflow");
}

fn at(a1: &str) -> CellRef {
    CellRef::parse(a1).unwrap()
}

fn get(sheet: &Sheet, a1: &str) -> Option<Value> {
    evaluate(sheet).get(&at(a1)).cloned()
}

// ---------------------------------------------------------------- #127

#[test]
fn indirect_same_sheet_literal_formula_target_and_chain() {
    let mut sheet = Sheet::new("Main");
    sheet.set_str("A1", r#"=INDIRECT("A2")+1"#);
    sheet.set_str("A2", "=A3+1");
    sheet.set_str("A3", "1");
    sheet.set_str("B1", r#"=INDIRECT("B2")"#);
    sheet.set_str("B2", r#"=INDIRECT("B3")"#);
    sheet.set_str("B3", "7");
    // Own-sheet-qualified literal form.
    sheet.set_str("C1", r#"=INDIRECT("Main!A2")+10"#);
    // Literal target that is a plain literal cell still works.
    sheet.set_str("D1", r#"=INDIRECT("D2")"#);
    sheet.set_str("D2", "9");

    assert_eq!(get(&sheet, "A1"), Some(Value::Number(3.0)));
    assert_eq!(get(&sheet, "A2"), Some(Value::Number(2.0)));
    assert_eq!(get(&sheet, "B1"), Some(Value::Number(7.0)));
    assert_eq!(get(&sheet, "B2"), Some(Value::Number(7.0)));
    assert_eq!(get(&sheet, "C1"), Some(Value::Number(12.0)));
    assert_eq!(get(&sheet, "D1"), Some(Value::Number(9.0)));
}

#[test]
fn indirect_same_sheet_dynamic_formula_target() {
    let mut sheet = Sheet::new("Main");
    // Address held in a cell, pointing at a formula cell.
    sheet.set_str("A1", "=INDIRECT(D1)+1");
    sheet.set_str("D1", "A2");
    sheet.set_str("A2", "=A3+1");
    sheet.set_str("A3", "1");
    // Concatenation-built address.
    sheet.set_str("B1", r#"=INDIRECT("B"&2)"#);
    sheet.set_str("B2", "=B3*2");
    sheet.set_str("B3", "21");
    // Dynamic chain: B1 reads through INDIRECT twice.
    sheet.set_str("C1", "=INDIRECT(E1)");
    sheet.set_str("E1", "C2");
    sheet.set_str("C2", "=INDIRECT(\"C3\")");
    sheet.set_str("C3", "5");

    assert_eq!(get(&sheet, "A1"), Some(Value::Number(3.0)));
    assert_eq!(get(&sheet, "B1"), Some(Value::Number(42.0)));
    assert_eq!(get(&sheet, "C1"), Some(Value::Number(5.0)));
}

#[test]
fn indirect_same_sheet_range_formula_targets() {
    let mut sheet = Sheet::new("Main");
    sheet.set_str("B2", "=B4+1");
    sheet.set_str("B3", "10");
    sheet.set_str("B4", "1");
    sheet.set_str("A1", r#"=SUM(INDIRECT("B2:B3"))"#);
    sheet.set_str("D1", "B2:B3");
    sheet.set_str("A2", "=SUM(INDIRECT(D1))");

    assert_eq!(get(&sheet, "A1"), Some(Value::Number(12.0)));
    assert_eq!(get(&sheet, "A2"), Some(Value::Number(12.0)));
}

#[test]
fn indirect_same_sheet_cycles_are_clean_circular_errors() {
    let mut sheet = Sheet::new("Main");
    sheet.set_str("A1", r#"=INDIRECT("A1")"#);
    sheet.set_str("B1", r#"=INDIRECT("B2")"#);
    sheet.set_str("B2", r#"=INDIRECT("B1")+1"#);
    sheet.set_str("C1", "=INDIRECT(D1)");
    sheet.set_str("D1", "C1");

    let circular = Some(Value::Error(CalcError::Circular));
    assert_eq!(get(&sheet, "A1"), circular, "literal self-reference");
    assert_eq!(get(&sheet, "B1"), circular, "mutual literal cycle (head)");
    assert_eq!(get(&sheet, "B2"), circular, "mutual literal cycle (tail)");
    assert_eq!(get(&sheet, "C1"), circular, "dynamic self-reference");
}

#[test]
fn indirect_same_sheet_long_literal_chain() {
    // A_i = INDIRECT("A{i+1}")+1 for i < 500, A500 = 1, so A1 = 500.
    let mut sheet = Sheet::new("Main");
    for i in 1..500 {
        sheet.set_str(&format!("A{i}"), &format!(r#"=INDIRECT("A{}")+1"#, i + 1));
    }
    sheet.set_str("A500", "1");
    assert_eq!(get(&sheet, "A1"), Some(Value::Number(500.0)));
    assert_eq!(get(&sheet, "A250"), Some(Value::Number(251.0)));
    assert_eq!(get(&sheet, "A499"), Some(Value::Number(2.0)));
}

#[test]
fn indirect_literal_targets_recalculate_through_the_cache_graph() {
    // The incremental cache builds its graph from the raw sheet, so
    // literal INDIRECT targets must be edges there too (#127).
    let mut sheet = Sheet::new("Main");
    sheet.set_str("A1", r#"=INDIRECT("A2")+1"#);
    sheet.set_str("A2", "=A3+1");
    sheet.set_str("A3", "1");
    let mut cache = CalculationCache::default();
    cache.rebuild(&sheet);
    assert_eq!(
        cache.values.get(&at("A1")),
        Some(&Value::Number(3.0)),
        "rebuild evaluates through the workbook path"
    );
    sheet.set_str("A3", "10");
    let affected = cache.recalculate(&sheet, &[at("A3")]);
    assert!(
        affected.contains(&at("A2")),
        "A2 depends on A3: {affected:?}"
    );
    assert!(
        affected.contains(&at("A1")),
        "A1 depends on A2 through INDIRECT: {affected:?}"
    );
    assert_eq!(cache.values.get(&at("A2")), Some(&Value::Number(11.0)));
    assert_eq!(cache.values.get(&at("A1")), Some(&Value::Number(12.0)));
}

// ---------------------------------------------------------------- #128

#[test]
fn text_doubling_chains_error_cleanly_on_small_stack() {
    on_small_stack(|| {
        // `&` chain from issue #128: A39 must be #VALUE!, never an abort.
        let mut sheet = Sheet::new("S");
        sheet.set_str("A1", r#"=REPT("a",32767)"#);
        for row in 2..=39 {
            sheet.set_str(&format!("A{row}"), &format!("=A{}&A{}", row - 1, row - 1));
        }
        let vals = evaluate(&sheet);
        match vals.get(&at("A1")) {
            Some(Value::Text(text)) => assert_eq!(text.chars().count(), 32767),
            other => panic!("A1 should be the 32767-char REPT text, got {other:?}"),
        }
        for row in 2..=39 {
            assert_eq!(
                vals.get(&at(&format!("A{row}"))),
                Some(&Value::Error(CalcError::Value)),
                "A{row} exceeds the text limit and must be #VALUE!"
            );
        }

        // CONCATENATE chain.
        let mut sheet = Sheet::new("S");
        sheet.set_str("A1", r#"=REPT("a",32767)"#);
        for row in 2..=10 {
            sheet.set_str(
                &format!("A{row}"),
                &format!("=CONCATENATE(A{},A{})", row - 1, row - 1),
            );
        }
        assert_eq!(
            get(&sheet, "A2"),
            Some(Value::Error(CalcError::Value)),
            "CONCATENATE doubling must cap at A2"
        );
        assert_eq!(get(&sheet, "A10"), Some(Value::Error(CalcError::Value)));

        // TEXTJOIN doubling chain.
        let mut sheet = Sheet::new("S");
        sheet.set_str("A1", r#"=REPT("a",32767)"#);
        for row in 2..=10 {
            sheet.set_str(
                &format!("A{row}"),
                &format!("=TEXTJOIN(\"\",TRUE,A{},A{})", row - 1, row - 1),
            );
        }
        assert_eq!(
            get(&sheet, "A2"),
            Some(Value::Error(CalcError::Value)),
            "TEXTJOIN doubling must cap at A2"
        );

        // SUBSTITUTE doubling chain.
        let mut sheet = Sheet::new("S");
        sheet.set_str("A1", r#"=REPT("a",32767)"#);
        for row in 2..=10 {
            sheet.set_str(
                &format!("A{row}"),
                &format!("=SUBSTITUTE(A{},\"a\",\"aa\")", row - 1),
            );
        }
        assert_eq!(
            get(&sheet, "A2"),
            Some(Value::Error(CalcError::Value)),
            "SUBSTITUTE doubling must cap at A2"
        );
    });
}

#[test]
fn text_limit_applies_inside_nested_expressions() {
    on_small_stack(|| {
        let mut sheet = Sheet::new("S");
        sheet.set_str("A1", r#"=LEN(REPT("a",32767)&"b")"#);
        sheet.set_str("A2", r#"=LEN(CONCATENATE(REPT("a",32767),"b"))"#);
        sheet.set_str(
            "A3",
            r#"=LEN(TEXTJOIN("",TRUE,REPT("a",32767),REPT("a",32767)))"#,
        );
        sheet.set_str("A4", r#"=SUBSTITUTE(REPT("a",32767),"a",REPT("b",32767))"#);
        sheet.set_str("A5", r#"=LEN(REPT("a",32767))"#);
        sheet.set_str("A6", r#"=UPPER(REPT("a",32767))"#);
        sheet.set_str("A7", r#"=REPT("a",32767)&"""#);

        for cell in ["A1", "A2", "A3", "A4"] {
            assert_eq!(
                get(&sheet, cell),
                Some(Value::Error(CalcError::Value)),
                "{cell} must be #VALUE! (Excel: text over 32,767 chars)"
            );
        }
        assert_eq!(get(&sheet, "A5"), Some(Value::Number(32767.0)));
        match get(&sheet, "A6") {
            Some(Value::Text(text)) => assert_eq!(text.chars().count(), 32767),
            other => panic!("A6 UPPER at the limit must succeed, got {other:?}"),
        }
        match get(&sheet, "A7") {
            Some(Value::Text(text)) => assert_eq!(text.chars().count(), 32767),
            other => panic!("A7 concatenation at the limit must succeed, got {other:?}"),
        }
    });
}

#[test]
fn textjoin_over_a_range_respects_the_text_limit() {
    on_small_stack(|| {
        let mut sheet = Sheet::new("S");
        let chunk = "a".repeat(1000);
        for row in 1..=5000 {
            sheet.set_str(&format!("B{row}"), &chunk);
        }
        // 5,005,013 chars unjoined in the issue repro; must error instead.
        sheet.set_str("A1", r#"=TEXTJOIN(",",TRUE,B1:B5000)"#);
        assert_eq!(get(&sheet, "A1"), Some(Value::Error(CalcError::Value)));

        // A join that fits stays exact.
        let mut small = Sheet::new("S");
        small.set_str("B1", "x");
        small.set_str("B2", "y");
        small.set_str("A1", r#"=TEXTJOIN(",",TRUE,B1:B2)"#);
        assert_eq!(get(&small, "A1"), Some(Value::Text("x,y".to_string())));
    });
}

#[test]
fn broadcast_over_dense_budget_errors_before_allocating() {
    on_small_stack(|| {
        // Issue repros: both aborted with allocation failures before the cap.
        let mut sheet = Sheet::new("S");
        sheet.set_str("A1", "=SUM(B1:B200000*TRANSPOSE(B1:B200000))");
        assert_eq!(
            get(&sheet, "A1"),
            Some(Value::Error(CalcError::Num)),
            "200000x200000 broadcast must be a clean #NUM!"
        );

        let mut sheet = Sheet::new("S");
        sheet.set_str("A1", "=SUM(SEQUENCE(10000)*TRANSPOSE(SEQUENCE(10000)))");
        assert_eq!(
            get(&sheet, "A1"),
            Some(Value::Error(CalcError::Num)),
            "10000x10000 broadcast must be a clean #NUM!"
        );

        // Broadcasts inside the dense budget still compute.
        let mut sheet = Sheet::new("S");
        sheet.set_str("B1", "1");
        sheet.set_str("B2", "2");
        sheet.set_str("B3", "3");
        sheet.set_str("A1", "=SUM(B1:B3*TRANSPOSE(B1:B3))");
        assert_eq!(
            get(&sheet, "A1"),
            Some(Value::Number(36.0)),
            "3x3 outer-product broadcast sums to (1+2+3)^2"
        );
    });
}

// ---------------------------------------------------------------- #131

#[test]
fn countif_column_counts_correctly_at_scale() {
    // N from the environment so release timings can be quoted for the
    // issue workload (N=10000 took 52.3 s before the fix); the default
    // stays fast in debug runs.
    let n: u32 = std::env::var("LOOM_COUNTIF_N")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(2000);
    let mut sheet = Sheet::new("S");
    for i in 1..=n {
        sheet.set_str(&format!("B{i}"), &format!("{}", i % 97));
    }
    for i in 1..=n {
        sheet.set_str(&format!("C{i}"), &format!("=COUNTIF(B$1:B${n},B{i})"));
    }
    let start = Instant::now();
    let vals = evaluate(&sheet);
    let elapsed = start.elapsed();
    eprintln!(
        "PERF countif_column n={n} elapsed_ms={:.1}",
        elapsed.as_secs_f64() * 1000.0
    );
    if std::env::var_os("LOOM_ENFORCE_COUNTIF_BUDGET").is_some() {
        assert!(
            elapsed.as_secs_f64() < 2.0,
            "COUNTIF column N={n} exceeded the 2 s release budget: {elapsed:?}"
        );
    }
    for i in [1u32, 2, 97, 98, 1000.min(n), n] {
        // Value v=i%97 occurs floor((n-1-v)/97)+1 times among 1..=n
        // shifted by the starting residue; compute directly.
        let v = i % 97;
        let expected = (1..=n).filter(|k| k % 97 == v).count() as f64;
        assert_eq!(
            vals.get(&at(&format!("C{i}"))),
            Some(&Value::Number(expected)),
            "C{i} COUNTIF(B1:B{n},{v})"
        );
    }
}

#[test]
fn countif_criteria_semantics_preserved() {
    let mut sheet = Sheet::new("S");
    for (row, raw) in [
        "5", "5", "15", "alpha", "Alpha", "beta", r#"="5""#, // text "5" via formula
        "",
    ]
    .iter()
    .enumerate()
    {
        if !raw.is_empty() {
            sheet.set_str(&format!("B{}", row + 1), raw);
        }
    }
    sheet.set_str("A1", "=COUNTIF(B1:B8,5)"); // numbers 5,5 + text "5"
    sheet.set_str("A2", "=COUNTIF(B1:B8,\">10\")"); // numeric 15 only
    sheet.set_str("A3", "=COUNTIF(B1:B8,\"alpha\")"); // case-insensitive text
    sheet.set_str("A4", "=COUNTIF(B1:B8,\"a*\")"); // wildcard text
    sheet.set_str("A5", "=COUNTIF(B1:B8,\"<>\")"); // non-empty (formula ""? no: 7 stored)
    sheet.set_str("A6", "=COUNTIFS(B1:B8,5)"); // single-pair COUNTIFS
    sheet.set_str("A7", "=COUNTIFS(B1:B8,\"alpha\",B1:B8,\"<>\")");
    sheet.set_str("A8", "=COUNTIF(B1:B8,\"=5\")"); // explicit equals operator

    assert_eq!(
        get(&sheet, "A1"),
        Some(Value::Number(3.0)),
        "numeric + text 5"
    );
    assert_eq!(get(&sheet, "A2"), Some(Value::Number(1.0)));
    assert_eq!(get(&sheet, "A3"), Some(Value::Number(2.0)));
    assert_eq!(get(&sheet, "A4"), Some(Value::Number(2.0)));
    assert_eq!(get(&sheet, "A5"), Some(Value::Number(7.0)));
    assert_eq!(get(&sheet, "A6"), Some(Value::Number(3.0)));
    assert_eq!(get(&sheet, "A7"), Some(Value::Number(2.0)));
    assert_eq!(get(&sheet, "A8"), Some(Value::Number(3.0)));
}

#[test]
fn sumproduct_transpose_over_broadcast_budget_is_a_fast_num_error() {
    // Issue #131 workload: 9M comparisons took 6.0 s / 691 MB. The same
    // broadcast now shares the dense-cell budget (#128) and fails with a
    // clean #NUM! instead of materializing; documented behaviour change.
    on_small_stack(|| {
        let mut sheet = Sheet::new("S");
        for i in 1..=3000u32 {
            sheet.set_str(&format!("B{i}"), &i.to_string());
        }
        sheet.set_str("A1", "=SUMPRODUCT((B1:B3000>TRANSPOSE(B1:B3000))*1)");
        let start = Instant::now();
        let vals = evaluate_workbook(std::slice::from_ref(&sheet));
        eprintln!(
            "PERF sumproduct_transpose elapsed_ms={:.1}",
            start.elapsed().as_secs_f64() * 1000.0
        );
        assert_eq!(
            vals[0].get(&at("A1")),
            Some(&Value::Error(CalcError::Num)),
            "over-budget broadcast must be #NUM!, not a 691 MB materialization"
        );
    });
}
