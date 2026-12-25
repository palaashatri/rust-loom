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
pub(super) fn fold(root: &Expr) -> Expr {
    substitute_foreign(root, &|expr| match expr {
        Expr::Func { name, args } if is_foreign_offset(name, args) => named_range(args),
        _ => None,
    })
}

/// Evaluate the computed arguments of each foreign `OFFSET` with `value_of`,
/// then fold it. A range off the sheet stays as it is and reads `#REF!`.
pub(super) fn resolve(root: &Expr, value_of: &dyn Fn(&Expr) -> Value) -> Expr {
    substitute_foreign(root, &|expr| {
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
    })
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
