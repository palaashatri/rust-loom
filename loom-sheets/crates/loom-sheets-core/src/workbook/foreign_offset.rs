//! `OFFSET` over another sheet becomes the range it names, so the foreign
//! overlay reads the right cells.

use super::substitute_foreign;
use crate::{Expr, Value};

fn is_foreign_offset(name: &str, args: &[Expr]) -> bool {
    name == "OFFSET"
        && matches!(
            args.first(),
            Some(Expr::SheetCell { .. } | Expr::SheetRange { .. })
        )
}

/// Whether any foreign `OFFSET` is left to resolve.
pub(super) fn is_used(expr: &Expr) -> bool {
    match expr {
        Expr::Func { name, args } => is_foreign_offset(name, args) || args.iter().any(is_used),
        Expr::Unary(inner) => is_used(inner),
        Expr::Binary { lhs, rhs, .. } => is_used(lhs) || is_used(rhs),
        Expr::ArrayConst { rows } => rows.iter().flatten().any(is_used),
        _ => false,
    }
}

/// Fold the calls whose offsets are literals; the rest wait for [`resolve`].
/// `root` is the formula's own expression, so a top-level area spills.
pub(super) fn fold(root: &Expr) -> Expr {
    shape_top(root, &|expr| match expr {
        Expr::Func { name, args } if is_foreign_offset(name, args) => named_range(args),
        _ => None,
    })
}

/// Evaluate the computed arguments of each foreign `OFFSET` with `value_of`,
/// then fold it. A range off the sheet stays as it is and reads `#REF!`.
/// `top` is true only for the formula's own root, where the area must spill.
pub(super) fn resolve(root: &Expr, top: bool, value_of: &dyn Fn(&Expr) -> Value) -> Expr {
    let call = |expr: &Expr| {
        let Expr::Func { name, args } = expr else {
            return None;
        };
        if !is_foreign_offset(name, args) {
            return None;
        }
        let mut literal = args.clone();
        for arg in literal.iter_mut().skip(1) {
            if matches!(arg, Expr::Missing) {
                continue;
            }
            *arg = match value_of(arg) {
                Value::Number(number) => Expr::Number(number),
                Value::Bool(flag) => Expr::Number(f64::from(u8::from(flag))),
                Value::Empty => Expr::Number(0.0),
                Value::Error(error) => return Some(Expr::Error(error)),
                _ => return None,
            };
        }
        named_range(&literal)
    };
    if top {
        shape_top(root, &call)
    } else {
        substitute_foreign(root, &call)
    }
}

/// A top-level area is the formula's result, so it must stay an array that
/// spills. TAKE of the whole area keeps the shape: the overlay sits at the top
/// of the address space, where a local OFFSET would fail its bounds check.
/// Nested foreign OFFSETs stay plain foreign ranges.
fn shape_top(root: &Expr, call: &dyn Fn(&Expr) -> Option<Expr>) -> Expr {
    if let Expr::Func { name, args } = root {
        if is_foreign_offset(name, args) {
            match call(root) {
                Some(Expr::SheetRange {
                    ref sheet,
                    start,
                    end,
                }) => {
                    let rows = start.row.max(end.row) - start.row.min(end.row) + 1;
                    let cols = start.col.max(end.col) - start.col.min(end.col) + 1;
                    return Expr::Func {
                        name: "TAKE".to_string(),
                        args: vec![
                            Expr::SheetRange {
                                sheet: sheet.clone(),
                                start,
                                end,
                            },
                            Expr::Number(f64::from(rows)),
                            Expr::Number(f64::from(cols)),
                        ],
                    };
                }
                Some(other) => return other,
                None => {}
            }
        }
    }
    substitute_foreign(root, call)
}

fn named_range(args: &[Expr]) -> Option<Expr> {
    let (sheet, base) = match args.first()? {
        Expr::SheetCell { sheet, cell } => (sheet, Expr::Cell(*cell)),
        Expr::SheetRange { sheet, start, end } => (
            sheet,
            Expr::Range {
                start: *start,
                end: *end,
            },
        ),
        _ => return None,
    };
    let mut local = args.to_vec();
    local[0] = base;
    let (start, end) = crate::eval::static_offset_range(&local)?;
    let sheet = sheet.clone();
    Some(if start == end {
        Expr::SheetCell { sheet, cell: start }
    } else {
        Expr::SheetRange { sheet, start, end }
    })
}
