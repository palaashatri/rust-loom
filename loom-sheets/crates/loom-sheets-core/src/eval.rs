//! Formula expression evaluation and incremental dependency-graph cache.

use std::collections::{HashMap, HashSet};

use crate::cycles::cycle_members;
use crate::{
    eval_context, functions, functions_util, parse_formula, parse_literal, workbook, BinOp,
    CalcError, CellRange, CellRef, Expr, Sheet, Value,
};

/// Collect cell and range dependencies touched by an expression without
/// materializing every coordinate inside a range.
pub(crate) fn collect_dep_targets(
    e: &Expr,
    cells: &mut HashSet<CellRef>,
    ranges: &mut Vec<CellRange>,
) {
    match e {
        Expr::Cell(r) => {
            cells.insert(*r);
        }
        Expr::Range { start, end } | Expr::IndirectRange { start, end } => {
            ranges.push(CellRange::new(*start, *end));
        }
        Expr::Unary(x) => collect_dep_targets(x, cells, ranges),
        Expr::Binary { lhs, rhs, .. } => {
            collect_dep_targets(lhs, cells, ranges);
            collect_dep_targets(rhs, cells, ranges);
        }
        Expr::Func { name, args } => {
            // #130 (surgical, parallel-owned file): ROW/COLUMN/FORMULATEXT/
            // ISFORMULA inspect the reference itself and never read its
            // value, and ROWS/COLUMNS of a direct reference read only its
            // dimensions — none of them is a dependency (a formula naming
            // its own cell here is not circular). Other ROWS/COLUMNS
            // arguments (SEQUENCE(...), errors) keep their real deps.
            if matches!(
                name.as_str(),
                "ROW" | "COLUMN" | "FORMULATEXT" | "ISFORMULA"
            ) {
                return;
            }
            if matches!(name.as_str(), "ROWS" | "COLUMNS")
                && args.len() == 1
                && is_direct_reference(&args[0])
            {
                return;
            }
            if name == "OFFSET" {
                if let Some((start, end)) = static_offset_range(args) {
                    if start == end {
                        cells.insert(start);
                    } else {
                        ranges.push(CellRange::new(start, end));
                    }
                    for a in args.iter().skip(1) {
                        collect_dep_targets(a, cells, ranges);
                    }
                    return;
                }
            }
            if let Some(live) = statically_live_args(name, args) {
                for a in live {
                    collect_dep_targets(a, cells, ranges);
                }
                return;
            }
            for a in args {
                collect_dep_targets(a, cells, ranges);
            }
        }
        Expr::ArrayConst { rows } => {
            for element in rows.iter().flatten() {
                collect_dep_targets(element, cells, ranges);
            }
        }
        _ => {}
    }
}

/// The arguments of a lazy function that evaluation can reach when literal
/// arguments decide the branch. `None` when any argument may run.
fn statically_live_args<'a>(name: &str, args: &'a [Expr]) -> Option<Vec<&'a Expr>> {
    let is_literal = |e: &Expr| matches!(e, Expr::Number(_) | Expr::Text(_) | Expr::Bool(_));
    match name {
        "IF" if args.len() == 2 || args.len() == 3 => {
            let taken = workbook::indirect_rewrite::literal_bool(&args[0])?;
            let mut live = vec![&args[0]];
            if taken {
                live.push(&args[1]);
            } else if let Some(otherwise) = args.get(2) {
                live.push(otherwise);
            }
            Some(live)
        }
        // A literal value is never an error, so the fallback never runs.
        "IFERROR" | "IFNA" if args.len() == 2 && is_literal(&args[0]) => Some(vec![&args[0]]),
        "IFS" if args.len() % 2 == 0 => {
            let mut live = Vec::new();
            for pair in args.as_chunks::<2>().0 {
                match workbook::indirect_rewrite::literal_bool(&pair[0]) {
                    // A false condition never runs its value.
                    Some(false) => {}
                    // A true condition ends the chain: later pairs never run.
                    Some(true) => {
                        live.push(&pair[1]);
                        return Some(live);
                    }
                    None => {
                        live.push(&pair[0]);
                        live.push(&pair[1]);
                    }
                }
            }
            Some(live)
        }
        _ => None,
    }
}

pub(crate) fn static_offset_range(args: &[Expr]) -> Option<(CellRef, CellRef)> {
    if !(3..=5).contains(&args.len()) {
        return None;
    }
    let (base_start, base_end) = match &args[0] {
        Expr::Cell(c) => (*c, *c),
        Expr::Range { start, end } | Expr::IndirectRange { start, end } => (*start, *end),
        _ => return None,
    };
    let literal_num = |e: &Expr| -> Option<f64> {
        match e {
            Expr::Number(n) if n.is_finite() => Some(*n),
            Expr::Unary(inner) => match inner.as_ref() {
                Expr::Number(n) if n.is_finite() => Some(-*n),
                _ => None,
            },
            _ => None,
        }
    };
    let r_off_f = literal_num(&args[1])?;
    if r_off_f.abs() > crate::MAX_ROWS as f64 {
        return None;
    }
    let r_off = r_off_f.trunc() as i64;
    let c_off_f = literal_num(&args[2])?;
    if c_off_f.abs() > crate::MAX_COLUMNS as f64 {
        return None;
    }
    let c_off = c_off_f.trunc() as i64;
    let base_rows =
        (base_end.row.max(base_start.row) - base_start.row.min(base_end.row)) as i64 + 1;
    let base_cols =
        (base_end.col.max(base_start.col) - base_start.col.min(base_end.col)) as i64 + 1;
    let height = if let Some(h_expr) = args.get(3) {
        if matches!(h_expr, Expr::Missing) {
            base_rows
        } else {
            let h = literal_num(h_expr)?.trunc();
            if !(1.0..=crate::MAX_ROWS as f64).contains(&h) {
                return None;
            }
            h as i64
        }
    } else {
        base_rows
    };
    let width = if let Some(w_expr) = args.get(4) {
        if matches!(w_expr, Expr::Missing) {
            base_cols
        } else {
            let w = literal_num(w_expr)?.trunc();
            if !(1.0..=crate::MAX_COLUMNS as f64).contains(&w) {
                return None;
            }
            w as i64
        }
    } else {
        base_cols
    };
    let r0 = (base_start.row.min(base_end.row) as i64).checked_add(r_off)?;
    let c0 = (base_start.col.min(base_end.col) as i64).checked_add(c_off)?;
    let r1 = r0.checked_add(height)?.checked_sub(1)?;
    let c1 = c0.checked_add(width)?.checked_sub(1)?;
    if r0 < 0 || c0 < 0 || r1 >= crate::MAX_ROWS as i64 || c1 >= crate::MAX_COLUMNS as i64 {
        return None;
    }
    Some((
        CellRef {
            row: r0 as u32,
            col: c0 as u32,
        },
        CellRef {
            row: r1 as u32,
            col: c1 as u32,
        },
    ))
}

/// Whether an expression is a plain reference node (cell or range, local
/// or sheet-qualified), whose position/dimensions need no value read.
fn is_direct_reference(expr: &Expr) -> bool {
    matches!(
        expr,
        Expr::Cell(_)
            | Expr::Range { .. }
            | Expr::IndirectRange { .. }
            | Expr::SheetCell { .. }
            | Expr::SheetRange { .. }
    )
}

/// Evaluate an expression against a resolved-cell lookup.
pub(crate) fn eval_expr(e: &Expr, lookup: &dyn Fn(CellRef) -> Value) -> Value {
    match e {
        Expr::Number(n) => Value::Number(*n),
        Expr::Text(s) => Value::Text(s.clone()),
        Expr::Bool(b) => Value::Bool(*b),
        Expr::Error(error) => Value::Error(*error),
        Expr::Cell(r) => lookup(*r),
        Expr::SheetCell { .. } | Expr::SheetRange { .. } => Value::Error(CalcError::Ref),
        Expr::Range { start, end: _ } => lookup(*start),
        Expr::IndirectRange { start, end } => {
            let area = eval_context::range_area(*start, *end);
            if area > eval_context::MAX_DENSE_RANGE_CELLS {
                return Value::Error(CalcError::Num);
            }
            let r0 = start.row.min(end.row);
            let r1 = start.row.max(end.row);
            let c0 = start.col.min(end.col);
            let c1 = start.col.max(end.col);
            let rows = (r1 - r0) as usize + 1;
            let cols = (c1 - c0) as usize + 1;
            if rows == 1 && cols == 1 {
                return lookup(CellRef { row: r0, col: c0 });
            }
            let mut items = Vec::with_capacity(area);
            for row in r0..=r1 {
                for col in c0..=c1 {
                    items.push(lookup(CellRef { row, col }));
                }
            }
            Value::Array(items, rows, cols)
        }
        Expr::Unary(x) => match operand_value(x, lookup) {
            Value::Array(items, rows, cols) => {
                let negated = items.into_iter().map(negate).collect();
                collapse_array(negated, rows, cols)
            }
            scalar => negate(scalar),
        },
        Expr::Binary { lhs, op, rhs } => {
            let l = operand_value(lhs, lookup);
            let r = operand_value(rhs, lookup);
            if matches!(l, Value::Array(..)) || matches!(r, Value::Array(..)) {
                broadcast(&l, *op, &r)
            } else {
                eval_binary(&l, *op, &r)
            }
        }
        Expr::Func { name, args } => {
            // Short-circuit/lazy functions are dispatched here, before the
            // large generic dispatcher frames below: nested IF/IFS/IFERROR
            // chains recurse once per level through the taken branch, so
            // keeping those frames out of the recursion keeps 64-deep
            // nesting inside a 1 MiB stack (see MAX_FUNC_DEPTH).
            if let Some(value) = crate::functions_logic::eval_logic_function(name, args, lookup) {
                return value;
            }
            if name == "IFERROR" {
                return eval_iferror(args, lookup);
            }
            eval_function(name, args, lookup)
        }
        Expr::Name(_) => Value::Error(CalcError::Name),
        Expr::Constant(value) => value.clone(),
        Expr::ArrayConst { rows } => {
            let nrows = rows.len();
            let ncols = rows.first().map_or(0, Vec::len);
            let mut flat = Vec::with_capacity(nrows * ncols);
            for row in rows {
                for expr in row {
                    flat.push(eval_expr(expr, lookup));
                }
            }
            if nrows == 1 && ncols == 1 {
                flat.into_iter().next().unwrap_or(Value::Empty)
            } else {
                Value::Array(flat, nrows, ncols)
            }
        }
        Expr::Missing => Value::Empty,
    }
}

/// `IFERROR(value, fallback)`: the fallback is evaluated only when the
/// value is an error. Kept beside the logic intercept in [`eval_expr`] so
/// deeply nested `IFERROR` chains avoid the generic dispatcher frame.
fn eval_iferror(args: &[Expr], lookup: &dyn Fn(CellRef) -> Value) -> Value {
    if args.len() != 2 {
        return Value::Error(CalcError::Value);
    }
    match eval_expr(&args[0], lookup) {
        Value::Error(_) => eval_expr(&args[1], lookup),
        other => other,
    }
}

fn operand_value(expr: &Expr, lookup: &dyn Fn(CellRef) -> Value) -> Value {
    match expr {
        Expr::Range { start, end } | Expr::IndirectRange { start, end } => {
            let area = eval_context::range_area(*start, *end);
            if area > eval_context::MAX_DENSE_RANGE_CELLS
                || eval_context::consume_ops(area).is_err()
            {
                return Value::Error(CalcError::Num);
            }
            let (top, bottom) = (start.row.min(end.row), start.row.max(end.row));
            let (left, right) = (start.col.min(end.col), start.col.max(end.col));
            let mut items = Vec::with_capacity(area);
            for row in top..=bottom {
                for col in left..=right {
                    items.push(lookup(CellRef { row, col }));
                }
            }
            Value::Array(
                items,
                (bottom - top + 1) as usize,
                (right - left + 1) as usize,
            )
        }
        other => eval_expr(other, lookup),
    }
}

fn negate(value: Value) -> Value {
    match functions_util::to_number(value) {
        Ok(n) => Value::Number(0.0 - n),
        Err(error) => Value::Error(error),
    }
}

fn collapse_array(mut items: Vec<Value>, rows: usize, cols: usize) -> Value {
    if items.len() == 1 {
        items.remove(0)
    } else {
        Value::Array(items, rows, cols)
    }
}

fn broadcast(left: &Value, op: BinOp, right: &Value) -> Value {
    fn shape(v: &Value) -> (&[Value], usize, usize) {
        match v {
            Value::Array(items, rows, cols) => (items.as_slice(), *rows, *cols),
            scalar => (std::slice::from_ref(scalar), 1, 1),
        }
    }
    let (litems, lrows, lcols) = shape(left);
    let (ritems, rrows, rcols) = shape(right);
    let extent = |a: usize, b: usize| {
        if a == b || b == 1 {
            a
        } else if a == 1 {
            b
        } else {
            a.max(b)
        }
    };
    let (rows, cols) = (extent(lrows, rrows), extent(lcols, rcols));
    // The broadcast result materializes rows*cols values before any
    // element is computed, so it shares the dense-range budget (#128):
    // a column-times-row broadcast used to request terabytes and abort
    // the worker. Checked (saturating) before any allocation.
    let area = rows.saturating_mul(cols);
    if area > eval_context::MAX_DENSE_RANGE_CELLS || eval_context::consume_ops(area).is_err() {
        return Value::Error(CalcError::Num);
    }
    fn pick(items: &[Value], r: usize, c: usize, nrows: usize, ncols: usize) -> Option<&Value> {
        let (r, c) = (
            if nrows == 1 { 0 } else { r },
            if ncols == 1 { 0 } else { c },
        );
        if r < nrows && c < ncols {
            items.get(r * ncols + c)
        } else {
            None
        }
    }
    let val_text_bytes = |v: &Value| -> usize {
        match v {
            Value::Text(s) => s.len(),
            Value::Number(_) => 24,
            Value::Bool(_) => 5,
            Value::Empty | Value::Sparkline(_, _) | Value::Error(_) => 0,
            Value::Array { .. } => 0,
        }
    };
    let mut out = Vec::with_capacity(area.min(4096));
    let mut text_bytes = 0usize;
    let na = Value::Error(CalcError::NA);
    for r in 0..rows {
        for c in 0..cols {
            let l = pick(litems, r, c, lrows, lcols).unwrap_or(&na);
            let rt = pick(ritems, r, c, rrows, rcols).unwrap_or(&na);
            if op == BinOp::Concat {
                let est = val_text_bytes(l).saturating_add(val_text_bytes(rt));
                if text_bytes.saturating_add(est) > eval_context::MAX_BROADCAST_TEXT_BYTES {
                    return Value::Error(CalcError::Num);
                }
            }
            let res = eval_binary(l, op, rt);
            if let Value::Text(ref s) = res {
                text_bytes = text_bytes.saturating_add(s.len());
                if text_bytes > eval_context::MAX_BROADCAST_TEXT_BYTES {
                    return Value::Error(CalcError::Num);
                }
            }
            out.push(res);
        }
    }
    collapse_array(out, rows, cols)
}

fn num(v: &Value) -> Result<f64, CalcError> {
    functions_util::to_number(v.clone())
}

fn concat_text(v: &Value) -> Option<String> {
    match v {
        Value::Text(s) => Some(s.clone()),
        Value::Number(n) => {
            let rounded: f64 = format!("{:.14e}", n).parse().unwrap_or(*n);
            Some(Value::Number(rounded).display())
        }
        Value::Bool(b) => Some(if *b { "TRUE" } else { "FALSE" }.to_string()),
        Value::Empty | Value::Sparkline(_, _) => Some(String::new()),
        _ => None,
    }
}

fn compare_scalars(l: &Value, r: &Value) -> Option<std::cmp::Ordering> {
    use std::cmp::Ordering;
    fn rank(v: &Value) -> u8 {
        match v {
            Value::Text(_) => 1,
            Value::Bool(_) => 2,
            Value::Sparkline(..) => 3,
            _ => 0,
        }
    }
    match (l, r) {
        (Value::Array(..), _) | (_, Value::Array(..)) => None,
        (Value::Number(a), Value::Number(b)) => {
            functions_util::clean(*a).partial_cmp(&functions_util::clean(*b))
        }
        (Value::Text(a), Value::Text(b)) => Some(a.to_lowercase().cmp(&b.to_lowercase())),
        (Value::Bool(a), Value::Bool(b)) => Some(a.cmp(b)),
        (Value::Sparkline(k1, v1), Value::Sparkline(k2, v2)) => {
            Some(k1.as_str().cmp(k2.as_str()).then_with(|| {
                v1.iter()
                    .zip(v2.iter())
                    .find_map(|(a, b)| {
                        let ord = a.total_cmp(b);
                        (ord != Ordering::Equal).then_some(ord)
                    })
                    .unwrap_or_else(|| v1.len().cmp(&v2.len()))
            }))
        }
        (Value::Empty, Value::Empty) => Some(Ordering::Equal),
        (Value::Empty, other) => compare_scalars(&blank_like(other), other),
        (other, Value::Empty) => compare_scalars(other, &blank_like(other)),
        _ => Some(rank(l).cmp(&rank(r))),
    }
}

fn blank_like(other: &Value) -> Value {
    match other {
        Value::Text(_) => Value::Text(String::new()),
        Value::Bool(_) => Value::Bool(false),
        _ => Value::Number(0.0),
    }
}

fn eval_binary(l: &Value, op: BinOp, r: &Value) -> Value {
    if let Value::Error(_) = l {
        return l.clone();
    }
    if let Value::Error(_) = r {
        return r.clone();
    }
    if op == BinOp::Concat {
        return match (concat_text(l), concat_text(r)) {
            (Some(a), Some(b)) => {
                // Cell-text cap (#128), checked before allocating the
                // concatenation: byte length alone proves fitness only
                // when it fits under the cap, multibyte text is counted.
                let cap = eval_context::MAX_TEXT_CHARS;
                let over = if a.len() + b.len() <= cap {
                    false
                } else {
                    a.chars().take(cap + 1).count() + b.chars().take(cap + 1).count() > cap
                };
                if over {
                    Value::Error(CalcError::Value)
                } else {
                    Value::Text(a + &b)
                }
            }
            _ => Value::Error(CalcError::Value),
        };
    }
    if matches!(
        op,
        BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Gt | BinOp::Le | BinOp::Ge
    ) {
        let Some(order) = compare_scalars(l, r) else {
            return Value::Error(CalcError::Value);
        };
        return Value::Bool(match op {
            BinOp::Eq => order == std::cmp::Ordering::Equal,
            BinOp::Ne => order != std::cmp::Ordering::Equal,
            BinOp::Lt => order == std::cmp::Ordering::Less,
            BinOp::Gt => order == std::cmp::Ordering::Greater,
            BinOp::Le => order != std::cmp::Ordering::Greater,
            _ => order != std::cmp::Ordering::Less,
        });
    }
    let ln = match num(l) {
        Ok(n) => n,
        Err(_) => return Value::Error(CalcError::Value),
    };
    let rn = match num(r) {
        Ok(n) => n,
        Err(_) => return Value::Error(CalcError::Value),
    };
    match op {
        BinOp::Add => finite(ln + rn),
        BinOp::Sub => finite(ln - rn),
        BinOp::Mul => finite(ln * rn),
        BinOp::Div => {
            if rn == 0.0 {
                Value::Error(CalcError::DivZero)
            } else {
                finite(ln / rn)
            }
        }
        BinOp::Pow => match functions_util::excel_pow(ln, rn) {
            Ok(n) => Value::Number(n),
            Err(error) => Value::Error(error),
        },
        _ => Value::Error(CalcError::Value),
    }
}

fn finite(n: f64) -> Value {
    if n.is_finite() {
        Value::Number(n)
    } else {
        Value::Error(CalcError::Num)
    }
}

fn push_flattened(value: Value, out: &mut Vec<Value>) {
    match value {
        Value::Array(items, _, _) => {
            for item in items {
                push_flattened(item, out);
            }
        }
        scalar => out.push(scalar),
    }
}

fn eval_function(name: &str, args: &[Expr], lookup: &dyn Fn(CellRef) -> Value) -> Value {
    if let Some(res) = functions::eval_extended_function(name, args, lookup) {
        return res;
    }
    let mut values: Vec<Value> = Vec::new();
    for a in args {
        match a {
            Expr::Range { start, end } | Expr::IndirectRange { start, end } => {
                if let Some(occupied) = eval_context::occupied_in_range(*start, *end) {
                    if eval_context::consume_ops(occupied.len()).is_err() {
                        return Value::Error(CalcError::Num);
                    }
                    for cell in occupied {
                        values.push(lookup(cell));
                    }
                } else {
                    let area = eval_context::range_area(*start, *end);
                    if area > eval_context::MAX_DENSE_RANGE_CELLS {
                        return Value::Error(CalcError::Num);
                    }
                    for row in start.row.min(end.row)..=start.row.max(end.row) {
                        for col in start.col.min(end.col)..=start.col.max(end.col) {
                            values.push(lookup(CellRef { row, col }));
                        }
                    }
                }
            }
            Expr::Func { .. } if functions_util::is_indirect(a) => {
                // Aggregations over INDIRECT("A:A") sparse-iterate the target
                // range instead of taking its top-left cell.
                match functions_util::indirect_target(a, lookup) {
                    Some(Ok(functions_util::IndirectTarget::Cell(r))) => values.push(lookup(r)),
                    Some(Ok(functions_util::IndirectTarget::Range(start, end))) => {
                        if let Some(occupied) = eval_context::occupied_in_range(start, end) {
                            if eval_context::consume_ops(occupied.len()).is_err() {
                                return Value::Error(CalcError::Num);
                            }
                            for cell in occupied {
                                values.push(lookup(cell));
                            }
                        } else {
                            let area = eval_context::range_area(start, end);
                            if area > eval_context::MAX_DENSE_RANGE_CELLS {
                                return Value::Error(CalcError::Num);
                            }
                            for row in start.row.min(end.row)..=start.row.max(end.row) {
                                for col in start.col.min(end.col)..=start.col.max(end.col) {
                                    values.push(lookup(CellRef { row, col }));
                                }
                            }
                        }
                    }
                    Some(Err(e)) => return Value::Error(e),
                    None => unreachable!("is_indirect checked above"),
                }
            }
            // #130 (surgical): aggregations over a sheet-sized OFFSET
            // range sparse-iterate its occupied cells, like INDIRECT.
            Expr::Func { name, args } if name == "OFFSET" => {
                match functions::offset_target_range(args, lookup) {
                    Ok((start, end)) if start == end => {
                        values.push(lookup(start));
                    }
                    Ok((start, end)) => {
                        if let Some(occupied) = eval_context::occupied_in_range(start, end) {
                            if eval_context::consume_ops(occupied.len()).is_err() {
                                return Value::Error(CalcError::Num);
                            }
                            for cell in occupied {
                                values.push(lookup(cell));
                            }
                        } else {
                            let area = eval_context::range_area(start, end);
                            if area > eval_context::MAX_DENSE_RANGE_CELLS {
                                return Value::Error(CalcError::Num);
                            }
                            for row in start.row.min(end.row)..=start.row.max(end.row) {
                                for col in start.col.min(end.col)..=start.col.max(end.col) {
                                    values.push(lookup(CellRef { row, col }));
                                }
                            }
                        }
                    }
                    Err(e) => return Value::Error(e),
                }
            }
            _ => push_flattened(eval_expr(a, lookup), &mut values),
        }
    }
    match name {
        "ABS" => {
            if values.len() != 1 {
                return Value::Error(CalcError::Value);
            }
            match num(&values[0]) {
                Ok(n) => Value::Number(n.abs()),
                Err(error) => Value::Error(error),
            }
        }
        "CONCAT" | "CONCATENATE" => {
            // Cumulative cell-text cap (#128): stop before the result
            // grows past Excel's 32,767 characters.
            let cap = eval_context::MAX_TEXT_CHARS;
            let mut s = String::new();
            let mut chars = 0usize;
            for v in &values {
                let piece: Option<String> = match v {
                    Value::Text(t) => Some(t.clone()),
                    Value::Number(n) => Some(Value::Number(*n).display()),
                    Value::Bool(_) => Some(v.display()),
                    Value::Empty | Value::Sparkline(_, _) => None,
                    Value::Array(_, _, _) => return Value::Error(CalcError::Value),
                    Value::Error(_) => return v.clone(),
                };
                if let Some(piece) = piece {
                    chars += piece.chars().take(cap + 1).count();
                    if chars > cap {
                        return Value::Error(CalcError::Value);
                    }
                    s.push_str(&piece);
                }
            }
            Value::Text(s)
        }
        "COUNTA" => {
            let mut count = 0.0;
            for v in &values {
                if *v != Value::Empty {
                    count += 1.0;
                }
            }
            Value::Number(count)
        }
        "SQRT" => {
            if values.len() != 1 {
                return Value::Error(CalcError::Value);
            }
            match num(&values[0]) {
                Ok(n) => {
                    if n < 0.0 {
                        Value::Error(CalcError::Num)
                    } else {
                        Value::Number(n.sqrt())
                    }
                }
                Err(error) => Value::Error(error),
            }
        }
        "POWER" => {
            if values.len() != 2 {
                return Value::Error(CalcError::Value);
            }
            match (num(&values[0]), num(&values[1])) {
                (Ok(base), Ok(exp)) => match functions_util::excel_pow(base, exp) {
                    Ok(n) => Value::Number(n),
                    Err(error) => Value::Error(error),
                },
                _ => Value::Error(CalcError::Value),
            }
        }
        "MOD" => {
            if values.len() != 2 {
                return Value::Error(CalcError::Value);
            }
            match (num(&values[0]), num(&values[1])) {
                (Ok(n), Ok(d)) => {
                    if d == 0.0 {
                        Value::Error(CalcError::DivZero)
                    } else {
                        let r = n % d;
                        Value::Number(if r != 0.0 && (r < 0.0) != (d < 0.0) {
                            r + d
                        } else {
                            r
                        })
                    }
                }
                _ => Value::Error(CalcError::Value),
            }
        }
        "FLOOR" | "CEILING" => {
            if values.len() != 2 {
                return Value::Error(CalcError::Value);
            }
            let (x, sig) = match (num(&values[0]), num(&values[1])) {
                (Ok(x), Ok(sig)) => (x, sig),
                _ => return Value::Error(CalcError::Value),
            };
            let floor = name == "FLOOR";
            if sig == 0.0 {
                return if floor {
                    Value::Error(CalcError::DivZero)
                } else {
                    Value::Number(0.0)
                };
            }
            if x > 0.0 && sig < 0.0 {
                return Value::Error(CalcError::Num);
            }
            let q = functions_util::clean(x / sig);
            Value::Number(if floor { q.floor() } else { q.ceil() } * sig)
        }
        _ => Value::Error(CalcError::Name),
    }
}

/// A resolved cell value plus its formula dependencies (for auditing).
#[derive(Debug, Clone)]
pub struct EvaluatedCell {
    /// Final value.
    pub value: Value,
}

/// Evaluate a sheet, returning a map of raw -> resolved value for every cell.
pub fn evaluate(sheet: &Sheet) -> HashMap<CellRef, Value> {
    workbook::evaluate_workbook(std::slice::from_ref(sheet))
        .into_iter()
        .next()
        .unwrap_or_default()
}

/// Cached dependency graph and values for incremental recalculation.
#[derive(Debug, Clone, Default)]
pub struct CalculationCache {
    /// Last resolved values.
    pub values: HashMap<CellRef, Value>,
    dependencies: HashMap<CellRef, HashSet<CellRef>>,
    dependents: HashMap<CellRef, HashSet<CellRef>>,
    range_dependents: Vec<(CellRange, CellRef)>,
}

impl CalculationCache {
    /// Performs a full calculation and dependency-graph rebuild.
    pub fn rebuild(&mut self, sheet: &Sheet) {
        self.values = evaluate(sheet);
        let (dependencies, dependents, range_dependents) = dependency_graph(sheet);
        self.dependencies = dependencies;
        self.dependents = dependents;
        self.range_dependents = range_dependents;
    }

    /// Recalculates changed cells and their transitive dependents.
    pub fn recalculate(&mut self, sheet: &Sheet, changed: &[CellRef]) -> HashSet<CellRef> {
        // INDIRECT and computed OFFSET targets are not in the static graph, so
        // a sheet using them is recalculated whole.
        let dynamic = sheet.cells.iter().any(|(_, cell)| {
            cell.is_formula() && {
                let upper = cell.raw.to_ascii_uppercase();
                upper.contains("INDIRECT(") || upper.contains("OFFSET(")
            }
        });
        if dynamic {
            let before = std::mem::take(&mut self.values);
            self.rebuild(sheet);
            let mut affected: HashSet<CellRef> = changed.iter().copied().collect();
            affected.extend(
                before
                    .keys()
                    .chain(self.values.keys())
                    .filter(|cell| before.get(cell) != self.values.get(cell))
                    .copied(),
            );
            return affected;
        }
        let _guard = eval_context::enter_session(std::slice::from_ref(sheet), 0);
        // Incremental ordering is dependency-driven; a session-wide
        // COUNTIF histogram could go stale between affected batches.
        eval_context::set_criteria_cache_enabled(false);
        let (dependencies, dependents, range_dependents) = dependency_graph(sheet);
        self.dependencies = dependencies;
        self.dependents = dependents;
        self.range_dependents = range_dependents;
        let mut affected: HashSet<CellRef> = changed.iter().copied().collect();
        let mut queue: Vec<CellRef> = changed.to_vec();
        while let Some(cell) = queue.pop() {
            if let Some(next) = self.dependents.get(&cell) {
                for dependent in next {
                    if affected.insert(*dependent) {
                        queue.push(*dependent);
                    }
                }
            }
            for (range, dependent) in &self.range_dependents {
                if range.contains(cell) && affected.insert(*dependent) {
                    queue.push(*dependent);
                }
            }
        }
        for cell in &affected {
            self.values.remove(cell);
        }
        let mut remaining = affected.clone();
        let mut progress = true;
        while progress && !remaining.is_empty() {
            progress = false;
            let mut ready: Vec<CellRef> = remaining
                .iter()
                .copied()
                .filter(|cell| {
                    self.dependencies
                        .get(cell)
                        .map(|deps| deps.iter().all(|dep| !remaining.contains(dep)))
                        .unwrap_or(true)
                })
                .collect();
            ready.sort();
            for cell in ready {
                let lookup = |reference: CellRef| {
                    self.values.get(&reference).cloned().unwrap_or(Value::Empty)
                };
                let value = recalc_cell_value(sheet, cell, &lookup);
                self.values.insert(cell, value);
                remaining.remove(&cell);
                progress = true;
            }
        }
        enum Frame {
            Expand(CellRef),
            Evaluate(CellRef),
        }
        let mut roots: Vec<CellRef> = remaining.iter().copied().collect();
        roots.sort();
        let mut stack: Vec<Frame> = roots.into_iter().rev().map(Frame::Expand).collect();
        let mut visiting = HashSet::new();
        let mut evaluated = HashSet::new();
        // Every cell of a cycle is circular, IFERROR inside it included.
        for cell in cycle_members(&self.dependencies) {
            if remaining.contains(&cell) {
                self.values.insert(cell, Value::Error(CalcError::Circular));
                evaluated.insert(cell);
            }
        }
        while let Some(frame) = stack.pop() {
            match frame {
                Frame::Expand(cell) => {
                    if evaluated.contains(&cell) {
                        continue;
                    }
                    if !visiting.insert(cell) {
                        self.values.insert(cell, Value::Error(CalcError::Circular));
                        evaluated.insert(cell);
                        continue;
                    }
                    stack.push(Frame::Evaluate(cell));
                    if let Some(dependencies) = self.dependencies.get(&cell) {
                        let mut ordered: Vec<CellRef> = dependencies
                            .iter()
                            .copied()
                            .filter(|dependency| remaining.contains(dependency))
                            .collect();
                        ordered.sort();
                        for dependency in ordered.into_iter().rev() {
                            stack.push(Frame::Expand(dependency));
                        }
                    }
                }
                Frame::Evaluate(cell) => {
                    visiting.remove(&cell);
                    if evaluated.contains(&cell) {
                        continue;
                    }
                    evaluated.insert(cell);
                    let lookup = |reference: CellRef| {
                        self.values.get(&reference).cloned().unwrap_or(Value::Empty)
                    };
                    let value = recalc_cell_value(sheet, cell, &lookup);
                    self.values.insert(cell, value);
                }
            }
        }
        affected
    }
}

/// Evaluate one cell for the incremental cache, falling back to the imported
/// cached value when the formula cannot be parsed or named (mirrors
/// `workbook::evaluate_workbook`).
fn recalc_cell_value(sheet: &Sheet, cell: CellRef, lookup: &dyn Fn(CellRef) -> Value) -> Value {
    match sheet.cells.get(&cell) {
        None => Value::Empty,
        Some(raw) if raw.text => Value::Text(raw.raw.clone()),
        Some(raw) if !raw.is_formula() => parse_literal(&raw.raw),
        Some(raw) => {
            let cached = raw
                .cached_value
                .as_ref()
                .map(crate::CachedFormulaValue::to_value);
            match parse_formula(raw.raw[1..].trim()) {
                Ok(formula) => {
                    eval_context::set_active_cell(0, Some(cell));
                    let value = workbook::formula_result(eval_expr(&formula.root, lookup));
                    match value {
                        Value::Error(CalcError::Parse | CalcError::Name) => cached.unwrap_or(value),
                        other => other,
                    }
                }
                Err(error @ (CalcError::Parse | CalcError::Name)) => {
                    cached.unwrap_or(Value::Error(error))
                }
                Err(error) => Value::Error(error),
            }
        }
    }
}

type DepGraph = (
    HashMap<CellRef, HashSet<CellRef>>,
    HashMap<CellRef, HashSet<CellRef>>,
    Vec<(CellRange, CellRef)>,
);

fn dependency_graph(sheet: &Sheet) -> DepGraph {
    let mut dependencies = HashMap::new();
    let mut dependents: HashMap<CellRef, HashSet<CellRef>> = HashMap::new();
    let mut range_dependents: Vec<(CellRange, CellRef)> = Vec::new();
    // Occupied precedents per range, memoized: a COUNTIF column over one
    // range (#131) otherwise re-walks the range for every formula.
    let mut range_prec_cache: HashMap<(CellRef, CellRef), Vec<CellRef>> = HashMap::new();
    for (cell_ref, cell) in &sheet.cells {
        if !cell.is_formula() {
            dependencies.insert(*cell_ref, HashSet::new());
            continue;
        }
        let mut refs = HashSet::new();
        let mut ranges = Vec::new();
        if let Ok(formula) = parse_formula(cell.raw[1..].trim()) {
            collect_dep_targets(&formula.root, &mut refs, &mut ranges);
            // Literal same-sheet INDIRECT targets are real dependencies
            // for the incremental cache too (#127); the workbook rewrite
            // handles them in full evaluations, this keeps recalculate
            // ordering and affected-set reachability correct.
            collect_literal_indirect_targets(&formula.root, &sheet.name, &mut refs, &mut ranges);
            let mut inv_cells = HashSet::new();
            let mut inv_ranges = Vec::new();
            collect_invalidation_only_targets(
                &formula.root,
                &sheet.name,
                &mut inv_cells,
                &mut inv_ranges,
            );
            for dependency in inv_cells {
                dependents.entry(dependency).or_default().insert(*cell_ref);
            }
            for range in inv_ranges {
                range_dependents.push((range, *cell_ref));
            }
        }
        for dependency in &refs {
            dependents.entry(*dependency).or_default().insert(*cell_ref);
        }
        for range in ranges {
            range_dependents.push((range, *cell_ref));
            // Every occupied precedent in the range (literal or formula) is a
            // real dependency for ordering: cost is proportional to stored
            // cells in the range, never to its area. Omitting literal
            // precedents let a dependent evaluate in the same ready batch as
            // (and before) the changed literal it reads.
            let key = (range.start, range.end);
            let precedents = range_prec_cache
                .entry(key)
                .or_insert_with(|| {
                    sheet
                        .cells
                        .iter_range(range.start, range.end)
                        .map(|(dep, _)| *dep)
                        .collect()
                })
                .clone();
            for dep in precedents {
                refs.insert(dep);
            }
        }
        dependencies.insert(*cell_ref, refs);
    }
    (dependencies, dependents, range_dependents)
}

/// Literal same-sheet `INDIRECT` targets (unqualified or own-sheet
/// qualified, A1-style flag not statically false) as dependencies.
fn collect_literal_indirect_targets(
    e: &Expr,
    sheet_name: &str,
    cells: &mut HashSet<CellRef>,
    ranges: &mut Vec<CellRange>,
) {
    use workbook::indirect_rewrite::{literal_bool, literal_text};
    match e {
        Expr::Unary(inner) => collect_literal_indirect_targets(inner, sheet_name, cells, ranges),
        Expr::Binary { lhs, rhs, .. } => {
            collect_literal_indirect_targets(lhs, sheet_name, cells, ranges);
            collect_literal_indirect_targets(rhs, sheet_name, cells, ranges);
        }
        Expr::ArrayConst { rows } => {
            for row in rows {
                for elem in row {
                    collect_literal_indirect_targets(elem, sheet_name, cells, ranges);
                }
            }
        }
        Expr::Func { name, args } => {
            if matches!(
                name.as_str(),
                "ROW" | "COLUMN" | "FORMULATEXT" | "ISFORMULA"
            ) {
                return;
            }
            if matches!(name.as_str(), "ROWS" | "COLUMNS")
                && args.len() == 1
                && matches!(
                    &args[0],
                    Expr::Func { name: inner, .. } if inner == "INDIRECT"
                )
            {
                return;
            }
            if name == "IF" && (args.len() == 2 || args.len() == 3) {
                if let Some(taken) = literal_bool(&args[0]) {
                    collect_literal_indirect_targets(&args[0], sheet_name, cells, ranges);
                    if taken {
                        collect_literal_indirect_targets(&args[1], sheet_name, cells, ranges);
                    } else if let Some(false_branch) = args.get(2) {
                        collect_literal_indirect_targets(false_branch, sheet_name, cells, ranges);
                    }
                    return;
                }
            }
            if name == "INDIRECT"
                && !args.is_empty()
                && args.len() <= 2
                && (matches!(args.get(1), None | Some(Expr::Missing))
                    || matches!(args.get(1).and_then(literal_bool), Some(true)))
            {
                if let Some(text) = literal_text(&args[0]) {
                    if let Ok(parsed) = parse_formula(text.trim()) {
                        match &parsed.root {
                            Expr::Cell(cell) => {
                                cells.insert(*cell);
                            }
                            Expr::Range { start, end } | Expr::IndirectRange { start, end } => {
                                ranges.push(CellRange::new(*start, *end));
                            }
                            Expr::SheetCell { sheet, cell }
                                if sheet.eq_ignore_ascii_case(sheet_name) =>
                            {
                                cells.insert(*cell);
                            }
                            Expr::SheetRange { sheet, start, end }
                                if sheet.eq_ignore_ascii_case(sheet_name) =>
                            {
                                ranges.push(CellRange::new(*start, *end));
                            }
                            _ => {}
                        }
                    }
                }
            }
            for arg in args {
                collect_literal_indirect_targets(arg, sheet_name, cells, ranges);
            }
        }
        _ => {}
    }
}

fn collect_invalidation_only_targets(
    e: &Expr,
    sheet_name: &str,
    cells: &mut HashSet<CellRef>,
    ranges: &mut Vec<CellRange>,
) {
    match e {
        Expr::Unary(inner) => collect_invalidation_only_targets(inner, sheet_name, cells, ranges),
        Expr::Binary { lhs, rhs, .. } => {
            collect_invalidation_only_targets(lhs, sheet_name, cells, ranges);
            collect_invalidation_only_targets(rhs, sheet_name, cells, ranges);
        }
        Expr::ArrayConst { rows } => {
            for row in rows {
                for elem in row {
                    collect_invalidation_only_targets(elem, sheet_name, cells, ranges);
                }
            }
        }
        Expr::Func { name, args } if matches!(name.as_str(), "ISFORMULA" | "FORMULATEXT") => {
            for arg in args {
                match arg {
                    Expr::Cell(c) => {
                        cells.insert(*c);
                    }
                    Expr::Range { start, end } | Expr::IndirectRange { start, end } => {
                        ranges.push(CellRange::new(*start, *end));
                    }
                    Expr::Func { .. } => {
                        collect_literal_indirect_targets(arg, sheet_name, cells, ranges);
                        collect_dep_targets(arg, cells, ranges);
                    }
                    _ => {}
                }
            }
        }
        Expr::Func { args, .. } => {
            for arg in args {
                collect_invalidation_only_targets(arg, sheet_name, cells, ranges);
            }
        }
        _ => {}
    }
}
