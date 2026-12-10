use loom_sheets_core::{evaluate, parse_formula, CalcError, CellRef, Sheet, Value};

fn on_small_stack<F: FnOnce() + Send + 'static>(f: F) {
    let handle = std::thread::Builder::new()
        .stack_size(1 << 20)
        .spawn(f)
        .expect("spawn 1 MiB stack thread");
    handle.join().expect("thread should not panic or overflow");
}

#[test]
fn deeply_nested_parentheses_return_parse_error_without_overflow() {
    on_small_stack(|| {
        let body = format!("{}1{}", "(".repeat(10_000), ")".repeat(10_000));
        assert_eq!(parse_formula(&body).unwrap_err(), CalcError::Parse);
    });
}

#[test]
fn deeply_nested_unary_minus_returns_parse_error_without_overflow() {
    on_small_stack(|| {
        let body = format!("{}1", "-".repeat(100_000));
        assert_eq!(parse_formula(&body).unwrap_err(), CalcError::Parse);
    });
}

#[test]
fn deeply_nested_if_returns_parse_error_without_overflow() {
    on_small_stack(|| {
        let body = format!("{}1{}", "IF(1,".repeat(20_000), ",0)".repeat(20_000));
        assert_eq!(parse_formula(&body).unwrap_err(), CalcError::Parse);
    });
}

#[test]
fn long_chained_addition_does_not_overflow() {
    on_small_stack(|| {
        let body = format!("1{}", "+1".repeat(4_000));
        let res = parse_formula(&body);
        assert!(res.is_err());
    });
}

#[test]
fn long_percent_chain_returns_parse_error_without_overflow() {
    on_small_stack(|| {
        // Postfix `%` used to build an uncounted left-deep tree that aborted
        // the process on a 1 MiB stack during evaluation.
        let body = format!("1{}", "%".repeat(4_000));
        assert_eq!(parse_formula(&body).unwrap_err(), CalcError::Parse);
        let mut sheet = Sheet::new("S");
        sheet.set_str("A1", &format!("={body}"));
        let vals = evaluate(&sheet);
        assert_eq!(
            vals.get(&CellRef::parse("A1").unwrap()),
            Some(&Value::Error(CalcError::Parse))
        );
    });
}

#[test]
fn long_addition_chain_evaluates_or_errors_without_overflow() {
    on_small_stack(|| {
        // 2,000-term chain: under the node cap (2,048) but over the height
        // cap, so it must be a parse error, never a stack-overflow abort.
        let body = format!("1{}", "+1".repeat(2_000));
        assert_eq!(parse_formula(&body).unwrap_err(), CalcError::Parse);
        let mut sheet = Sheet::new("S");
        sheet.set_str("A1", &format!("={body}"));
        let vals = evaluate(&sheet);
        assert_eq!(
            vals.get(&CellRef::parse("A1").unwrap()),
            Some(&Value::Error(CalcError::Parse))
        );
        // A chain within the height budget still evaluates on a small stack.
        let ok_body = format!("1{}", "+1".repeat(300));
        let mut sheet = Sheet::new("S");
        sheet.set_str("A1", &format!("={ok_body}"));
        let vals = evaluate(&sheet);
        assert_eq!(
            vals.get(&CellRef::parse("A1").unwrap()),
            Some(&Value::Number(301.0))
        );
    });
}

#[test]
fn deep_tree_evaluate_and_drop_do_not_overflow() {
    on_small_stack(|| {
        // Function nesting is capped at Excel's 64. Measured on this 1 MiB
        // stack: 64 nested IFs and 64 nested SUMs (the generic dispatcher
        // path) both evaluate; 65 nested IFs are a parse error.
        let body64 = format!("{}1{}", "IF(1,".repeat(64), ",0)".repeat(64));
        let formula = parse_formula(&body64).expect("64 nested IFs parse");
        drop(formula);
        let mut sheet = Sheet::new("S");
        sheet.set_str("A1", &format!("={body64}"));
        let vals = evaluate(&sheet);
        assert_eq!(
            vals.get(&CellRef::parse("A1").unwrap()),
            Some(&Value::Number(1.0))
        );
        let body65 = format!("{}1{}", "IF(1,".repeat(65), ",0)".repeat(65));
        assert_eq!(parse_formula(&body65).unwrap_err(), CalcError::Parse);
        let sum64 = format!("{}1{}", "SUM(".repeat(64), ")".repeat(64));
        let mut sheet = Sheet::new("S");
        sheet.set_str("A1", &format!("={sum64}"));
        let vals = evaluate(&sheet);
        assert_eq!(
            vals.get(&CellRef::parse("A1").unwrap()),
            Some(&Value::Number(1.0))
        );
    });
}

#[test]
fn valid_64_level_nesting_succeeds() {
    on_small_stack(|| {
        let body = format!("{}1{}", "(".repeat(64), ")".repeat(64));
        assert!(parse_formula(&body).is_ok());

        let mut sheet = Sheet::new("S");
        sheet.set_str("A1", &format!("={body}"));
        let vals = evaluate(&sheet);
        assert_eq!(
            vals.get(&CellRef::parse("A1").unwrap()),
            Some(&Value::Number(1.0))
        );
    });
}
