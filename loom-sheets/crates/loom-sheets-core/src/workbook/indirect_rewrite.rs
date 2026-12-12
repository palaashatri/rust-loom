//! Literal `INDIRECT` rewriting for the workbook evaluator (#127).
//!
//! Extracted from `workbook.rs` so that file stays under the code-size
//! budget. A literal (or `&`-concatenated-literal) `INDIRECT("Ref")`
//! argument becomes the static cell/range node it denotes — local
//! `Cell`/`Range` for same-sheet targets, `SheetCell`/`SheetRange` for
//! foreign ones — so the workbook dependency graph gains a real edge to
//! formula targets and evaluation ordering/cycle detection are correct
//! on the first pass. Unknown sheets and malformed qualified text
//! become `#REF!`; an `R1C1`-style literal `FALSE` second argument is
//! `#REF!` as the local evaluator already treated it.
//!
//! Dynamic arguments are left untouched here: the workbook's
//! `rewrite_dynamic_*` passes resolve them once their argument cells
//! have values (see `workbook::dynamic_indirect_replacement`).

use std::collections::HashMap;

use crate::{parse_formula, BinOp, CalcError, Expr, Value};

/// Rewrite every literal `INDIRECT` call in `root` (see module docs).
pub(crate) fn rewrite_literal_indirect(
    root: &Expr,
    names: &HashMap<String, usize>,
    active: usize,
) -> Expr {
    match root {
        Expr::Func { name, args } if name == "INDIRECT" => {
            if let Some(rewritten) = literal_indirect(root, names, active) {
                return rewritten;
            }
            Expr::Func {
                name: name.clone(),
                args: args
                    .iter()
                    .map(|arg| rewrite_literal_indirect(arg, names, active))
                    .collect(),
            }
        }
        Expr::Func { name, args } => Expr::Func {
            name: name.clone(),
            args: args
                .iter()
                .map(|arg| rewrite_literal_indirect(arg, names, active))
                .collect(),
        },
        Expr::Unary(inner) => Expr::Unary(Box::new(rewrite_literal_indirect(inner, names, active))),
        Expr::Binary { lhs, op, rhs } => Expr::Binary {
            lhs: Box::new(rewrite_literal_indirect(lhs, names, active)),
            rhs: Box::new(rewrite_literal_indirect(rhs, names, active)),
            op: *op,
        },
        Expr::ArrayConst { rows } => Expr::ArrayConst {
            rows: rows
                .iter()
                .map(|row| {
                    row.iter()
                        .map(|elem| rewrite_literal_indirect(elem, names, active))
                        .collect()
                })
                .collect(),
        },
        other => other.clone(),
    }
}

/// Classify one whole `INDIRECT` call; `None` leaves the call for the
/// dynamic rewrite passes (non-literal argument or second argument).
fn literal_indirect(call: &Expr, names: &HashMap<String, usize>, active: usize) -> Option<Expr> {
    let Expr::Func { name, args } = call else {
        return None;
    };
    if name != "INDIRECT" {
        return None;
    }
    if args.is_empty() || args.len() > 2 {
        return None;
    }
    if let Some(second) = args.get(1) {
        if !matches!(second, Expr::Missing) {
            match literal_bool(second)? {
                true => {}
                false => return Some(Expr::Error(CalcError::Ref)),
            }
        }
    }
    let text = literal_text(&args[0])?;
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Some(Expr::Error(CalcError::Ref));
    }
    match parse_formula(trimmed) {
        Ok(parsed) => match &parsed.root {
            Expr::Cell(cell) => Some(Expr::Cell(*cell)),
            Expr::Range { start, end } => Some(Expr::Range {
                start: *start,
                end: *end,
            }),
            Expr::SheetCell { sheet, cell } => match names.get(&sheet.to_ascii_lowercase()) {
                Some(&target) if target != active => Some(Expr::SheetCell {
                    sheet: sheet.clone(),
                    cell: *cell,
                }),
                Some(_) => Some(Expr::Cell(*cell)),
                None => Some(Expr::Error(CalcError::Ref)),
            },
            Expr::SheetRange { sheet, start, end } => {
                match names.get(&sheet.to_ascii_lowercase()) {
                    Some(&target) if target != active => Some(Expr::SheetRange {
                        sheet: sheet.clone(),
                        start: *start,
                        end: *end,
                    }),
                    Some(_) => Some(Expr::Range {
                        start: *start,
                        end: *end,
                    }),
                    None => Some(Expr::Error(CalcError::Ref)),
                }
            }
            _ => Some(Expr::Error(CalcError::Ref)),
        },
        Err(_) => Some(Expr::Error(CalcError::Ref)),
    }
}

/// The constant text `expr` denotes when it is a literal or a `&`
/// concatenation of literals, else `None` (a dynamic reference).
pub(crate) fn literal_text(expr: &Expr) -> Option<String> {
    match expr {
        Expr::Text(text) => Some(text.clone()),
        Expr::Number(n) => Some(Value::Number(*n).display()),
        Expr::Bool(b) => Some(if *b { "TRUE" } else { "FALSE" }.to_string()),
        Expr::Binary {
            lhs,
            op: BinOp::Concat,
            rhs,
        } => Some(format!("{}{}", literal_text(lhs)?, literal_text(rhs)?)),
        _ => None,
    }
}

/// The constant truth value of a literal second `INDIRECT` argument
/// (A1-style flag), else `None` when dynamic or not coercible as a literal.
pub(crate) fn literal_bool(expr: &Expr) -> Option<bool> {
    match expr {
        Expr::Bool(b) => Some(*b),
        Expr::Number(n) => Some(*n != 0.0),
        Expr::Text(text) => match text.trim().to_ascii_uppercase().as_str() {
            "TRUE" => Some(true),
            "FALSE" => Some(false),
            _ => None,
        },
        _ => None,
    }
}
