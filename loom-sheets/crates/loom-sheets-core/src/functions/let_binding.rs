//! LET(name1, value1, [name2, value2, ...], calculation) (spike C). Names are
//! bound in order and each value sees the names bound before it. A name bound
//! twice in one LET is rejected when the formula is parsed, as Excel refuses it
//! on entry (see `repeats_a_name`). A value that is a reference stays a
//! reference, so ranges keep working. Any other value is computed once and bound
//! as a constant, so a volatile value such as RAND is drawn only once.

use crate::{eval_expr, CalcError, CellRef, Expr, Value};

type Lookup<'a> = &'a dyn Fn(CellRef) -> Value;

/// The names bound so far with their replacements. A LET binds each name once.
type Bindings = Vec<(String, Expr)>;

/// Most text bytes one LET may copy while it substitutes bound values. Cells
/// are charged to the operation budget; text is charged by length, because a
/// nested array binding repeats long text far more than its cell count shows.
const MAX_LET_TEXT_BYTES: usize = 16 * 1024 * 1024;

/// Text bytes copied so far by one LET evaluation.
#[derive(Default)]
struct TextCopies {
    used: usize,
}

impl TextCopies {
    /// Charge a copy of `expr` before it is made.
    fn charge(&mut self, expr: &Expr) -> Result<(), CalcError> {
        self.used = self.used.saturating_add(text_bytes(expr));
        if self.used > MAX_LET_TEXT_BYTES {
            return Err(CalcError::Value);
        }
        Ok(())
    }

    /// Charge the copy of a whole scope, every binding in it, before the copy is made.
    fn charge_scope(&mut self, bindings: &Bindings) -> Result<(), CalcError> {
        bindings
            .iter()
            .try_for_each(|(_, replacement)| self.charge(replacement))
    }
}

/// Text bytes an evaluated copy of `expr` would carry.
fn text_bytes(expr: &Expr) -> usize {
    match expr {
        Expr::Text(text) => text.len(),
        Expr::ArrayConst { rows } => rows.iter().flatten().map(text_bytes).sum(),
        Expr::Unary(inner) => text_bytes(inner),
        Expr::Binary { lhs, rhs, .. } => text_bytes(lhs) + text_bytes(rhs),
        Expr::Func { args, .. } => args.iter().map(text_bytes).sum(),
        Expr::Constant(value) => value_text_bytes(value),
        _ => 0,
    }
}

fn value_text_bytes(value: &Value) -> usize {
    match value {
        Value::Text(text) => text.len(),
        Value::Array(items, ..) => items.iter().map(value_text_bytes).sum(),
        _ => 0,
    }
}

/// Dispatch LET from the main evaluator.
pub(crate) fn eval_let_function(name: &str, args: &[Expr], lookup: Lookup) -> Option<Value> {
    if name != "LET" {
        return None;
    }
    Some(let_function(args, lookup))
}

fn let_function(args: &[Expr], lookup: Lookup) -> Value {
    // Name/value pairs followed by one calculation: an odd count of at least three.
    if args.len() < 3 || args.len().is_multiple_of(2) {
        return Value::Error(CalcError::Value);
    }
    let Some((calculation, pairs)) = args.split_last() else {
        return Value::Error(CalcError::Value);
    };
    let mut bindings: Bindings = Vec::new();
    let mut copies = TextCopies::default();
    for pair in pairs.chunks(2) {
        let Expr::Name(bound) = &pair[0] else {
            return Value::Error(CalcError::Value);
        };
        let value = substitute(&pair[1], &bindings, &mut copies);
        let replacement = if is_reference(&value) {
            value
        } else {
            Expr::Constant(eval_expr(&value, lookup))
        };
        bindings.push((bound.clone(), replacement));
    }
    eval_expr(&substitute(calculation, &bindings, &mut copies), lookup)
}

/// True when a LET in `expr`, at any depth, binds the same name twice. Excel refuses
/// such a formula on entry, so the parser rejects it even in a branch never evaluated.
pub(crate) fn repeats_a_name(expr: &Expr) -> bool {
    match expr {
        Expr::Func { name, args } => {
            (name == "LET" && bound_names_repeat(args)) || args.iter().any(repeats_a_name)
        }
        Expr::Unary(inner) => repeats_a_name(inner),
        Expr::Binary { lhs, rhs, .. } => repeats_a_name(lhs) || repeats_a_name(rhs),
        _ => false,
    }
}

/// Whether the names bound by one LET's argument list (name and value pairs, then
/// the calculation) include a name twice. Names are case-insensitive; the lexer
/// stores them in upper case, so an exact comparison is enough.
fn bound_names_repeat(args: &[Expr]) -> bool {
    let Some((_, pairs)) = args.split_last() else {
        return false;
    };
    let names: Vec<&String> = pairs
        .chunks(2)
        .filter_map(|pair| match pair.first() {
            Some(Expr::Name(name)) => Some(name),
            _ => None,
        })
        .collect();
    names
        .iter()
        .enumerate()
        .any(|(index, name)| names[..index].contains(name))
}

fn is_reference(expr: &Expr) -> bool {
    matches!(
        expr,
        Expr::Range { .. }
            | Expr::IndirectRange { .. }
            | Expr::Cell(_)
            | Expr::SheetRange { .. }
            | Expr::SheetCell { .. }
    )
}

/// How many array elements a copy of `expr` would carry.
fn array_cells(expr: &Expr) -> usize {
    match expr {
        Expr::ArrayConst { rows } => rows.iter().flatten().map(array_cells).sum(),
        Expr::Unary(inner) => array_cells(inner),
        Expr::Binary { lhs, rhs, .. } => array_cells(lhs) + array_cells(rhs),
        Expr::Func { args, .. } => args.iter().map(array_cells).sum(),
        // Evaluated bindings arrive as constants, arrays and all.
        Expr::Constant(value) => value_cells(value),
        _ => 1,
    }
}

fn value_cells(value: &Value) -> usize {
    match value {
        Value::Array(items, ..) => items.iter().map(value_cells).sum(),
        _ => 1,
    }
}

/// `expr` with every bound name replaced by its binding.
fn substitute(expr: &Expr, bindings: &Bindings, copies: &mut TextCopies) -> Expr {
    match expr {
        Expr::Name(name) => bindings
            .iter()
            .rev()
            .find(|(bound, _)| bound == name)
            .map_or_else(
                || expr.clone(),
                |(_, replacement)| {
                    // Array bindings can double at each step, so every copy is
                    // charged to the evaluation budget before it is made.
                    let charged = crate::eval_context::consume_ops(array_cells(replacement))
                        .and_then(|()| copies.charge(replacement));
                    match charged {
                        Ok(()) => replacement.clone(),
                        Err(error) => Expr::Error(error),
                    }
                },
            ),
        Expr::Unary(inner) => Expr::Unary(Box::new(substitute(inner, bindings, copies))),
        Expr::Binary { lhs, op, rhs } => Expr::Binary {
            lhs: Box::new(substitute(lhs, bindings, copies)),
            op: *op,
            rhs: Box::new(substitute(rhs, bindings, copies)),
        },
        Expr::Func { name, args } if name == "LET" => {
            match substitute_nested_let(args, bindings, copies) {
                Ok(args) => Expr::Func {
                    name: name.clone(),
                    args,
                },
                Err(error) => Expr::Error(error),
            }
        }
        Expr::Func { name, args } => Expr::Func {
            name: name.clone(),
            args: args
                .iter()
                .map(|arg| substitute(arg, bindings, copies))
                .collect(),
        },
        Expr::ArrayConst { rows } => Expr::ArrayConst {
            rows: rows
                .iter()
                .map(|row| {
                    row.iter()
                        .map(|e| substitute(e, bindings, copies))
                        .collect()
                })
                .collect(),
        },
        other => other.clone(),
    }
}

/// Substitute inside a LET nested in a value or calculation. Its own names are
/// kept as written: each of its values sees the outer bindings not yet
/// shadowed, and the names it binds hide outer bindings for the rest of it.
fn substitute_nested_let(
    args: &[Expr],
    bindings: &Bindings,
    copies: &mut TextCopies,
) -> Result<Vec<Expr>, CalcError> {
    let Some((calculation, pairs)) = args.split_last() else {
        return Ok(Vec::new());
    };
    // The scope is a copy of the outer bindings, even when no name in it is read.
    copies.charge_scope(bindings)?;
    let mut scope = bindings.clone();
    let mut out = Vec::with_capacity(args.len());
    for pair in pairs.chunks(2) {
        out.push(pair[0].clone());
        if let [_, value] = pair {
            out.push(substitute(value, &scope, copies));
        }
        if let Expr::Name(bound) = &pair[0] {
            scope.retain(|(earlier, _)| earlier != bound);
        }
    }
    out.push(substitute(calculation, &scope, copies));
    Ok(out)
}
