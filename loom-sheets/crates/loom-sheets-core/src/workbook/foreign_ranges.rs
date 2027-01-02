//! Rewriting foreign references into synthetic local ones: where they live,
//! what happens to a range too large to read, and the per-pass aggregate memo.

use std::cell::RefCell;
use std::collections::HashMap;

use super::is_reference_aware;
use crate::{CalcError, CellRef, Expr, Value};

/// Synthetic rows are handed out downwards from the top of the address space.
/// A sheet ends at `MAX_ROWS`, so nothing real is ever there.
#[derive(Default)]
pub(super) struct SyntheticCells {
    used: u32,
}

impl SyntheticCells {
    /// First row of a fresh block `height` rows tall, starting at column A.
    pub(super) fn claim(&mut self, height: u32) -> Option<u32> {
        let used = self.used.checked_add(height)?;
        let row = u32::MAX
            .checked_sub(used)
            .filter(|row| *row >= crate::MAX_ROWS)?;
        self.used = used;
        Some(row)
    }
}

/// Aggregates that skip empty cells, so a sparse block of the full shape
/// gives them the same answer as the real range.
const BLANK_AWARE: [&str; 8] = [
    "COUNTBLANK",
    "COUNTIF",
    "SUMIF",
    "AVERAGEIF",
    "COUNTIFS",
    "SUMIFS",
    "AVERAGEIFS",
    "MAXIFS",
];

fn is_range(expr: &Expr, name: &str, start: &CellRef, end: &CellRef) -> bool {
    matches!(expr, Expr::SheetRange { sheet, start: s, end: e }
        if sheet == name && s == start && e == end)
}

/// Whether every read of this range is by an aggregate that skips empty cells
/// or a function that only looks at the reference itself.
pub(super) fn only_blank_aware_consumers(
    root: &Expr,
    name: &str,
    start: &CellRef,
    end: &CellRef,
) -> bool {
    let ok = |arg: &Expr| only_blank_aware_consumers(arg, name, start, end);
    match root {
        Expr::SheetRange { .. } => !is_range(root, name, start, end),
        Expr::Unary(inner) => ok(inner),
        Expr::Binary { lhs, rhs, .. } => ok(lhs) && ok(rhs),
        Expr::Func { name: func, .. } if is_reference_aware(func) => true,
        Expr::Func { name: func, args } => {
            let safe = BLANK_AWARE.contains(&func.as_str())
                || func == "MINIFS"
                || SPARSE_AGGREGATES.contains(&func.as_str());
            args.iter()
                .all(|arg| (safe && is_range(arg, name, start, end)) || ok(arg))
        }
        Expr::ArrayConst { rows } => rows.iter().flatten().all(ok),
        _ => true,
    }
}

/// Functions that receive an error argument and may discard it.
const ERROR_HANDLERS: [&str; 10] = [
    "IF",
    "IFERROR",
    "IFNA",
    "IFS",
    "SWITCH",
    "CHOOSE",
    "ISERROR",
    "ISERR",
    "ISNA",
    "ERROR.TYPE",
];

/// Turn every use of an over-budget range into `#NUM!`. The error takes the
/// whole expression around the range with it, so nothing counts it as data,
/// up to the nearest function that handles errors.
pub(super) fn contain_over_budget(root: &Expr, ranges: &[(String, CellRef, CellRef)]) -> Expr {
    fn walk(node: &Expr, ranges: &[(String, CellRef, CellRef)]) -> (Expr, bool) {
        let failed = || (Expr::Error(CalcError::Num), true);
        match node {
            Expr::SheetRange { .. } => {
                if ranges.iter().any(|(n, s, e)| is_range(node, n, s, e)) {
                    failed()
                } else {
                    (node.clone(), false)
                }
            }
            Expr::Unary(inner) => match walk(inner, ranges) {
                (_, true) => failed(),
                (inner, false) => (Expr::Unary(Box::new(inner)), false),
            },
            Expr::Binary { lhs, op, rhs } => {
                let (lhs, left) = walk(lhs, ranges);
                let (rhs, right) = walk(rhs, ranges);
                if left || right {
                    return failed();
                }
                let (lhs, rhs) = (Box::new(lhs), Box::new(rhs));
                (Expr::Binary { lhs, op: *op, rhs }, false)
            }
            Expr::Func { name, .. } if is_reference_aware(name) => (node.clone(), false),
            Expr::Func { name, args }
                if matches!(name.as_str(), "ROWS" | "COLUMNS")
                    && args.len() == 1
                    && matches!(&args[0], Expr::SheetRange { .. }) =>
            {
                (node.clone(), false)
            }
            Expr::Func { name, args } => {
                let (args, tainted): (Vec<_>, Vec<_>) =
                    args.iter().map(|arg| walk(arg, ranges)).unzip();
                if !ERROR_HANDLERS.contains(&name.as_str()) && tainted.contains(&true) {
                    return failed();
                }
                let name = name.clone();
                (Expr::Func { name, args }, false)
            }
            Expr::ArrayConst { rows } => {
                let mut tainted = false;
                let rows = rows
                    .iter()
                    .map(|row| {
                        row.iter()
                            .map(|element| {
                                let (element, bad) = walk(element, ranges);
                                tainted |= bad;
                                element
                            })
                            .collect()
                    })
                    .collect();
                if tainted {
                    failed()
                } else {
                    (Expr::ArrayConst { rows }, false)
                }
            }
            other => (other.clone(), false),
        }
    }
    walk(root, ranges).0
}

/// Results of `SUM(Sheet!A:A)`-shaped calls within one evaluation pass.
pub(super) type AggregateMemo = RefCell<HashMap<(String, String, CellRef, CellRef), Value>>;

const MEMOIZABLE: [&str; 8] = [
    "SUM",
    "AVERAGE",
    "COUNT",
    "COUNTA",
    "COUNTBLANK",
    "MAX",
    "MIN",
    "PRODUCT",
];

/// Replace each aggregate of one over-budget foreign range with its value, computing it
/// with `evaluate` the first time.
pub(super) fn memoize_aggregates(
    root: &Expr,
    memo: &AggregateMemo,
    evaluate: &dyn Fn(&Expr) -> Value,
) -> Expr {
    substitute_foreign(root, &|expr| {
        let Expr::Func { name, args } = expr else {
            return None;
        };
        let [Expr::SheetRange { sheet, start, end }] = args.as_slice() else {
            return None;
        };
        // Smaller ranges are read in place and stay under the shared budget.
        if !MEMOIZABLE.contains(&name.as_str())
            || crate::eval_context::range_area(*start, *end)
                <= crate::eval_context::MAX_DENSE_RANGE_CELLS
        {
            return None;
        }
        let key = (name.clone(), sheet.to_lowercase(), *start, *end);
        let known = memo.borrow().get(&key).cloned();
        let value = known.unwrap_or_else(|| {
            let value = evaluate(expr);
            memo.borrow_mut().insert(key, value.clone());
            value
        });
        Some(Expr::Constant(value))
    })
}

/// Replace one foreign range node with a synthetic local range.
pub(super) fn substitute_range(
    root: &Expr,
    name: &str,
    start: &CellRef,
    end: &CellRef,
    new_start: CellRef,
    new_end: CellRef,
) -> Expr {
    substitute_range_with(
        root,
        name,
        start,
        end,
        Expr::Range {
            start: new_start,
            end: new_end,
        },
    )
}

/// Replace every foreign node `replace` claims, honouring reference-aware
/// functions and traversing array constants.
pub(super) fn substitute_foreign(root: &Expr, replace: &dyn Fn(&Expr) -> Option<Expr>) -> Expr {
    if let Some(replacement) = replace(root) {
        return replacement;
    }
    match root {
        Expr::Unary(inner) => Expr::Unary(Box::new(substitute_foreign(inner, replace))),
        Expr::Binary { lhs, op, rhs } => Expr::Binary {
            lhs: Box::new(substitute_foreign(lhs, replace)),
            rhs: Box::new(substitute_foreign(rhs, replace)),
            op: *op,
        },
        Expr::Func { name, .. } if is_reference_aware(name) => root.clone(),
        // #130 (surgical): ROWS/COLUMNS of a direct foreign reference
        // keep the original coordinates (see `collect_foreign_nodes`);
        // other arguments (SEQUENCE(foreign), ...) still substitute.
        Expr::Func { name, args }
            if matches!(name.as_str(), "ROWS" | "COLUMNS")
                && args.len() == 1
                && matches!(&args[0], Expr::SheetCell { .. } | Expr::SheetRange { .. }) =>
        {
            root.clone()
        }
        Expr::Func { name, args } => Expr::Func {
            name: name.clone(),
            args: args
                .iter()
                .map(|arg| substitute_foreign(arg, replace))
                .collect(),
        },
        Expr::ArrayConst { rows } => Expr::ArrayConst {
            rows: rows
                .iter()
                .map(|row| row.iter().map(|e| substitute_foreign(e, replace)).collect())
                .collect(),
        },
        other => other.clone(),
    }
}

/// Replace every matching foreign range node with `replacement`.
pub(super) fn substitute_range_with(
    root: &Expr,
    name: &str,
    start: &CellRef,
    end: &CellRef,
    replacement: Expr,
) -> Expr {
    substitute_foreign(root, &|expr| match expr {
        Expr::SheetRange {
            sheet,
            start: s,
            end: e,
        } if sheet == name && s == start && e == end => Some(replacement.clone()),
        _ => None,
    })
}

/// Functions whose result depends only on the flattened values of a range
/// argument, never on its shape or blank positions.
const SPARSE_AGGREGATES: [&str; 20] = [
    "SUM", "AVERAGE", "COUNT", "COUNTA", "MAX", "MIN", "PRODUCT", "SUMSQ", "GCD", "LCM", "STDEV.P",
    "STDEV.S", "STDEVP", "STDEV", "VAR.P", "VAR.S", "VARP", "VAR", "SUBTOTAL", "MEDIAN",
];

/// Sparse replacement only as a direct aggregate argument (or verbatim in a
/// reference-aware function); `None` keeps the dense `#NUM!` budget error.
pub(super) fn substitute_sparse_range(
    root: &Expr,
    name: &str,
    start: &CellRef,
    end: &CellRef,
    replacement: &Expr,
) -> Option<Expr> {
    fn walk(
        node: &Expr,
        parent: Option<&str>,
        name: &str,
        start: &CellRef,
        end: &CellRef,
        replacement: &Expr,
    ) -> Option<Expr> {
        match node {
            Expr::SheetRange {
                sheet,
                start: s,
                end: e,
            } if sheet == name && s == start && e == end => match parent {
                Some(func) if SPARSE_AGGREGATES.contains(&func) => Some(replacement.clone()),
                Some(func) if is_reference_aware(func) => Some(node.clone()),
                _ => None,
            },
            Expr::Unary(inner) => Some(Expr::Unary(Box::new(walk(
                inner,
                None,
                name,
                start,
                end,
                replacement,
            )?))),
            Expr::Binary { lhs, op, rhs } => Some(Expr::Binary {
                lhs: Box::new(walk(lhs, None, name, start, end, replacement)?),
                op: *op,
                rhs: Box::new(walk(rhs, None, name, start, end, replacement)?),
            }),
            Expr::Func { name: func, args } => {
                let mut out = Vec::with_capacity(args.len());
                for arg in args {
                    out.push(walk(arg, Some(func), name, start, end, replacement)?);
                }
                Some(Expr::Func {
                    name: func.clone(),
                    args: out,
                })
            }
            Expr::ArrayConst { rows } => {
                let mut out_rows = Vec::with_capacity(rows.len());
                for row in rows {
                    let mut out_row = Vec::with_capacity(row.len());
                    for elem in row {
                        out_row.push(walk(elem, None, name, start, end, replacement)?);
                    }
                    out_rows.push(out_row);
                }
                Some(Expr::ArrayConst { rows: out_rows })
            }
            other => Some(other.clone()),
        }
    }
    walk(root, None, name, start, end, replacement)
}

/// Replace one foreign cell node with a synthetic local cell.
pub(super) fn substitute_cell(root: &Expr, name: &str, cell: &CellRef, fresh: CellRef) -> Expr {
    substitute_foreign(root, &|expr| match expr {
        Expr::SheetCell { sheet, cell: c } if sheet == name && c == cell => Some(Expr::Cell(fresh)),
        _ => None,
    })
}
