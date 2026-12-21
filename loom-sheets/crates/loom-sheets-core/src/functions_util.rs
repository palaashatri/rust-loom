//! Shared argument handling for the function modules: Excel's coercion rules
//! and range flattening, so each function module does not re-derive them.

use crate::{eval_expr, CalcError, CellRef, Expr, Value};

/// Coerce a value to a number the way Excel does for a direct argument:
/// numbers, booleans, empty (0) and numeric text; errors propagate unchanged.
pub(crate) fn to_number(value: Value) -> Result<f64, CalcError> {
    match value {
        Value::Number(n) => Ok(n),
        Value::Bool(b) => Ok(f64::from(u8::from(b))),
        Value::Empty => Ok(0.0),
        Value::Text(text) => crate::functions_text::parse_numeric_text(&text),
        Value::Error(error) => Err(error),
        Value::Array(items, _, _) => match items.into_iter().next() {
            Some(first) => to_number(first),
            None => Err(CalcError::Value),
        },
        Value::Sparkline(_, _) => Err(CalcError::Value),
    }
}

/// Coerce a value to text: numbers use their General display, booleans are
/// `TRUE`/`FALSE`, empty is `""`; errors propagate unchanged.
pub(crate) fn to_text(value: Value) -> Result<String, CalcError> {
    match value {
        Value::Text(text) => Ok(text),
        Value::Number(n) => Ok(Value::Number(n).display()),
        Value::Bool(b) => Ok(if b { "TRUE" } else { "FALSE" }.to_string()),
        Value::Empty => Ok(String::new()),
        Value::Error(error) => Err(error),
        Value::Array(items, _, _) => match items.into_iter().next() {
            Some(first) => to_text(first),
            None => Ok(String::new()),
        },
        Value::Sparkline(_, _) => Ok(String::new()),
    }
}

/// Excel's truthiness for a condition: booleans, numbers, empty (false) and
/// the text `TRUE`/`FALSE`; other text is `#VALUE!`, errors propagate.
pub(crate) fn to_bool(value: Value) -> Result<bool, CalcError> {
    match value {
        Value::Bool(b) => Ok(b),
        Value::Number(n) => Ok(n != 0.0),
        Value::Empty => Ok(false),
        Value::Text(text) => match text.trim().to_ascii_uppercase().as_str() {
            "TRUE" => Ok(true),
            "FALSE" => Ok(false),
            _ => Err(CalcError::Value),
        },
        Value::Error(error) => Err(error),
        Value::Array(items, _, _) => match items.into_iter().next() {
            Some(first) => to_bool(first),
            None => Err(CalcError::Value),
        },
        Value::Sparkline(_, _) => Err(CalcError::Value),
    }
}

/// A row-major block as a result: one cell stays a scalar, anything larger is
/// an array that spills into the cells around the formula.
pub(crate) fn spill(cells: Vec<Value>, rows: usize, cols: usize) -> Value {
    if rows == 1 && cols == 1 {
        return cells.into_iter().next().unwrap_or(Value::Empty);
    }
    Value::Array(cells, rows, cols)
}

/// Round to 15 significant digits, removing binary representation noise.
pub(crate) fn clean(value: f64) -> f64 {
    if value == 0.0 || !value.is_finite() {
        return value;
    }
    format!("{value:.14e}").parse().unwrap_or(value)
}

/// Evaluate argument `index` as a number.
pub(crate) fn arg_number(
    args: &[Expr],
    index: usize,
    lookup: &dyn Fn(CellRef) -> Value,
) -> Result<f64, CalcError> {
    to_number(eval_expr(&args[index], lookup))
}

/// Evaluate argument `index` as text.
pub(crate) fn arg_text(
    args: &[Expr],
    index: usize,
    lookup: &dyn Fn(CellRef) -> Value,
) -> Result<String, CalcError> {
    to_text(eval_expr(&args[index], lookup))
}

/// Optional numeric argument: `default` when absent or an empty argument.
pub(crate) fn opt_number(
    args: &[Expr],
    index: usize,
    default: f64,
    lookup: &dyn Fn(CellRef) -> Value,
) -> Result<f64, CalcError> {
    match args.get(index) {
        None | Some(Expr::Missing) => Ok(default),
        Some(_) => arg_number(args, index, lookup),
    }
}

/// Whether the argument is a reference or array rather than a scalar.
/// `INDIRECT` counts: it denotes a reference, so aggregations must see its
/// cells (sparsely), not a top-left scalar or a dense array. OFFSET counts
/// for the same reason (#130, surgical in this parallel-owned file).
fn is_reference(expr: &Expr) -> bool {
    matches!(
        expr,
        Expr::Range { .. } | Expr::IndirectRange { .. } | Expr::Cell(_)
    ) || is_indirect(expr)
        || matches!(expr, Expr::Func { name, .. } if name == "OFFSET")
}

/// A resolved `INDIRECT` target on the active sheet.
pub(crate) enum IndirectTarget {
    Cell(CellRef),
    Range(CellRef, CellRef),
}

/// Whether `expr` is an `INDIRECT(...)` call.
pub(crate) fn is_indirect(expr: &Expr) -> bool {
    matches!(expr, Expr::Func { name, .. } if name == "INDIRECT")
}

/// Resolve an `INDIRECT` call's text argument. `None` when `expr` is not an
/// `INDIRECT` call; `Err(#REF!)` for R1C1 style, cross-sheet targets (the
/// local lookup cannot serve them), and unparseable references.
pub(crate) fn indirect_target(
    expr: &Expr,
    lookup: &dyn Fn(CellRef) -> Value,
) -> Option<Result<IndirectTarget, CalcError>> {
    let Expr::Func { name, args } = expr else {
        return None;
    };
    if name != "INDIRECT" {
        return None;
    }
    if args.is_empty() || args.len() > 2 {
        return Some(Err(CalcError::Value));
    }
    if let Some(second) = args.get(1) {
        if !matches!(second, Expr::Missing) {
            // Only A1 style is supported; R1C1 asks for `#REF!` here.
            match to_bool(eval_expr(second, lookup)) {
                Ok(true) => {}
                Ok(false) => return Some(Err(CalcError::Ref)),
                Err(e) => return Some(Err(e)),
            }
        }
    }
    let text = match to_text(eval_expr(&args[0], lookup)) {
        Ok(t) => t,
        Err(e) => return Some(Err(e)),
    };
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Some(Err(CalcError::Ref));
    }
    match crate::parse_formula(trimmed) {
        Ok(f) => Some(match &f.root {
            Expr::Cell(r) => Ok(IndirectTarget::Cell(*r)),
            Expr::Range { start, end } => Ok(IndirectTarget::Range(*start, *end)),
            Expr::SheetCell { sheet, cell } if crate::eval_context::is_active_sheet(sheet) => {
                Ok(IndirectTarget::Cell(*cell))
            }
            Expr::SheetRange { sheet, start, end }
                if crate::eval_context::is_active_sheet(sheet) =>
            {
                Ok(IndirectTarget::Range(*start, *end))
            }
            _ => Err(CalcError::Ref),
        }),
        Err(_) => Some(Err(CalcError::Ref)),
    }
}

fn flatten_range(start: CellRef, end: CellRef, lookup: &dyn Fn(CellRef) -> Value) -> Vec<Value> {
    if start == end {
        return vec![lookup(start)];
    }
    if let Some(occupied) = crate::eval_context::occupied_in_range(start, end) {
        if crate::eval_context::consume_ops(occupied.len()).is_err() {
            return vec![Value::Error(CalcError::Num)];
        }
        return occupied.into_iter().map(lookup).collect();
    }
    let area = crate::eval_context::range_area(start, end);
    if area > crate::eval_context::MAX_DENSE_RANGE_CELLS {
        return vec![Value::Error(CalcError::Num)];
    }
    let mut values = Vec::with_capacity(area);
    for row in start.row.min(end.row)..=start.row.max(end.row) {
        for col in start.col.min(end.col)..=start.col.max(end.col) {
            values.push(lookup(CellRef { row, col }));
        }
    }
    values
}

/// Every value an argument denotes, row-major: a range expands to its cells,
/// an array result to its elements, anything else to one value.
pub(crate) fn flatten(expr: &Expr, lookup: &dyn Fn(CellRef) -> Value) -> Vec<Value> {
    match expr {
        Expr::Range { start, end } | Expr::IndirectRange { start, end } => {
            flatten_range(*start, *end, lookup)
        }
        Expr::Func { .. } if is_indirect(expr) => match indirect_target(expr, lookup) {
            Some(Ok(IndirectTarget::Cell(r))) => vec![lookup(r)],
            Some(Ok(IndirectTarget::Range(start, end))) => flatten_range(start, end, lookup),
            Some(Err(e)) => vec![Value::Error(e)],
            None => unreachable!("is_indirect checked above"),
        },
        // #130 (surgical): a sheet-sized OFFSET range aggregates over its
        // occupied cells instead of failing the dense budget in OFFSET.
        Expr::Func { name, args } if name == "OFFSET" => {
            match crate::functions::offset_target_range(args, lookup) {
                Ok((start, end)) => flatten_range(start, end, lookup),
                Err(e) => vec![Value::Error(e)],
            }
        }
        other => {
            let mut values = Vec::new();
            push_flat(eval_expr(other, lookup), &mut values);
            values
        }
    }
}

fn push_flat(value: Value, out: &mut Vec<Value>) {
    match value {
        Value::Array(items, _, _) => items.into_iter().for_each(|item| push_flat(item, out)),
        scalar => out.push(scalar),
    }
}

/// The numbers an aggregate sees (Excel rules): inside a range or array only
/// numbers count and text/booleans/blanks are skipped; a direct scalar
/// argument is coerced, so non-numeric text is `#VALUE!`. Errors propagate.
pub(crate) fn numbers(
    args: &[Expr],
    lookup: &dyn Fn(CellRef) -> Value,
) -> Result<Vec<f64>, CalcError> {
    let mut out = Vec::new();
    for arg in args {
        let values = if is_reference(arg) {
            flatten(arg, lookup)
        } else {
            match eval_expr(arg, lookup) {
                array @ Value::Array(..) => {
                    let mut flat = Vec::new();
                    push_flat(array, &mut flat);
                    flat
                }
                scalar => {
                    out.push(to_number(scalar)?);
                    continue;
                }
            }
        };
        for value in values {
            match value {
                Value::Number(n) => out.push(n),
                Value::Error(error) => return Err(error),
                _ => {}
            }
        }
    }
    Ok(out)
}

/// Dimensions-aware access to a reference or array argument.
///
/// For a range larger than the dense budget, the grid is intersected with
/// the sheet's used extent, anchored at the range origin so row/column
/// positions (VLOOKUP/INDEX/MATCH semantics) are preserved; trailing empty
/// rows/columns beyond the used extent are omitted. If even the
/// intersection exceeds the budget, the result is the `#NUM!` budget error.
/// Shape-producing consumers that must not truncate (dynamic arrays) use
/// [`grid_strict`] instead.
pub(crate) fn grid(expr: &Expr, lookup: &dyn Fn(CellRef) -> Value) -> (Vec<Value>, usize, usize) {
    grid_impl(expr, lookup, false)
}

/// Like [`grid`], but a range over the dense budget is always the `#NUM!`
/// budget error — never a silently truncated shape.
pub(crate) fn grid_strict(
    expr: &Expr,
    lookup: &dyn Fn(CellRef) -> Value,
) -> (Vec<Value>, usize, usize) {
    grid_impl(expr, lookup, true)
}

fn grid_impl(
    expr: &Expr,
    lookup: &dyn Fn(CellRef) -> Value,
    strict: bool,
) -> (Vec<Value>, usize, usize) {
    match expr {
        Expr::Range { start, end } | Expr::IndirectRange { start, end } => {
            let min_row = start.row.min(end.row);
            let mut max_row = start.row.max(end.row);
            let min_col = start.col.min(end.col);
            let mut max_col = start.col.max(end.col);
            let area = |r0: u32, r1: u32, c0: u32, c1: u32| -> usize {
                (r1 - r0 + 1).saturating_mul(c1 - c0 + 1) as usize
            };
            if area(min_row, max_row, min_col, max_col) > crate::eval_context::MAX_DENSE_RANGE_CELLS
            {
                if strict {
                    return (vec![Value::Error(CalcError::Num)], 1, 1);
                }
                match crate::eval_context::sheet_used_extent() {
                    Some((_, _, e_max_col, e_max_row)) => {
                        if min_row > e_max_row || min_col > e_max_col {
                            return (vec![Value::Empty], 1, 1);
                        }
                        max_row = max_row.min(e_max_row);
                        max_col = max_col.min(e_max_col);
                        if area(min_row, max_row, min_col, max_col)
                            > crate::eval_context::MAX_DENSE_RANGE_CELLS
                        {
                            return (vec![Value::Error(CalcError::Num)], 1, 1);
                        }
                    }
                    None => return (vec![Value::Error(CalcError::Num)], 1, 1),
                }
            }
            let rows = (max_row - min_row + 1) as usize;
            let cols = (max_col - min_col + 1) as usize;
            let mut values = Vec::with_capacity(rows * cols);
            for row in min_row..=max_row {
                for col in min_col..=max_col {
                    values.push(lookup(CellRef { row, col }));
                }
            }
            (values, rows, cols)
        }
        other => match eval_expr(other, lookup) {
            Value::Array(items, rows, cols) => (items, rows, cols),
            scalar => (vec![scalar], 1, 1),
        },
    }
}

/// `base ^ exponent` with Excel's edge cases: `0^0` is `#NUM!`, a zero base
/// with a negative exponent is `#DIV/0!`, a negative base needs an integer
/// exponent or the reciprocal of an odd integer (a real odd root), and
/// overflow is `#NUM!`.
pub(crate) fn excel_pow(base: f64, exponent: f64) -> Result<f64, CalcError> {
    if base == 0.0 {
        return match exponent.partial_cmp(&0.0) {
            Some(std::cmp::Ordering::Equal) => Err(CalcError::Num),
            Some(std::cmp::Ordering::Less) => Err(CalcError::DivZero),
            _ => Ok(0.0),
        };
    }
    let result = if base < 0.0 && exponent.fract() != 0.0 {
        let root = 1.0 / exponent;
        if (root - root.round()).abs() < 1e-9 && root.round() % 2.0 != 0.0 {
            -(-base).powf(exponent)
        } else {
            return Err(CalcError::Num);
        }
    } else {
        base.powf(exponent)
    };
    if result.is_finite() {
        Ok(result)
    } else {
        Err(CalcError::Num)
    }
}

/// Upper-case text one character at a time, keeping characters (like `ß`)
/// whose upper case would need several characters, as Excel does.
pub(crate) fn excel_upper(text: &str) -> String {
    text.chars()
        .map(|c| {
            let mut upper = c.to_uppercase();
            match (upper.next(), upper.next()) {
                (Some(single), None) => single,
                _ => c,
            }
        })
        .collect()
}
