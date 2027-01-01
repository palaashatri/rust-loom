//! Pins the multi-pass dynamic `INDIRECT` evaluator: chained rewrites,
//! cycles through dynamic targets, spill targets read through `INDIRECT`,
//! and cross-sheet dependencies. Values were produced by the evaluator
//! before the pass-loop edge reuse and the reachability memo, and must not
//! change with them.

use loom_sheets_core::workbook::evaluate_workbook;
use loom_sheets_core::{CalcError, CellRef, Sheet, Value};

fn at(results: &[std::collections::HashMap<CellRef, Value>], sheet: usize, cell: &str) -> Value {
    results[sheet][&CellRef::parse(cell).unwrap()].clone()
}

#[test]
fn dynamic_indirect_chain_resolves_every_link() {
    const LINKS: usize = 30;
    let mut s = Sheet::new("S");
    s.set_raw(CellRef::parse("A1").unwrap(), "1");
    for i in 2..=LINKS {
        s.set_raw(
            CellRef::parse(&format!("B{i}")).unwrap(),
            format!("=IF(ISNUMBER(A{}),\"A\"&{},\"A1\")", i - 1, i - 1),
        );
        s.set_raw(
            CellRef::parse(&format!("A{i}")).unwrap(),
            format!("=INDIRECT(B{i})+1"),
        );
    }
    let results = evaluate_workbook(&[s]);
    for i in 1..=LINKS {
        assert_eq!(
            at(&results, 0, &format!("A{i}")),
            Value::Number(i as f64),
            "link {i}"
        );
    }
}

#[test]
fn dynamic_indirect_cycle_is_circular_on_both_cells() {
    let mut s = Sheet::new("S");
    s.set_raw(CellRef::parse("A1").unwrap(), "=INDIRECT(\"A2\")+1");
    s.set_raw(CellRef::parse("A2").unwrap(), "=INDIRECT(\"A1\")+1");
    s.set_raw(CellRef::parse("A3").unwrap(), "=A1+1");
    let results = evaluate_workbook(&[s]);
    assert_eq!(at(&results, 0, "A1"), Value::Error(CalcError::Circular));
    assert_eq!(at(&results, 0, "A2"), Value::Error(CalcError::Circular));
    assert_eq!(at(&results, 0, "A3"), Value::Error(CalcError::Circular));
}

#[test]
fn indirect_reads_a_spilled_cell_after_placement() {
    let mut s = Sheet::new("S");
    s.set_raw(CellRef::parse("C1").unwrap(), "=SEQUENCE(3)");
    s.set_raw(CellRef::parse("A2").unwrap(), "=INDIRECT(\"C2\")");
    s.set_raw(CellRef::parse("A3").unwrap(), "=INDIRECT(\"C3\")*10");
    let results = evaluate_workbook(&[s]);
    assert_eq!(at(&results, 0, "C2"), Value::Number(2.0));
    assert_eq!(at(&results, 0, "A2"), Value::Number(2.0));
    assert_eq!(at(&results, 0, "A3"), Value::Number(30.0));
}

#[test]
fn whole_column_sum_and_dynamic_reads_across_sheets() {
    let mut s = Sheet::new("S");
    s.set_raw(CellRef::parse("A1").unwrap(), "=SUM(D!A1:A1048576)");
    s.set_raw(CellRef::parse("A2").unwrap(), "=INDIRECT(\"D!A\"&3)");
    let mut d = Sheet::new("D");
    for r in 1..=12 {
        d.set_raw(
            CellRef::parse(&format!("A{}", r * 3)).unwrap(),
            r.to_string(),
        );
    }
    d.set_raw(CellRef::parse("A4").unwrap(), "=INDIRECT(\"A3\")*2");
    d.set_raw(CellRef::parse("A5").unwrap(), "=S!A2+1");
    d.set_raw(CellRef::parse("A30").unwrap(), "=A5*1");
    let results = evaluate_workbook(&[s, d]);
    assert_eq!(at(&results, 1, "A5"), Value::Number(2.0));
    assert_eq!(at(&results, 0, "A2"), Value::Number(1.0));
    // Hand-checked: literals 1..=9, 11 and 12 (45 + 23), plus A4 = 2,
    // A5 = 2 and A30 = 2 (A30 holds a formula, not the literal 10).
    assert_eq!(at(&results, 0, "A1"), Value::Number(74.0));
}
