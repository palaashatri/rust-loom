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
        // Lazy branches stay dynamic: rewriting them would add dependencies
        // (and false cycles) for calls that may never run.
        Expr::Func { name, args } if matches!(name.as_str(), "IF" | "IFS" | "IFERROR" | "IFNA") => {
            let mut new_args = args.clone();
            if let Some(first) = new_args.first_mut() {
                *first = rewrite_literal_indirect(first, names, active);
            }
            Expr::Func {
                name: name.clone(),
                args: new_args,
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
            Expr::Range { start, end } => Some(Expr::IndirectRange {
                start: *start,
                end: *end,
            }),
            Expr::SheetCell { sheet, cell } => match names.get(&sheet.to_lowercase()) {
                Some(&target) if target != active => Some(Expr::SheetCell {
                    sheet: sheet.clone(),
                    cell: *cell,
                }),
                Some(_) => Some(Expr::Cell(*cell)),
                None => Some(Expr::Error(CalcError::Ref)),
            },
            Expr::SheetRange { sheet, start, end } => match names.get(&sheet.to_lowercase()) {
                Some(&target) if target != active => Some(Expr::SheetRange {
                    sheet: sheet.clone(),
                    start: *start,
                    end: *end,
                }),
                Some(_) => Some(Expr::IndirectRange {
                    start: *start,
                    end: *end,
                }),
                None => Some(Expr::Error(CalcError::Ref)),
            },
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

/// Rewrite every dynamic `INDIRECT` call in `parsed` whose argument now
/// resolves (against the just-completed pass's `results`) to a
/// sheet-qualified target, returning how many calls were rewritten.
pub(crate) fn rewrite_dynamic_indirect_targets(
    parsed: &mut HashMap<super::Node, crate::Formula>,
    sheets: &[crate::Sheet],
    names: &HashMap<String, usize>,
    results: &[HashMap<crate::CellRef, Value>],
) -> usize {
    let mut nodes: Vec<super::Node> = parsed.keys().cloned().collect();
    nodes.sort();
    let mut rewritten = 0usize;
    let mut rewritten_this_pass: std::collections::HashSet<super::Node> =
        std::collections::HashSet::new();
    for node in nodes {
        crate::eval_context::set_active_cell(node.0, Some(node.1));
        let (new_root, changed) = {
            let Some(formula) = parsed.get(&node) else {
                continue;
            };
            let root = formula.root.clone();
            rewrite_dynamic_indirect_expr(
                &root,
                node,
                sheets,
                names,
                results,
                parsed,
                &rewritten_this_pass,
            )
        };
        if changed > 0 {
            if let Some(formula) = parsed.get_mut(&node) {
                formula.root = new_root;
            }
            rewritten_this_pass.insert(node);
            rewritten += changed;
        }
    }
    rewritten
}

fn reads_depend_on_pending_indirect(
    seen: Option<&HashMap<super::Node, Value>>,
    sheets: &[crate::Sheet],
    names: &HashMap<String, usize>,
    results: &[HashMap<crate::CellRef, Value>],
    parsed: &HashMap<super::Node, crate::Formula>,
    rewritten_this_pass: &std::collections::HashSet<super::Node>,
) -> bool {
    seen.is_some_and(|seen| {
        seen.keys().any(|read| {
            depends_on_pending_indirect(*read, sheets, names, results, parsed, rewritten_this_pass)
        })
    })
}

fn rewrite_dynamic_indirect_expr(
    expr: &Expr,
    node: super::Node,
    sheets: &[crate::Sheet],
    names: &HashMap<String, usize>,
    results: &[HashMap<crate::CellRef, Value>],
    parsed: &HashMap<super::Node, crate::Formula>,
    rewritten_this_pass: &std::collections::HashSet<super::Node>,
) -> (Expr, usize) {
    let rw = |e: &Expr| {
        rewrite_dynamic_indirect_expr(e, node, sheets, names, results, parsed, rewritten_this_pass)
    };
    match expr {
        Expr::Func { name, args } if name == "LET" && args.len() >= 3 && args.len() % 2 == 1 => {
            rewrite_let_indirect(
                args,
                node,
                sheets,
                names,
                results,
                parsed,
                rewritten_this_pass,
            )
        }
        Expr::Func { name, args } if name == "IF" && (args.len() == 2 || args.len() == 3) => {
            let (cond, cond_changed) = rw(&args[0]);
            let (value, seen) =
                super::eval_workbook_node(sheets, names, results, node.0, &cond, true);
            let defer = cond_changed > 0
                || has_active_pending_indirect(&cond, node.0, sheets, names, results)
                || reads_depend_on_pending_indirect(
                    seen.as_ref(),
                    sheets,
                    names,
                    results,
                    parsed,
                    rewritten_this_pass,
                );
            let selected = if defer {
                None
            } else {
                match crate::functions_util::to_bool(value) {
                    Ok(true) => Some(1),
                    Ok(false) if args.len() == 3 => Some(2),
                    Ok(false) | Err(_) => None,
                }
            };
            let mut changed = cond_changed;
            let mut new_args = vec![cond, args[1].clone()];
            if args.len() == 3 {
                new_args.push(args[2].clone());
            }
            if let Some(index) = selected {
                let (rewritten, count) = rw(&args[index]);
                changed += count;
                new_args[index] = rewritten;
            }
            (
                Expr::Func {
                    name: name.clone(),
                    args: new_args,
                },
                changed,
            )
        }
        Expr::Func { name, args } if name == "IFS" && args.len() >= 2 => {
            let mut changed = 0usize;
            let mut new_args: Vec<Expr> = Vec::with_capacity(args.len());
            let mut decided = false;
            let mut index = 0usize;
            while index < args.len() {
                if decided || index + 1 >= args.len() {
                    new_args.push(args[index].clone());
                    index += 1;
                    continue;
                }
                let (cond, cond_changed) = rw(&args[index]);
                changed += cond_changed;
                let (value, seen) =
                    super::eval_workbook_node(sheets, names, results, node.0, &cond, true);
                let defer = cond_changed > 0
                    || has_active_pending_indirect(&cond, node.0, sheets, names, results)
                    || reads_depend_on_pending_indirect(
                        seen.as_ref(),
                        sheets,
                        names,
                        results,
                        parsed,
                        rewritten_this_pass,
                    );
                new_args.push(cond);
                if defer {
                    new_args.push(args[index + 1].clone());
                    decided = true;
                } else {
                    match crate::functions_util::to_bool(value) {
                        Ok(true) => {
                            let (rewritten, count) = rw(&args[index + 1]);
                            changed += count;
                            new_args.push(rewritten);
                            decided = true;
                        }
                        Ok(false) => new_args.push(args[index + 1].clone()),
                        Err(_) => {
                            new_args.push(args[index + 1].clone());
                            decided = true;
                        }
                    }
                }
                index += 2;
            }
            (
                Expr::Func {
                    name: name.clone(),
                    args: new_args,
                },
                changed,
            )
        }
        Expr::Func { name, args }
            if matches!(name.as_str(), "IFERROR" | "IFNA") && args.len() == 2 =>
        {
            let (head, head_changed) = rw(&args[0]);
            let (value, seen) =
                super::eval_workbook_node(sheets, names, results, node.0, &head, true);
            let defer = head_changed > 0
                || has_active_pending_indirect(&head, node.0, sheets, names, results)
                || reads_depend_on_pending_indirect(
                    seen.as_ref(),
                    sheets,
                    names,
                    results,
                    parsed,
                    rewritten_this_pass,
                );
            let mut changed = head_changed;
            let tail = if takes_fallback(name, &value) && !defer {
                let (rewritten, count) = rw(&args[1]);
                changed += count;
                rewritten
            } else {
                args[1].clone()
            };
            (
                Expr::Func {
                    name: name.clone(),
                    args: vec![head, tail],
                },
                changed,
            )
        }
        Expr::Func { name, args } if name == "INDIRECT" => {
            let mut changed = 0usize;
            let mut new_args = Vec::with_capacity(args.len());
            for arg in args {
                let (rewritten, count) = rw(arg);
                changed += count;
                new_args.push(rewritten);
            }
            let call = Expr::Func {
                name: name.clone(),
                args: new_args,
            };
            if let Some(replacement) = dynamic_indirect_replacement(
                &call,
                node,
                sheets,
                names,
                results,
                parsed,
                rewritten_this_pass,
            ) {
                return (replacement, changed + 1);
            }
            (call, changed)
        }
        Expr::Func { name, args } => {
            let mut changed = 0usize;
            let mut new_args = Vec::with_capacity(args.len());
            for arg in args {
                let (rewritten, count) = rw(arg);
                changed += count;
                new_args.push(rewritten);
            }
            (
                Expr::Func {
                    name: name.clone(),
                    args: new_args,
                },
                changed,
            )
        }
        Expr::Unary(inner) => {
            let (rewritten, changed) = rw(inner);
            (Expr::Unary(Box::new(rewritten)), changed)
        }
        Expr::Binary { lhs, op, rhs } => {
            let (l, lc) = rw(lhs);
            let (r, rc) = rw(rhs);
            (
                Expr::Binary {
                    lhs: Box::new(l),
                    op: *op,
                    rhs: Box::new(r),
                },
                lc + rc,
            )
        }
        Expr::ArrayConst { rows } => {
            let mut changed = 0usize;
            let new_rows = rows
                .iter()
                .map(|row| {
                    row.iter()
                        .map(|elem| {
                            let (rewritten, count) = rw(elem);
                            changed += count;
                            rewritten
                        })
                        .collect()
                })
                .collect();
            (Expr::ArrayConst { rows: new_rows }, changed)
        }
        other => (other.clone(), 0),
    }
}

fn rewrite_let_indirect(
    args: &[Expr],
    node: super::Node,
    sheets: &[crate::Sheet],
    names: &HashMap<String, usize>,
    results: &[HashMap<crate::CellRef, Value>],
    parsed: &HashMap<super::Node, crate::Formula>,
    rewritten_this_pass: &std::collections::HashSet<super::Node>,
) -> (Expr, usize) {
    let rw = |e: &Expr| {
        rewrite_dynamic_indirect_expr(e, node, sheets, names, results, parsed, rewritten_this_pass)
    };
    let Some((calculation, pairs)) = args.split_last() else {
        return (
            Expr::Func {
                name: "LET".to_string(),
                args: args.to_vec(),
            },
            0,
        );
    };
    let mut changed = 0usize;
    let mut new_args: Vec<Expr> = Vec::with_capacity(args.len());
    // Resolving INDIRECT evaluates bindings ahead of the LET, so a random one
    // is drawn here once and kept for both.
    let resolves_indirect = args.iter().any(contains_indirect);
    for pair in pairs.chunks(2) {
        let mut value = scope_indirect_args(&pair[1], &new_args);
        if resolves_indirect && is_random(&pair[1]) && !contains_indirect(&pair[1]) {
            // A LET needs at least one binding, so the first one stands alone.
            let bound = if new_args.is_empty() {
                pair[1].clone()
            } else {
                with_bindings(&pair[1], &new_args)
            };
            let (drawn, seen) =
                super::eval_workbook_node(sheets, names, results, node.0, &bound, true);
            if !has_active_pending_indirect(&bound, node.0, sheets, names, results)
                && !reads_depend_on_pending_indirect(
                    seen.as_ref(),
                    sheets,
                    names,
                    results,
                    parsed,
                    rewritten_this_pass,
                )
            {
                value = Expr::Constant(drawn);
            }
        }
        let (rewritten, count) = rw(&value);
        changed += count;
        new_args.push(pair[0].clone());
        new_args.push(rewritten);
    }
    let scoped = scope_indirect_args(calculation, &new_args);
    let (rewritten, count) = rw(&scoped);
    changed += count;
    new_args.push(rewritten);
    (
        Expr::Func {
            name: "LET".to_string(),
            args: new_args,
        },
        changed,
    )
}

/// `INDIRECT` is resolved before the LET runs, so an argument naming a
/// binding gets the bindings so far as its own LET. Every other use keeps the
/// name: substituting it would evaluate `RAND()` twice and grow chains
/// exponentially.
fn scope_indirect_args(expr: &Expr, bound: &[Expr]) -> Expr {
    let walk = |e: &Expr| scope_indirect_args(e, bound);
    match expr {
        Expr::Unary(inner) => Expr::Unary(Box::new(walk(inner))),
        Expr::Binary { lhs, op, rhs } => Expr::Binary {
            lhs: Box::new(walk(lhs)),
            op: *op,
            rhs: Box::new(walk(rhs)),
        },
        Expr::Func { name, args } if name == "INDIRECT" => Expr::Func {
            name: name.clone(),
            args: args
                .iter()
                .map(|arg| {
                    if !uses_binding(arg, bound) {
                        return walk(arg);
                    }
                    with_bindings(arg, bound)
                })
                .collect(),
        },
        // A nested LET hides an outer name from the point it rebinds it.
        Expr::Func { name, args } if name == "LET" && args.len() >= 3 => {
            let mut visible = bound.to_vec();
            let mut out = Vec::with_capacity(args.len());
            for pair in args.chunks(2) {
                if let [key, value] = pair {
                    out.push(key.clone());
                    out.push(scope_indirect_args(value, &visible));
                    visible = hide_name(&visible, key);
                } else {
                    out.push(scope_indirect_args(&pair[0], &visible));
                }
            }
            Expr::Func {
                name: name.clone(),
                args: out,
            }
        }
        Expr::Func { name, args } => {
            // A lazy function's test is evaluated on its own to pick the
            // branch, so it needs the bindings too.
            let lazy = matches!(name.as_str(), "IF" | "IFS" | "IFERROR" | "IFNA")
                && args.iter().any(contains_indirect);
            let args = args
                .iter()
                .enumerate()
                .map(|(at, arg)| {
                    let test = lazy && if name == "IFS" { at % 2 == 0 } else { at == 0 };
                    if test && !contains_indirect(arg) && uses_binding(arg, bound) {
                        with_bindings(arg, bound)
                    } else {
                        walk(arg)
                    }
                })
                .collect();
            Expr::Func {
                name: name.clone(),
                args,
            }
        }
        Expr::ArrayConst { rows } => Expr::ArrayConst {
            rows: rows
                .iter()
                .map(|row| row.iter().map(walk).collect())
                .collect(),
        },
        other => other.clone(),
    }
}

/// Whether `expr` draws a new random value each time it is evaluated.
fn is_random(expr: &Expr) -> bool {
    match expr {
        Expr::Unary(inner) => is_random(inner),
        Expr::Binary { lhs, rhs, .. } => is_random(lhs) || is_random(rhs),
        Expr::Func { name, args } => {
            matches!(name.as_str(), "RAND" | "RANDBETWEEN" | "RANDARRAY")
                || args.iter().any(is_random)
        }
        _ => false,
    }
}

/// `expr` as the calculation of a LET over `bound`.
fn with_bindings(expr: &Expr, bound: &[Expr]) -> Expr {
    let mut args = bound.to_vec();
    args.push(expr.clone());
    Expr::Func {
        name: "LET".to_string(),
        args,
    }
}

/// `bound` as seen by a LET that rebinds `key`. An outer binding that reads
/// `key` takes the value `key` had here, so the rebinding cannot change it: a
/// lexical alias keeps the value it was bound with.
fn hide_name(bound: &[Expr], key: &Expr) -> Vec<Expr> {
    let Expr::Name(hidden) = key else {
        return bound.to_vec();
    };
    let is_hidden = |pair: &[Expr]| matches!(pair.first(), Some(Expr::Name(n)) if n == hidden);
    let Some(value) = bound
        .chunks(2)
        .rev()
        .find(|pair| is_hidden(pair))
        .and_then(|pair| pair.get(1))
    else {
        return bound.to_vec();
    };
    bound
        .chunks(2)
        .filter(|pair| !is_hidden(pair))
        .flat_map(|pair| match pair {
            [key, value_expr] => vec![key.clone(), replace_name(value_expr, hidden, value)],
            _ => pair.to_vec(),
        })
        .collect()
}

/// `expr` with each read of `name` replaced by `with`. A nested LET that
/// rebinds `name` hides it from the parts after that binding.
fn replace_name(expr: &Expr, name: &str, with: &Expr) -> Expr {
    let walk = |e: &Expr| replace_name(e, name, with);
    match expr {
        Expr::Name(n) if n == name => with.clone(),
        Expr::Unary(inner) => Expr::Unary(Box::new(walk(inner))),
        Expr::Binary { lhs, op, rhs } => Expr::Binary {
            lhs: Box::new(walk(lhs)),
            op: *op,
            rhs: Box::new(walk(rhs)),
        },
        Expr::Func { name: func, args } if func == "LET" => {
            let mut hidden = false;
            let mut key_hides = false;
            let mut out = Vec::with_capacity(args.len());
            for (at, arg) in args.iter().enumerate() {
                let is_key = at % 2 == 0 && at + 1 < args.len();
                if is_key {
                    key_hides = matches!(arg, Expr::Name(n) if n == name);
                    out.push(arg.clone());
                    continue;
                }
                out.push(if hidden { arg.clone() } else { walk(arg) });
                if at % 2 == 1 && at + 1 < args.len() {
                    hidden |= key_hides;
                }
            }
            Expr::Func {
                name: func.clone(),
                args: out,
            }
        }
        Expr::Func { name: func, args } => Expr::Func {
            name: func.clone(),
            args: args.iter().map(walk).collect(),
        },
        Expr::ArrayConst { rows } => Expr::ArrayConst {
            rows: rows
                .iter()
                .map(|row| row.iter().map(walk).collect())
                .collect(),
        },
        other => other.clone(),
    }
}

fn contains_indirect(expr: &Expr) -> bool {
    match expr {
        Expr::Unary(inner) => contains_indirect(inner),
        Expr::Binary { lhs, rhs, .. } => contains_indirect(lhs) || contains_indirect(rhs),
        Expr::Func { name, args } => name == "INDIRECT" || args.iter().any(contains_indirect),
        _ => false,
    }
}

/// Whether `expr` reads any name in `bound` (LET's name/value pairs). A nested
/// LET reads outer names in its values and calculation, except where an
/// earlier name of that LET has rebound them.
fn uses_binding(expr: &Expr, bound: &[Expr]) -> bool {
    match expr {
        Expr::Name(name) => bound
            .chunks(2)
            .any(|pair| matches!(pair.first(), Some(Expr::Name(n)) if n == name)),
        Expr::Unary(inner) => uses_binding(inner, bound),
        Expr::Binary { lhs, rhs, .. } => uses_binding(lhs, bound) || uses_binding(rhs, bound),
        Expr::Func { name, args } if name == "LET" => let_reads_binding(args, bound),
        Expr::Func { args, .. } => args.iter().any(|arg| uses_binding(arg, bound)),
        _ => false,
    }
}

/// Whether a LET's `args` read a name of `bound`, honouring its own rebinding.
fn let_reads_binding(args: &[Expr], bound: &[Expr]) -> bool {
    let mut visible = bound.to_vec();
    for pair in args.chunks(2) {
        match pair {
            [key, value] => {
                if uses_binding(value, &visible) {
                    return true;
                }
                visible = hide_name(&visible, key);
            }
            [calculation] => return uses_binding(calculation, &visible),
            _ => {}
        }
    }
    false
}

/// Branch-aware check for whether `expr` can still evaluate an unrewritten
/// `INDIRECT` call on its taken path.
fn has_active_pending_indirect(
    expr: &Expr,
    sheet_idx: usize,
    sheets: &[crate::Sheet],
    names: &HashMap<String, usize>,
    results: &[HashMap<crate::CellRef, Value>],
) -> bool {
    match expr {
        Expr::Func { name, .. } if name == "INDIRECT" => true,
        Expr::Func { name, args } if name == "IF" && (args.len() == 2 || args.len() == 3) => {
            if has_active_pending_indirect(&args[0], sheet_idx, sheets, names, results) {
                return true;
            }
            let (value, _) =
                super::eval_workbook_node(sheets, names, results, sheet_idx, &args[0], false);
            match crate::functions_util::to_bool(value) {
                Ok(true) => {
                    has_active_pending_indirect(&args[1], sheet_idx, sheets, names, results)
                }
                Ok(false) if args.len() == 3 => {
                    has_active_pending_indirect(&args[2], sheet_idx, sheets, names, results)
                }
                _ => false,
            }
        }
        Expr::Func { name, args } if name == "IFS" && args.len() >= 2 => {
            let mut index = 0usize;
            while index + 1 < args.len() {
                if has_active_pending_indirect(&args[index], sheet_idx, sheets, names, results) {
                    return true;
                }
                let (value, _) = super::eval_workbook_node(
                    sheets,
                    names,
                    results,
                    sheet_idx,
                    &args[index],
                    false,
                );
                match crate::functions_util::to_bool(value) {
                    Ok(true) => {
                        return has_active_pending_indirect(
                            &args[index + 1],
                            sheet_idx,
                            sheets,
                            names,
                            results,
                        );
                    }
                    Ok(false) => index += 2,
                    Err(_) => return false,
                }
            }
            false
        }
        Expr::Func { name, args }
            if matches!(name.as_str(), "IFERROR" | "IFNA") && args.len() == 2 =>
        {
            if has_active_pending_indirect(&args[0], sheet_idx, sheets, names, results) {
                return true;
            }
            let (value, _) =
                super::eval_workbook_node(sheets, names, results, sheet_idx, &args[0], false);
            takes_fallback(name, &value)
                && has_active_pending_indirect(&args[1], sheet_idx, sheets, names, results)
        }
        Expr::Func { args, .. } => args
            .iter()
            .any(|arg| has_active_pending_indirect(arg, sheet_idx, sheets, names, results)),
        Expr::Unary(inner) => has_active_pending_indirect(inner, sheet_idx, sheets, names, results),
        Expr::Binary { lhs, rhs, .. } => {
            has_active_pending_indirect(lhs, sheet_idx, sheets, names, results)
                || has_active_pending_indirect(rhs, sheet_idx, sheets, names, results)
        }
        Expr::ArrayConst { rows } => rows.iter().any(|row| {
            row.iter()
                .any(|elem| has_active_pending_indirect(elem, sheet_idx, sheets, names, results))
        }),
        _ => false,
    }
}

/// Whether IFERROR / IFNA goes on to evaluate its second argument.
fn takes_fallback(name: &str, value: &Value) -> bool {
    match value {
        Value::Error(error) => name == "IFERROR" || *error == CalcError::NA,
        _ => false,
    }
}

fn depends_on_pending_indirect(
    target: super::Node,
    sheets: &[crate::Sheet],
    names: &HashMap<String, usize>,
    results: &[HashMap<crate::CellRef, Value>],
    parsed: &HashMap<super::Node, crate::Formula>,
    rewritten_this_pass: &std::collections::HashSet<super::Node>,
) -> bool {
    let mut visited: std::collections::HashSet<super::Node> = std::collections::HashSet::new();
    let mut stack = vec![target];
    let mut cache: super::RangeFormulaCache = HashMap::new();
    while let Some(current) = stack.pop() {
        if !visited.insert(current) {
            continue;
        }
        if rewritten_this_pass.contains(&current) {
            return true;
        }
        let Some(formula) = parsed.get(&current) else {
            continue;
        };
        if has_active_pending_indirect(&formula.root, current.0, sheets, names, results) {
            return true;
        }
        for dep in super::workbook_dep_edges(sheets, names, current.0, &formula.root, &mut cache) {
            stack.push(dep);
        }
    }
    false
}

fn dynamic_indirect_replacement(
    call: &Expr,
    node: super::Node,
    sheets: &[crate::Sheet],
    names: &HashMap<String, usize>,
    results: &[HashMap<crate::CellRef, Value>],
    parsed: &HashMap<super::Node, crate::Formula>,
    rewritten_this_pass: &std::collections::HashSet<super::Node>,
) -> Option<Expr> {
    let Expr::Func { args, .. } = call else {
        return None;
    };
    if args.is_empty() || args.len() > 2 {
        return None;
    }
    if let Some(second) = args.get(1) {
        if !matches!(second, Expr::Missing) {
            let (value, seen) =
                super::eval_workbook_node(sheets, names, results, node.0, second, true);
            if has_active_pending_indirect(second, node.0, sheets, names, results)
                || reads_depend_on_pending_indirect(
                    seen.as_ref(),
                    sheets,
                    names,
                    results,
                    parsed,
                    rewritten_this_pass,
                )
            {
                return None;
            }
            match crate::functions_util::to_bool(value) {
                Ok(true) => {}
                Ok(false) => return Some(Expr::Error(CalcError::Ref)),
                Err(_) => return None,
            }
        }
    }
    let (value, seen) = super::eval_workbook_node(sheets, names, results, node.0, &args[0], true);
    if has_active_pending_indirect(&args[0], node.0, sheets, names, results)
        || reads_depend_on_pending_indirect(
            seen.as_ref(),
            sheets,
            names,
            results,
            parsed,
            rewritten_this_pass,
        )
    {
        return None;
    }
    let text = crate::functions_util::to_text(value).ok()?;
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Some(Expr::Error(CalcError::Ref));
    }
    match parse_formula(trimmed) {
        Ok(parsed_ref) => match &parsed_ref.root {
            Expr::Cell(cell) => Some(Expr::Cell(*cell)),
            Expr::Range { start, end } => Some(Expr::IndirectRange {
                start: *start,
                end: *end,
            }),
            Expr::SheetCell { sheet, cell } => match names.get(&sheet.to_lowercase()) {
                Some(&target) if target != node.0 => Some(Expr::SheetCell {
                    sheet: sheet.clone(),
                    cell: *cell,
                }),
                Some(_) => Some(Expr::Cell(*cell)),
                None => Some(Expr::Error(CalcError::Ref)),
            },
            Expr::SheetRange { sheet, start, end } => match names.get(&sheet.to_lowercase()) {
                Some(&target) if target != node.0 => Some(Expr::SheetRange {
                    sheet: sheet.clone(),
                    start: *start,
                    end: *end,
                }),
                Some(_) => Some(Expr::IndirectRange {
                    start: *start,
                    end: *end,
                }),
                None => Some(Expr::Error(CalcError::Ref)),
            },
            _ => Some(Expr::Error(CalcError::Ref)),
        },
        Err(_) => Some(Expr::Error(CalcError::Ref)),
    }
}
