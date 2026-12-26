//! Lookup functions: XLOOKUP, ROWS, COLUMNS.

use std::cmp::Ordering;

use crate::functions_logic::values_equal;
use crate::functions_text::wildcard_match;
use crate::functions_util::{grid, to_number};
use crate::{eval_expr, CalcError, CellRef, Expr, Value};

/// Dispatch lookup functions from the main evaluator.
pub(crate) fn eval_lookup_function(
    name: &str,
    raw_args: &[Expr],
    lookup: &dyn Fn(CellRef) -> Value,
) -> Option<Value> {
    if let Some(found) = crate::functions_find::eval_find_function(name, raw_args, lookup) {
        return Some(found);
    }
    match name {
        "XLOOKUP" => eval_xlookup(raw_args, lookup),
        "ROWS" => eval_rows(raw_args, lookup),
        "COLUMNS" => eval_columns(raw_args, lookup),
        _ => None,
    }
}

/// XLOOKUP: search for a value in an array and return a corresponding value.
/// Syntax: XLOOKUP(lookup_value, lookup_array, return_array, [if_not_found], [match_mode], [search_mode])
/// match_mode: 0=exact (default), -1=exact or next smaller, 1=exact or next larger, 2=wildcard
/// search_mode: 1=search first-to-last (default), -1=search last-to-first
fn eval_xlookup(raw_args: &[Expr], lookup: &dyn Fn(CellRef) -> Value) -> Option<Value> {
    if raw_args.len() < 3 || raw_args.len() > 6 {
        return Some(Value::Error(CalcError::Value));
    }

    let lookup_value = eval_expr(&raw_args[0], lookup);
    if let Value::Error(error) = lookup_value {
        return Some(Value::Error(error));
    }
    let (lookup_array, lookup_rows, lookup_cols) = grid(&raw_args[1], lookup);
    let (return_array, return_rows, return_cols) = grid(&raw_args[2], lookup);

    if lookup_array.is_empty() || return_array.is_empty() {
        return Some(Value::Error(CalcError::Value));
    }
    // The lookup array is one row or one column; the return array must be
    // as long along that direction.
    let vertical = lookup_cols == 1;
    if (!vertical && lookup_rows != 1)
        || (vertical && return_rows != lookup_rows)
        || (!vertical && return_cols != lookup_cols)
    {
        return Some(Value::Error(CalcError::Value));
    }

    let if_not_found = if raw_args.len() >= 4 {
        Some(eval_expr(&raw_args[3], lookup))
    } else {
        None
    };

    let match_mode = if raw_args.len() >= 5 {
        match to_number(eval_expr(&raw_args[4], lookup)) {
            Ok(n) => n as i32,
            Err(error) => return Some(Value::Error(error)),
        }
    } else {
        0
    };

    let search_mode = if raw_args.len() >= 6 {
        match to_number(eval_expr(&raw_args[5], lookup)) {
            Ok(n) => n as i32,
            Err(error) => return Some(Value::Error(error)),
        }
    } else {
        1
    };

    if !(-1..=2).contains(&match_mode) || !matches!(search_mode, -2 | -1 | 1 | 2) {
        return Some(Value::Error(CalcError::Value));
    }

    // Find the matching index in lookup_array
    let index = find_lookup_index(&lookup_value, &lookup_array, match_mode, search_mode);

    match index {
        Some(idx) => {
            // A vertical lookup returns the matching row, a horizontal one the column.
            let picked: Vec<Value> = if vertical {
                return_array[idx * return_cols..(idx + 1) * return_cols].to_vec()
            } else {
                (0..return_rows)
                    .map(|r| return_array[r * return_cols + idx].clone())
                    .collect()
            };
            Some(match picked.len() {
                1 => picked[0].clone(),
                n if vertical => Value::Array(picked, 1, n),
                n => Value::Array(picked, n, 1),
            })
        }
        None => if_not_found.or(Some(Value::Error(CalcError::NA))),
    }
}

/// ROWS: count the number of rows in an array or range. A direct
/// reference reads its dimensions without evaluating any cell (#130), an
/// error argument is that error (not 1), and SEQUENCE reports its
/// dimensions without materializing the array.
fn eval_rows(raw_args: &[Expr], lookup: &dyn Fn(CellRef) -> Value) -> Option<Value> {
    if raw_args.len() != 1 {
        return Some(Value::Error(CalcError::Value));
    }

    match &raw_args[0] {
        Expr::Range { start, end } | Expr::IndirectRange { start, end } => Some(Value::Number(
            (start.row.max(end.row) - start.row.min(end.row) + 1) as f64,
        )),
        Expr::SheetRange { sheet, start, end } => {
            if crate::eval_context::sheet_exists(sheet) {
                Some(Value::Number(
                    (start.row.max(end.row) - start.row.min(end.row) + 1) as f64,
                ))
            } else {
                Some(Value::Error(CalcError::Ref))
            }
        }
        Expr::Cell(_) => Some(Value::Number(1.0)),
        Expr::SheetCell { sheet, .. } => {
            if crate::eval_context::sheet_exists(sheet) {
                Some(Value::Number(1.0))
            } else {
                Some(Value::Error(CalcError::Ref))
            }
        }
        Expr::Func { name, args } if name == "OFFSET" => Some(
            match crate::functions::excel_more::offset_target_range(args, lookup) {
                Ok((start, end)) => Value::Number((end.row - start.row + 1) as f64),
                Err(error) => Value::Error(error),
            },
        ),
        Expr::Func { name, args } if name == "SEQUENCE" => {
            match crate::functions::sequence_dimensions(args, lookup) {
                Ok((rows, _, _, _)) => Some(Value::Number(rows as f64)),
                Err(e) => Some(Value::Error(e)),
            }
        }
        _ => match eval_expr(&raw_args[0], lookup) {
            Value::Array(_, rows, _) => Some(Value::Number(rows as f64)),
            Value::Error(e) => Some(Value::Error(e)),
            _ => Some(Value::Number(1.0)),
        },
    }
}

/// COLUMNS: count the number of columns in an array or range. The
/// dimension/error rules mirror [`eval_rows`].
fn eval_columns(raw_args: &[Expr], lookup: &dyn Fn(CellRef) -> Value) -> Option<Value> {
    if raw_args.len() != 1 {
        return Some(Value::Error(CalcError::Value));
    }

    match &raw_args[0] {
        Expr::Range { start, end } | Expr::IndirectRange { start, end } => Some(Value::Number(
            (start.col.max(end.col) - start.col.min(end.col) + 1) as f64,
        )),
        Expr::SheetRange { sheet, start, end } => {
            if crate::eval_context::sheet_exists(sheet) {
                Some(Value::Number(
                    (start.col.max(end.col) - start.col.min(end.col) + 1) as f64,
                ))
            } else {
                Some(Value::Error(CalcError::Ref))
            }
        }
        Expr::Cell(_) => Some(Value::Number(1.0)),
        Expr::SheetCell { sheet, .. } => {
            if crate::eval_context::sheet_exists(sheet) {
                Some(Value::Number(1.0))
            } else {
                Some(Value::Error(CalcError::Ref))
            }
        }
        Expr::Func { name, args } if name == "OFFSET" => Some(
            match crate::functions::excel_more::offset_target_range(args, lookup) {
                Ok((start, end)) => Value::Number((end.col - start.col + 1) as f64),
                Err(error) => Value::Error(error),
            },
        ),
        Expr::Func { name, args } if name == "SEQUENCE" => {
            match crate::functions::sequence_dimensions(args, lookup) {
                Ok((_, cols, _, _)) => Some(Value::Number(cols as f64)),
                Err(e) => Some(Value::Error(e)),
            }
        }
        _ => match eval_expr(&raw_args[0], lookup) {
            Value::Array(_, _, cols) => Some(Value::Number(cols as f64)),
            Value::Error(e) => Some(Value::Error(e)),
            _ => Some(Value::Number(1.0)),
        },
    }
}

/// Find the index of a lookup value in an array according to match and search modes.
pub(crate) fn find_lookup_index(
    lookup_value: &Value,
    array: &[Value],
    match_mode: i32,
    search_mode: i32,
) -> Option<usize> {
    match match_mode {
        0 => find_exact_match(lookup_value, array, search_mode),
        -1 => find_nearest(lookup_value, array, search_mode, Ordering::Less),
        1 => find_nearest(lookup_value, array, search_mode, Ordering::Greater),
        2 => find_wildcard_match(lookup_value, array, search_mode),
        _ => None,
    }
}

/// Find exact match (match_mode = 0).
fn find_exact_match(lookup_value: &Value, array: &[Value], search_mode: i32) -> Option<usize> {
    if search_mode < 0 {
        // Search last to first
        for (i, val) in array.iter().enumerate().rev() {
            if *val != Value::Empty && values_equal(lookup_value, val) {
                return Some(i);
            }
        }
    } else {
        // Search first to last
        for (i, val) in array.iter().enumerate() {
            if *val != Value::Empty && values_equal(lookup_value, val) {
                return Some(i);
            }
        }
    }
    None
}

/// Order of two values of the same type; approximate matching never crosses types.
fn same_type_order(a: &Value, b: &Value) -> Option<Ordering> {
    match (a, b) {
        (Value::Number(a), Value::Number(b)) => a.partial_cmp(b),
        (Value::Text(a), Value::Text(b)) => Some(a.to_lowercase().cmp(&b.to_lowercase())),
        (Value::Bool(a), Value::Bool(b)) => Some(a.cmp(b)),
        _ => None,
    }
}

/// The exact match, else the closest value on the `side` of it: `Less` for
/// match_mode -1 (next smaller), `Greater` for 1 (next larger).
fn find_nearest(
    lookup_value: &Value,
    array: &[Value],
    search_mode: i32,
    side: Ordering,
) -> Option<usize> {
    let mut best: Option<usize> = None;
    for step in 0..array.len() {
        let i = if search_mode < 0 {
            array.len() - 1 - step
        } else {
            step
        };
        match same_type_order(&array[i], lookup_value) {
            Some(Ordering::Equal) => return Some(i),
            // Closer to the lookup value lies on the opposite side of `best`.
            Some(order)
                if order == side
                    && best.is_none_or(|b| {
                        same_type_order(&array[i], &array[b]) == Some(side.reverse())
                    }) =>
            {
                best = Some(i);
            }
            _ => {}
        }
    }
    best
}

/// Find wildcard match (match_mode = 2).
fn find_wildcard_match(lookup_value: &Value, array: &[Value], search_mode: i32) -> Option<usize> {
    let pattern = match lookup_value {
        Value::Text(s) => s,
        _ => return None,
    };

    if search_mode < 0 {
        // Search last to first
        for (i, val) in array.iter().enumerate().rev() {
            if let Value::Text(s) = val {
                if wildcard_match(pattern, s) {
                    return Some(i);
                }
            }
        }
    } else {
        // Search first to last
        for (i, val) in array.iter().enumerate() {
            if let Value::Text(s) = val {
                if wildcard_match(pattern, s) {
                    return Some(i);
                }
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{evaluate, Sheet};

    fn eval(formula: &str) -> Value {
        let mut sheet = Sheet::new("t");
        sheet.set_str("Z1", formula);
        evaluate(&sheet)
            .get(&CellRef::parse("Z1").unwrap())
            .cloned()
            .unwrap_or(Value::Empty)
    }

    fn num(formula: &str) -> f64 {
        match eval(formula) {
            Value::Number(n) => n,
            other => panic!("{formula} -> {other:?}"),
        }
    }

    #[test]
    fn rows_counts_range_height() {
        assert_eq!(num("=ROWS(A1:A5)"), 5.0);
        assert_eq!(num("=ROWS(A1:C3)"), 3.0);
        assert_eq!(num("=ROWS(A1)"), 1.0);
    }

    #[test]
    fn columns_counts_range_width() {
        assert_eq!(num("=COLUMNS(A1:A5)"), 1.0);
        assert_eq!(num("=COLUMNS(A1:C3)"), 3.0);
        assert_eq!(num("=COLUMNS(A1)"), 1.0);
    }

    #[test]
    fn xlookup_finds_exact_match() {
        let mut sheet = Sheet::new("t");
        sheet.set_str("A1", "1");
        sheet.set_str("A2", "2");
        sheet.set_str("A3", "3");
        sheet.set_str("B1", "One");
        sheet.set_str("B2", "Two");
        sheet.set_str("B3", "Three");
        sheet.set_str("C1", "=XLOOKUP(2, A1:A3, B1:B3)");
        let result = evaluate(&sheet)
            .get(&CellRef::parse("C1").unwrap())
            .cloned();
        match result {
            Some(Value::Text(s)) => assert_eq!(s, "Two"),
            other => panic!("Expected 'Two', got {other:?}"),
        }
    }

    #[test]
    fn xlookup_returns_if_not_found_when_provided() {
        let mut sheet = Sheet::new("t");
        sheet.set_str("A1", "1");
        sheet.set_str("A2", "2");
        sheet.set_str("B1", "One");
        sheet.set_str("B2", "Two");
        sheet.set_str("C1", "=XLOOKUP(3, A1:A2, B1:B2, \"Not Found\")");
        let result = evaluate(&sheet)
            .get(&CellRef::parse("C1").unwrap())
            .cloned();
        match result {
            Some(Value::Text(s)) => assert_eq!(s, "Not Found"),
            other => panic!("Expected 'Not Found', got {other:?}"),
        }
    }

    #[test]
    fn xlookup_returns_na_when_not_found() {
        let mut sheet = Sheet::new("t");
        sheet.set_str("A1", "1");
        sheet.set_str("A2", "2");
        sheet.set_str("B1", "One");
        sheet.set_str("B2", "Two");
        sheet.set_str("C1", "=XLOOKUP(3, A1:A2, B1:B2)");
        let result = evaluate(&sheet)
            .get(&CellRef::parse("C1").unwrap())
            .cloned();
        match result {
            Some(Value::Error(CalcError::NA)) => {}
            other => panic!("Expected #N/A, got {other:?}"),
        }
    }

    #[test]
    fn rows_and_columns_of_a_spilled_array_are_not_swapped() {
        assert_eq!(num("=ROWS(SEQUENCE(3,2))"), 3.0);
        assert_eq!(num("=COLUMNS(SEQUENCE(3,2))"), 2.0);
    }

    #[test]
    fn row_column_rows_on_own_cell_read_positions_not_values() {
        // #130: ROW()/COLUMN()/ROWS() inspect a reference's position, so
        // naming the formula's own cell (or a range containing it) is not
        // a circular reference.
        let mut sheet = Sheet::new("t");
        sheet.set_str("D1", "=ROW(D1)");
        sheet.set_str("E1", "=ROWS($E$1:E1)");
        sheet.set_str("F1", "=COLUMN(F1)");
        sheet.set_str("A15", "=ROW(A:A)");
        sheet.set_str("A16", "=ROW(A1:A20)");
        sheet.set_str("A2", "=ROWS($A$1:A2)");
        let vals = evaluate(&sheet);
        let at = |a1: &str| vals.get(&CellRef::parse(a1).unwrap()).cloned();
        assert_eq!(at("D1"), Some(Value::Number(1.0)));
        assert_eq!(at("E1"), Some(Value::Number(1.0)));
        assert_eq!(at("F1"), Some(Value::Number(6.0)));
        // Non-array ROW(range) is the range's first row (LibreOffice
        // documented behaviour; Excel's @ROW likewise takes the first).
        assert_eq!(at("A15"), Some(Value::Number(1.0)));
        assert_eq!(at("A16"), Some(Value::Number(1.0)));
        assert_eq!(at("A2"), Some(Value::Number(2.0)));
    }

    #[test]
    fn rows_and_columns_propagate_errors() {
        // #130: ROWS/COLUMNS of an error value are that error, not 1.
        let mut sheet = Sheet::new("t");
        sheet.set_str("A1", "=ROWS(1/0)");
        sheet.set_str("A2", "=COLUMNS(1/0)");
        sheet.set_str("A3", "=ROWS(SEQUENCE(-5))");
        let vals = evaluate(&sheet);
        let at = |a1: &str| vals.get(&CellRef::parse(a1).unwrap()).cloned();
        assert_eq!(at("A1"), Some(Value::Error(CalcError::DivZero)));
        assert_eq!(at("A2"), Some(Value::Error(CalcError::DivZero)));
        assert_eq!(at("A3"), Some(Value::Error(CalcError::Value)));
    }

    #[test]
    fn rows_of_large_sequence_reads_its_dimensions() {
        // #130: SEQUENCE follows Excel's sheet-size limits (1,048,576
        // rows), and ROWS reports the dimension.
        assert_eq!(num("=ROWS(SEQUENCE(10001))"), 10001.0);
        assert_eq!(num("=COLUMNS(SEQUENCE(2,10001))"), 10001.0);
        assert_eq!(num("=SUM(SEQUENCE(10001))"), 50_015_001.0);
    }

    #[test]
    fn countif_empty_reference_criterion_reads_as_zero() {
        // #130 (Excel/LibreOffice): a criteria argument that *references*
        // an empty cell is read as 0, while a literal "" counts blanks.
        let mut sheet = Sheet::new("t");
        sheet.set_str("M1", "=COUNTIF(K1:K3,K1)");
        sheet.set_str("M2", "=COUNTIF(K1:K3,\"\")");
        let vals = evaluate(&sheet);
        let at = |a1: &str| vals.get(&CellRef::parse(a1).unwrap()).cloned();
        assert_eq!(at("M1"), Some(Value::Number(0.0)));
        assert_eq!(at("M2"), Some(Value::Number(3.0)));
        let mut sheet = Sheet::new("t");
        sheet.set_str("K2", "0");
        sheet.set_str("M1", "=COUNTIF(K1:K3,K1)");
        let vals = evaluate(&sheet);
        assert_eq!(
            vals.get(&CellRef::parse("M1").unwrap()).cloned(),
            Some(Value::Number(1.0))
        );
    }

    #[test]
    fn sum_over_huge_offset_range_is_sparse() {
        // #130: SUM(OFFSET(...)) over a sheet-sized rectangle sums the
        // occupied cells instead of failing the dense-materialization cap.
        let mut sheet = Sheet::new("t");
        sheet.set_str("A1", "=SUM(OFFSET(B1,0,0,1048576,16383))");
        let vals = evaluate(&sheet);
        assert_eq!(
            vals.get(&CellRef::parse("A1").unwrap()).cloned(),
            Some(Value::Number(0.0))
        );
        let mut sheet = Sheet::new("t");
        sheet.set_str("B2", "5");
        sheet.set_str("A1", "=SUM(OFFSET(B1,0,0,1048576,16383))");
        let vals = evaluate(&sheet);
        assert_eq!(
            vals.get(&CellRef::parse("A1").unwrap()).cloned(),
            Some(Value::Number(5.0))
        );
    }

    #[test]
    fn let_names_allow_underscores_dots_and_leading_underscore() {
        // #130: Excel LET names may contain `_` and `.`.
        assert_eq!(num("=LET(tax_rate,0.2,100*tax_rate)"), 20.0);
        assert_eq!(num("=LET(_x,2,_x*3)"), 6.0);
        assert_eq!(num("=LET(x.y,2,x.y)"), 2.0);
    }

    #[test]
    fn non_ascii_sheet_names_parse_unquoted_and_via_indirect() {
        // #130: Excel writes `日本!A1` / `Données!A1` unquoted.
        let mut jp = Sheet::new("日本");
        jp.set_str("A1", "9");
        let mut fr = Sheet::new("Données");
        fr.set_str("A1", "7");
        let mut main = Sheet::new("Main");
        main.set_str("A1", "=日本!A1");
        main.set_str("A2", "='日本'!A1");
        main.set_str("A3", "=Données!A1");
        main.set_str("A4", "=INDIRECT(\"日本!A1\")");
        main.set_str("A5", "=ROWS(日本!A10:A20)");
        let results = crate::workbook::evaluate_workbook(&[jp, fr, main]);
        let main_vals = &results[2];
        let at = |a1: &str| main_vals.get(&CellRef::parse(a1).unwrap()).cloned();
        assert_eq!(at("A1"), Some(Value::Number(9.0)));
        assert_eq!(at("A2"), Some(Value::Number(9.0)));
        assert_eq!(at("A3"), Some(Value::Number(7.0)));
        assert_eq!(at("A4"), Some(Value::Number(9.0)));
        assert_eq!(at("A5"), Some(Value::Number(11.0)));
    }

    #[test]
    fn xlookup_matches_text_without_case_and_with_wildcards() {
        let mut sheet = Sheet::new("t");
        sheet.set_str("A1", "Apple");
        sheet.set_str("A2", "Banana");
        sheet.set_str("B1", "1");
        sheet.set_str("B2", "2");
        sheet.set_str("C1", "=XLOOKUP(\"banana\",A1:A2,B1:B2)");
        sheet.set_str("C2", "=XLOOKUP(\"b*\",A1:A2,B1:B2,0,2)");
        sheet.set_str("C3", "=XLOOKUP(1/0,A1:A2,B1:B2)");
        let values = evaluate(&sheet);
        let at = |a: &str| values.get(&CellRef::parse(a).unwrap()).cloned();
        assert_eq!(at("C1"), Some(Value::Number(2.0)));
        assert_eq!(at("C2"), Some(Value::Number(2.0)));
        assert_eq!(at("C3"), Some(Value::Error(CalcError::DivZero)));
    }
}
