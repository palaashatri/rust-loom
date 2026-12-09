//! Multi-sheet workbook evaluation with cross-sheet references.
//!
//! `evaluate_workbook` generalizes the single-sheet topological evaluator to
//! a combined dependency graph over `(sheet, cell)` nodes. Foreign nodes such
//! as `Sheet2!A1` are rewritten to fresh synthetic locals backed by an
//! overlay map, so the existing scalar evaluator runs unchanged: no signature
//! churn, identical single-sheet semantics (including cycle handling).

use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, HashSet};

use crate::{
    collect_dep_targets, eval_context, eval_expr, parse_formula, parse_literal, BinOp, CalcError,
    CellRef, Expr, Sheet, Value,
};

/// A node in the combined workbook dependency graph.
type Node = (usize, CellRef);

/// Evaluate every sheet, resolving cross-sheet references across tabs.
/// Unknown sheet qualifiers evaluate to `#REF!`; empty foreign cells read as
/// empty. Sheets keep their input order in the returned vector.
pub fn evaluate_workbook(sheets: &[Sheet]) -> Vec<HashMap<CellRef, Value>> {
    let mut results: Vec<HashMap<CellRef, Value>> = vec![HashMap::new(); sheets.len()];
    if sheets.is_empty() {
        return results;
    }
    // First-wins sheet index by lowercased name.
    let mut names: HashMap<String, usize> = HashMap::new();
    for (index, sheet) in sheets.iter().enumerate() {
        names
            .entry(sheet.name.to_ascii_lowercase())
            .or_insert(index);
    }

    // First pass: literal cells (non-formula) on every sheet.
    let mut formula_cells: Vec<Node> = Vec::new();
    for (index, sheet) in sheets.iter().enumerate() {
        for (cell, raw) in &sheet.cells {
            if raw.is_formula() {
                formula_cells.push((index, *cell));
            } else if raw.text {
                // A literal-flagged cell is text, never a number or a bool:
                // `="00123"` must not become 123.
                results[index].insert(*cell, Value::Text(raw.raw.clone()));
            } else {
                results[index].insert(*cell, parse_literal(&raw.raw));
            }
        }
    }

    let _eval_guard = eval_context::enter_session(sheets, 0);
    // Parse every formula cell; failures record immediately like single-sheet.
    let mut parsed: HashMap<Node, crate::Formula> = HashMap::new();
    let mut deps: HashMap<Node, HashSet<Node>> = HashMap::new();
    for &(index, cell) in &formula_cells {
        let raw_body = sheets[index].raw(cell).unwrap()[1..].trim();
        let body = if sheets[index].named_ranges.is_empty() {
            raw_body.to_string()
        } else {
            crate::data_tools::expand_named_ranges_in_formula(raw_body, &sheets[index].named_ranges)
        };
        match parse_formula(&body) {
            Ok(mut formula) => {
                // Literal cross-sheet INDIRECT targets become the static
                // SheetCell/SheetRange nodes the foreign overlay below (and
                // the dependency edges) already understand.
                formula.root = rewrite_literal_cross_sheet_indirect(&formula.root, &names, index);
                let edges = workbook_dep_edges(sheets, &names, index, &formula.root);
                deps.insert((index, cell), edges);
                parsed.insert((index, cell), formula);
            }
            Err(error @ (CalcError::Parse | CalcError::Name)) => {
                let fallback = sheets[index]
                    .cells
                    .get(&cell)
                    .and_then(|c| c.cached_value.as_ref())
                    .map(crate::CachedFormulaValue::to_value);
                results[index].insert(cell, fallback.unwrap_or(Value::Error(error)));
            }
            Err(error) => {
                results[index].insert(cell, Value::Error(error));
            }
        }
    }
    // Ordinary formulas cannot change another formula's inputs during this
    // pass. Read snapshots are only needed when a dynamic-array formula can
    // spill into an otherwise blank cell after another formula read it.
    let mut track_spill_dependencies = parsed
        .values()
        .any(|formula| expression_may_spill(&formula.root));

    // Dynamic cross-sheet INDIRECT targets are only known once their
    // argument cells have values, so evaluation repeats in passes: after
    // each pass, `rewrite_dynamic_indirect_targets` resolves INDIRECT
    // arguments against that pass's results and rewrites resolved calls
    // to the static foreign nodes above, and the dependency graph is
    // rebuilt from the rewritten roots. Every continuing pass rewrites at
    // least one call, so passes are bounded by the number of INDIRECT
    // calls left after the literal rewrite. Arguments are read from the
    // preceding pass: a call whose argument depends on an unresolved
    // dynamic INDIRECT evaluates to an error there and is deferred to a
    // later pass rather than locked in, while formula-cell targets gain
    // real dependency edges (and therefore correct ordering and cycle
    // detection on the next pass). Once an argument evaluates cleanly to
    // sheet-qualified text the target is locked in permanently, so a
    // volatile argument (e.g. `RAND`/`RANDBETWEEN`) is evaluated once for
    // rewriting and is not re-rolled by later passes.
    let pre_pass_results = results.clone();
    let rewrite_pass_cap = parsed
        .values()
        .map(|formula| count_indirect_calls(&formula.root))
        .sum::<usize>();
    for pass in 0..=rewrite_pass_cap {
        if pass > 0 {
            results = pre_pass_results.clone();
            deps = parsed
                .iter()
                .map(|(&(index, cell), formula)| {
                    (
                        (index, cell),
                        workbook_dep_edges(sheets, &names, index, &formula.root),
                    )
                })
                .collect();
            track_spill_dependencies = parsed
                .values()
                .any(|formula| expression_may_spill(&formula.root));
            eval_context::clear_spilled_cells();
            eval_context::reset_ops();
        }

        // Iterative demand-driven resolution with an explicit stack: no recursion
        // depth limits on long fill-down chains. Roots run in sorted order and
        // dependency pushes are sorted, so resolution order is deterministic;
        // memo maps never drive control flow. Spill placement can invalidate
        // earlier reads, so evaluation runs in phases until no formula read a
        // changed cell (cap = formula count + 2; leftovers become #REF!).
        let mut reads: HashMap<Node, HashMap<Node, Value>> = HashMap::new();
        let mut placed: HashSet<Node> = HashSet::new();
        let mut claims: HashMap<Node, Node> = HashMap::new();
        let mut pending: Vec<Node> = parsed.keys().cloned().collect();
        pending.sort();
        let phase_cap = pending.len() + 2;
        let mut phases = 0usize;
        enum Frame {
            Expand(Node),
            Eval(Node),
        }
        loop {
            phases += 1;
            let rerun: HashSet<Node> = pending.iter().cloned().collect();
            // Clear spill targets owned by nodes about to re-run so shifted
            // areas leave no phantom values behind.
            let stale: Vec<Node> = claims
                .iter()
                .filter(|(_, owner)| rerun.contains(owner))
                .map(|(target, _)| *target)
                .collect();
            for target in stale {
                claims.remove(&target);
                placed.remove(&target);
                if target.0 < results.len() {
                    results[target.0].remove(&target.1);
                }
            }
            let mut evaluated: HashSet<Node> = HashSet::new();
            let mut visiting: HashSet<Node> = HashSet::new();
            let mut stack: Vec<Frame> = pending.iter().rev().cloned().map(Frame::Expand).collect();
            while let Some(frame) = stack.pop() {
                match frame {
                    Frame::Expand(node) => {
                        if evaluated.contains(&node) || !rerun.contains(&node) {
                            continue;
                        }
                        if !visiting.insert(node) {
                            // A DFS back-edge is proof that this formula belongs
                            // to a dependency cycle. Its dependents will propagate
                            // the same error through normal evaluation.
                            results[node.0].insert(node.1, Value::Error(CalcError::Circular));
                            evaluated.insert(node);
                            continue;
                        }
                        stack.push(Frame::Eval(node));
                        if let Some(depset) = deps.get(&node) {
                            let mut ordered: Vec<Node> = depset.iter().cloned().collect();
                            ordered.sort();
                            for dep in ordered.iter().rev() {
                                stack.push(Frame::Expand(*dep));
                            }
                        }
                    }
                    Frame::Eval(node) => {
                        visiting.remove(&node);
                        if evaluated.contains(&node) || !rerun.contains(&node) {
                            continue;
                        }
                        evaluated.insert(node);
                        if let Some(formula) = parsed.get(&node) {
                            eval_context::set_active_cell(node.0, Some(node.1));
                            let (mut value, seen) = eval_workbook_node(
                                sheets,
                                &names,
                                &results,
                                node.0,
                                &formula.root,
                                track_spill_dependencies,
                            );
                            if matches!(value, Value::Error(CalcError::Parse | CalcError::Name)) {
                                if let Some(cached) = sheets[node.0]
                                    .cells
                                    .get(&node.1)
                                    .and_then(|c| c.cached_value.as_ref())
                                {
                                    value = cached.to_value();
                                }
                            }
                            if let Some(seen) = seen {
                                reads.insert(node, seen);
                            }
                            place_spill(
                                sheets,
                                &mut results,
                                &mut claims,
                                &mut placed,
                                node,
                                &value,
                            );
                        }
                    }
                }
            }
            if !track_spill_dependencies {
                break;
            }
            // Dirty set: nodes whose recorded reads no longer match memo, plus
            // transitive readers of dirty nodes.
            let mut dirty: HashSet<Node> = HashSet::new();
            for (node, seen) in &reads {
                for (target, value) in seen {
                    let current = if target.0 < results.len() {
                        results[target.0]
                            .get(&target.1)
                            .cloned()
                            .unwrap_or(Value::Empty)
                    } else {
                        Value::Error(CalcError::Ref)
                    };
                    if current != *value {
                        dirty.insert(*node);
                        break;
                    }
                }
            }
            loop {
                let mut extra = Vec::new();
                for (node, seen) in &reads {
                    if dirty.contains(node) {
                        continue;
                    }
                    if seen.keys().any(|t| dirty.contains(t)) {
                        extra.push(*node);
                    }
                }
                if extra.is_empty() {
                    break;
                }
                for node in extra {
                    dirty.insert(node);
                }
            }
            // Only parsed formula nodes can re-run.
            pending = dirty
                .into_iter()
                .filter(|n| parsed.contains_key(n))
                .collect();
            pending.sort();
            if pending.is_empty() {
                break;
            }
            if phases >= phase_cap {
                for node in &pending {
                    results[node.0].insert(node.1, Value::Error(CalcError::Ref));
                    // Drop spill targets owned by nodes that never converged so
                    // no phantom values linger on empty cells.
                    let owned: Vec<Node> = claims
                        .iter()
                        .filter(|(_, owner)| *owner == node)
                        .map(|(target, _)| *target)
                        .collect();
                    for target in owned {
                        claims.remove(&target);
                        placed.remove(&target);
                        if target.0 < results.len() {
                            results[target.0].remove(&target.1);
                        }
                    }
                }
                break;
            }
        }
        eval_context::reset_ops();
        if rewrite_dynamic_indirect_targets(&mut parsed, sheets, &names, &results) == 0 {
            break;
        }
    }

    results
}

/// Dependency edges of one formula: local formula cells/ranges on its own
/// sheet plus formula cells behind every foreign single/range node.
fn workbook_dep_edges(
    sheets: &[Sheet],
    names: &HashMap<String, usize>,
    index: usize,
    root: &Expr,
) -> HashSet<Node> {
    let mut local = HashSet::new();
    let mut local_ranges = Vec::new();
    collect_dep_targets(root, &mut local, &mut local_ranges);
    let mut edges: HashSet<Node> = HashSet::new();
    for dep in local {
        if sheets[index]
            .cells
            .get(&dep)
            .map(|c| c.is_formula())
            .unwrap_or(false)
        {
            edges.insert((index, dep));
        }
    }
    for range in local_ranges {
        for (dep, _) in sheets[index]
            .cells
            .iter_range_formulas(range.start, range.end)
        {
            edges.insert((index, *dep));
        }
    }
    let mut foreign_ranges: Vec<(String, CellRef, CellRef)> = Vec::new();
    let mut foreign_singles: Vec<(String, CellRef)> = Vec::new();
    collect_foreign_nodes(root, &mut foreign_ranges, &mut foreign_singles);
    for (name, dep) in foreign_singles {
        if let Some(&target) = names.get(&name.to_ascii_lowercase()) {
            if sheets[target]
                .cells
                .get(&dep)
                .map(|c| c.is_formula())
                .unwrap_or(false)
            {
                edges.insert((target, dep));
            }
        }
    }
    for (name, start, end) in foreign_ranges {
        if let Some(&target) = names.get(&name.to_ascii_lowercase()) {
            for (dep, _) in sheets[target].cells.iter_range_formulas(start, end) {
                edges.insert((target, *dep));
            }
        }
    }
    edges
}

/// Evaluate one formula node: foreign references resolve from the current
/// memo through a synthetic-cell overlay, then the plain scalar evaluator
/// runs. Returns the value plus every memo cell read (local and foreign) so
/// the phase driver can detect cells invalidated by later spill placement.
fn eval_workbook_node(
    sheets: &[Sheet],
    names: &HashMap<String, usize>,
    results: &[HashMap<CellRef, Value>],
    index: usize,
    root: &Expr,
    track_reads: bool,
) -> (Value, Option<HashMap<Node, Value>>) {
    let seen = track_reads.then(|| RefCell::new(HashMap::<Node, Value>::new()));
    let mut range_blocks: Vec<(String, CellRef, CellRef)> = Vec::new();
    let mut single_cells: Vec<(String, CellRef)> = Vec::new();
    collect_foreign_nodes(root, &mut range_blocks, &mut single_cells);
    if range_blocks.is_empty() && single_cells.is_empty() {
        let lookup = |cell: CellRef| -> Value {
            let value = results[index].get(&cell).cloned().unwrap_or(Value::Empty);
            if let Some(seen) = &seen {
                seen.borrow_mut().insert((index, cell), value.clone());
            }
            value
        };
        let value = formula_result(eval_expr(root, &lookup));
        return (value, seen.map(RefCell::into_inner));
    }
    // Resolve every foreign cell up front.
    let mut overlay: HashMap<CellRef, Value> = HashMap::new();
    let mut taken: BTreeSet<(u32, u32)> =
        sheets[index].cells.keys().map(|c| (c.row, c.col)).collect();
    let mut rewritten = root.clone();
    for (name, start, end) in range_blocks {
        let (min_row, max_row, min_col, max_col) =
            if let Some(&target) = names.get(&name.to_ascii_lowercase()) {
                if let Some((u_min_c, u_min_r, u_max_c, u_max_r)) = sheets[target].used_range() {
                    let r0 = start.row.min(end.row).max(u_min_r);
                    let r1 = start.row.max(end.row).min(u_max_r);
                    let c0 = start.col.min(end.col).max(u_min_c);
                    let c1 = start.col.max(end.col).min(u_max_c);
                    if r0 > r1 || c0 > c1 {
                        (0, 0, 0, 0)
                    } else {
                        (r0, r1, c0, c1)
                    }
                } else {
                    (0, 0, 0, 0)
                }
            } else {
                return (Value::Error(CalcError::Ref), seen.map(RefCell::into_inner));
            };
        let height = (max_row - min_row + 1) as usize;
        let width = (max_col - min_col + 1) as usize;
        if height.saturating_mul(width) > eval_context::MAX_DENSE_RANGE_CELLS {
            return (Value::Error(CalcError::Num), seen.map(RefCell::into_inner));
        }
        let (block_row, block_col) = claim_block(&mut taken, width, height);
        for dr in 0..height {
            for dc in 0..width {
                let row = min_row + dr as u32;
                let col = min_col + dc as u32;
                let value = resolve_foreign(names, results, &name, CellRef { row, col });
                if let (Some(seen), Some(&target)) = (&seen, names.get(&name.to_ascii_lowercase()))
                {
                    seen.borrow_mut()
                        .insert((target, CellRef { row, col }), value.clone());
                }
                overlay.insert(
                    CellRef {
                        row: block_row + dr as u32,
                        col: block_col + dc as u32,
                    },
                    value,
                );
            }
        }
        let new_start = CellRef {
            row: block_row,
            col: block_col,
        };
        let new_end = CellRef {
            row: block_row + height as u32 - 1,
            col: block_col + width as u32 - 1,
        };
        rewritten = substitute_range(&rewritten, &name, &start, &end, new_start, new_end);
    }
    for (name, cell) in single_cells {
        // Substitution replaces every matching node at once, so a repeated
        // cell simply finds nothing left to replace on later passes.
        let value = resolve_foreign(names, results, &name, cell);
        if let (Some(seen), Some(&target)) = (&seen, names.get(&name.to_ascii_lowercase())) {
            seen.borrow_mut().insert((target, cell), value.clone());
        }
        let fresh = claim_cell(&mut taken);
        overlay.insert(fresh, value);
        rewritten = substitute_cell(&rewritten, &name, &cell, fresh);
    }
    let lookup = |cell: CellRef| -> Value {
        if let Some(value) = overlay.get(&cell) {
            return value.clone();
        }
        let value = results[index].get(&cell).cloned().unwrap_or(Value::Empty);
        if let Some(seen) = &seen {
            seen.borrow_mut().insert((index, cell), value.clone());
        }
        value
    };
    eval_context::set_temp_overlay(overlay.keys().copied());
    let value = formula_result(eval_expr(&rewritten, &lookup));
    eval_context::clear_temp_overlay();
    (value, seen.map(RefCell::into_inner))
}

/// What a formula cell shows: a formula that only points at a blank cell
/// (`=C7`) is 0, as in Excel, not a blank that falls back to its own text.
pub(crate) fn formula_result(value: Value) -> Value {
    if matches!(value, Value::Empty) {
        Value::Number(0.0)
    } else {
        value
    }
}

/// Check whether a formula tree contains an operation that can return a
/// dynamic array. This is deliberately conservative: it also enables spill
/// tracking for array functions nested inside scalar functions.
fn expression_may_spill(expr: &Expr) -> bool {
    match expr {
        Expr::Unary(inner) => expression_may_spill(inner),
        Expr::Binary { lhs, rhs, .. } => expression_may_spill(lhs) || expression_may_spill(rhs),
        Expr::Func { name, args } => {
            crate::functions::ARRAY_RESULT_FUNCTIONS
                .iter()
                .any(|array_function| name.eq_ignore_ascii_case(array_function))
                || args.iter().any(expression_may_spill)
        }
        _ => false,
    }
}

/// Read a foreign cell: evaluated value when available, empty for blank
/// cells, `#REF!` for unknown sheets.
fn resolve_foreign(
    names: &HashMap<String, usize>,
    results: &[HashMap<CellRef, Value>],
    name: &str,
    cell: CellRef,
) -> Value {
    match names.get(&name.to_ascii_lowercase()) {
        Some(&target) => results[target].get(&cell).cloned().unwrap_or(Value::Empty),
        None => Value::Error(CalcError::Ref),
    }
}

/// Store one node's value, spilling array results into neighboring empty
/// cells. Every spill target must be free of raw content and of other
/// owners' claims; otherwise the owner becomes `#SPILL!` and nothing is
/// placed. All checks run before any claim so a blocked spill leaves no
/// partial footprint.
fn place_spill(
    sheets: &[Sheet],
    results: &mut [HashMap<CellRef, Value>],
    claims: &mut HashMap<Node, Node>,
    placed: &mut HashSet<Node>,
    owner: Node,
    value: &Value,
) {
    let (values, rows, cols) = match value {
        Value::Array(values, rows, cols) => (values, *rows, *cols),
        _ => {
            results[owner.0].insert(owner.1, value.clone());
            return;
        }
    };
    if rows == 0 || cols == 0 || values.is_empty() {
        results[owner.0].insert(owner.1, value.clone());
        return;
    }
    let mut targets: Vec<(Node, Value)> = Vec::new();
    let mut blocked = false;
    for dr in 0..rows {
        for dc in 0..cols {
            if dr == 0 && dc == 0 {
                continue;
            }
            let (Some(row), Some(col)) = (
                owner.1.row.checked_add(dr as u32),
                owner.1.col.checked_add(dc as u32),
            ) else {
                blocked = true;
                break;
            };
            let cell = CellRef { row, col };
            let target = (owner.0, cell);
            let occupied = sheets[owner.0]
                .raw(cell)
                .map(|raw| !raw.trim().is_empty())
                .unwrap_or(false);
            let claimed = claims.get(&target).map(|o| *o != owner).unwrap_or(false);
            if occupied || claimed {
                blocked = true;
                break;
            }
            let element = values.get(dr * cols + dc).cloned().unwrap_or(Value::Empty);
            targets.push((target, element));
        }
        if blocked {
            break;
        }
    }
    if blocked {
        results[owner.0].insert(owner.1, Value::Error(CalcError::Spill));
        return;
    }
    results[owner.0].insert(owner.1, value.clone());
    for (target, element) in targets {
        claims.insert(target, owner);
        placed.insert(target);
        eval_context::record_spilled_cell(target.0, target.1);
        results[target.0].insert(target.1, element);
    }
}

/// Claim one address absent from the sheet for synthetic overlay use.
fn claim_cell(taken: &mut BTreeSet<(u32, u32)>) -> CellRef {
    let (row, col) = claim_block(taken, 1, 1);
    CellRef { row, col }
}

/// Claim a `width` x `height` block absent from the sheet, scanning down
/// from the top of the address space (collisions are near-impossible and
/// the scan terminates on the first free block).
fn claim_block(taken: &mut BTreeSet<(u32, u32)>, width: usize, height: usize) -> (u32, u32) {
    let width = width.max(1) as u32;
    let height = height.max(1) as u32;
    let mut row = u32::MAX.saturating_sub(height);
    loop {
        let mut col: u32 = 0;
        loop {
            // Keep col + dc in bounds for every dc below.
            if col > u32::MAX - width {
                break;
            }
            let free =
                (0..height).all(|dr| (0..width).all(|dc| !taken.contains(&(row + dr, col + dc))));
            if free {
                for dr in 0..height {
                    for dc in 0..width {
                        taken.insert((row + dr, col + dc));
                    }
                }
                return (row, col);
            }
            match col.checked_add(width) {
                Some(next) => col = next,
                None => break,
            }
        }
        match row.checked_sub(height) {
            Some(prev) => row = prev,
            None => return (u32::MAX.saturating_sub(height), 0),
        }
    }
}

/// Collect every foreign cell touched by an expression, ranges expanded.
#[cfg(test)]
fn collect_foreign_refs(root: &Expr) -> Vec<(String, CellRef)> {
    let mut ranges = Vec::new();
    let mut singles = Vec::new();
    collect_foreign_nodes(root, &mut ranges, &mut singles);
    let mut out = singles;
    for (name, start, end) in ranges {
        for row in start.row.min(end.row)..=start.row.max(end.row) {
            for col in start.col.min(end.col)..=start.col.max(end.col) {
                out.push((name.clone(), CellRef { row, col }));
            }
        }
    }
    out
}

/// Collect foreign range and single-cell nodes with their sheet names.
fn collect_foreign_nodes(
    root: &Expr,
    ranges: &mut Vec<(String, CellRef, CellRef)>,
    singles: &mut Vec<(String, CellRef)>,
) {
    match root {
        Expr::SheetCell { sheet, cell } => singles.push((sheet.clone(), *cell)),
        Expr::SheetRange { sheet, start, end } => ranges.push((sheet.clone(), *start, *end)),
        Expr::Unary(inner) => collect_foreign_nodes(inner, ranges, singles),
        Expr::Binary { lhs, rhs, .. } => {
            collect_foreign_nodes(lhs, ranges, singles);
            collect_foreign_nodes(rhs, ranges, singles);
        }
        Expr::Func { args, .. } => {
            for arg in args {
                collect_foreign_nodes(arg, ranges, singles);
            }
        }
        _ => {}
    }
}

/// Rewrite literal cross-sheet `INDIRECT("Sheet!Ref")` calls into the static
/// `SheetCell`/`SheetRange` nodes the workbook overlay resolves, applying the
/// same used-range intersection and dense budgets as a typed cross-sheet
/// reference. Only a string literal (or a `&` concatenation of literals)
/// qualifies, and a present second argument must be a literal true A1-style.
/// Malformed sheet-qualified text and unknown sheet names become `#REF!`.
///
/// Dynamic (non-literal) arguments are left untouched here: same-sheet
/// dynamic targets keep resolving through `functions_util::indirect_target`,
/// while cross-sheet dynamic targets are rewritten by
/// `rewrite_dynamic_indirect_targets` once a pass has produced their
/// argument values. Own-sheet qualified literals are also left untouched
/// so their sparse occupied-range aggregation path is preserved.
fn rewrite_literal_cross_sheet_indirect(
    root: &Expr,
    names: &HashMap<String, usize>,
    active: usize,
) -> Expr {
    match root {
        Expr::Func { name, args } if name == "INDIRECT" => {
            if let Some(rewritten) = literal_cross_sheet_indirect(root, names, active) {
                return rewritten;
            }
            Expr::Func {
                name: name.clone(),
                args: args
                    .iter()
                    .map(|arg| rewrite_literal_cross_sheet_indirect(arg, names, active))
                    .collect(),
            }
        }
        Expr::Func { name, args } => Expr::Func {
            name: name.clone(),
            args: args
                .iter()
                .map(|arg| rewrite_literal_cross_sheet_indirect(arg, names, active))
                .collect(),
        },
        Expr::Unary(inner) => Expr::Unary(Box::new(rewrite_literal_cross_sheet_indirect(
            inner, names, active,
        ))),
        Expr::Binary { lhs, op, rhs } => Expr::Binary {
            lhs: Box::new(rewrite_literal_cross_sheet_indirect(lhs, names, active)),
            rhs: Box::new(rewrite_literal_cross_sheet_indirect(rhs, names, active)),
            op: *op,
        },
        Expr::ArrayConst { rows } => Expr::ArrayConst {
            rows: rows
                .iter()
                .map(|row| {
                    row.iter()
                        .map(|elem| rewrite_literal_cross_sheet_indirect(elem, names, active))
                        .collect()
                })
                .collect(),
        },
        other => other.clone(),
    }
}

/// Classify one whole `INDIRECT` call; see
/// [`rewrite_literal_cross_sheet_indirect`] for the rules. `None` leaves the
/// call on the existing local `INDIRECT` path.
fn literal_cross_sheet_indirect(
    call: &Expr,
    names: &HashMap<String, usize>,
    active: usize,
) -> Option<Expr> {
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
                false => {
                    let text = literal_text(&args[0])?;
                    return text
                        .trim()
                        .contains('!')
                        .then_some(Expr::Error(CalcError::Ref));
                }
            }
        }
    }
    let text = literal_text(&args[0])?;
    let trimmed = text.trim();
    if !trimmed.contains('!') {
        return None;
    }
    match parse_formula(trimmed) {
        Ok(parsed) => match &parsed.root {
            Expr::SheetCell { sheet, cell } => match names.get(&sheet.to_ascii_lowercase()) {
                Some(&target) if target != active => Some(Expr::SheetCell {
                    sheet: sheet.clone(),
                    cell: *cell,
                }),
                Some(_) => None,
                None => Some(Expr::Error(CalcError::Ref)),
            },
            Expr::SheetRange { sheet, start, end } => {
                match names.get(&sheet.to_ascii_lowercase()) {
                    Some(&target) if target != active => Some(Expr::SheetRange {
                        sheet: sheet.clone(),
                        start: *start,
                        end: *end,
                    }),
                    Some(_) => None,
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
fn literal_text(expr: &Expr) -> Option<String> {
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
fn literal_bool(expr: &Expr) -> Option<bool> {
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

/// Number of `INDIRECT` calls anywhere in `expr` (rewrite-pass budget).
fn count_indirect_calls(expr: &Expr) -> usize {
    match expr {
        Expr::Func { name, args } => {
            usize::from(name == "INDIRECT") + args.iter().map(count_indirect_calls).sum::<usize>()
        }
        Expr::Unary(inner) => count_indirect_calls(inner),
        Expr::Binary { lhs, rhs, .. } => count_indirect_calls(lhs) + count_indirect_calls(rhs),
        Expr::ArrayConst { rows } => rows
            .iter()
            .flat_map(|row| row.iter())
            .map(count_indirect_calls)
            .sum(),
        _ => 0,
    }
}

/// Rewrite every dynamic `INDIRECT` call in `parsed` whose argument now
/// resolves (against the just-completed pass's `results`) to a
/// sheet-qualified target, returning how many calls were rewritten. See
/// the pass-loop comment in [`evaluate_workbook`] for locking/deferral
/// semantics. Calls are visited in sorted node order for determinism.
fn rewrite_dynamic_indirect_targets(
    parsed: &mut HashMap<Node, crate::Formula>,
    sheets: &[Sheet],
    names: &HashMap<String, usize>,
    results: &[HashMap<CellRef, Value>],
) -> usize {
    let mut nodes: Vec<Node> = parsed.keys().cloned().collect();
    nodes.sort();
    let mut rewritten = 0usize;
    for node in nodes {
        eval_context::set_active_cell(node.0, Some(node.1));
        let (new_root, changed) = {
            let Some(formula) = parsed.get(&node) else {
                continue;
            };
            rewrite_dynamic_indirect_expr(&formula.root, node, sheets, names, results)
        };
        if changed > 0 {
            if let Some(formula) = parsed.get_mut(&node) {
                formula.root = new_root;
            }
            rewritten += changed;
        }
    }
    rewritten
}

/// Children-first rewrite of one expression tree: nested `INDIRECT` calls
/// in an argument become static nodes first, so the outer call's argument
/// can then be evaluated through the workbook overlay in the same sweep.
fn rewrite_dynamic_indirect_expr(
    expr: &Expr,
    node: Node,
    sheets: &[Sheet],
    names: &HashMap<String, usize>,
    results: &[HashMap<CellRef, Value>],
) -> (Expr, usize) {
    match expr {
        Expr::Func { name, args } => {
            let mut changed = 0usize;
            let new_args: Vec<Expr> = args
                .iter()
                .map(|arg| {
                    let (rewritten, count) =
                        rewrite_dynamic_indirect_expr(arg, node, sheets, names, results);
                    changed += count;
                    rewritten
                })
                .collect();
            let candidate = Expr::Func {
                name: name.clone(),
                args: new_args,
            };
            if name == "INDIRECT" {
                if let Some(replacement) =
                    dynamic_indirect_replacement(&candidate, node, sheets, names, results)
                {
                    return (replacement, changed + 1);
                }
            }
            (candidate, changed)
        }
        Expr::Unary(inner) => {
            let (rewritten, changed) =
                rewrite_dynamic_indirect_expr(inner, node, sheets, names, results);
            (Expr::Unary(Box::new(rewritten)), changed)
        }
        Expr::Binary { lhs, op, rhs } => {
            let (new_lhs, left) = rewrite_dynamic_indirect_expr(lhs, node, sheets, names, results);
            let (new_rhs, right) = rewrite_dynamic_indirect_expr(rhs, node, sheets, names, results);
            (
                Expr::Binary {
                    lhs: Box::new(new_lhs),
                    op: *op,
                    rhs: Box::new(new_rhs),
                },
                left + right,
            )
        }
        Expr::ArrayConst { rows } => {
            let mut changed = 0usize;
            let new_rows: Vec<Vec<Expr>> = rows
                .iter()
                .map(|row| {
                    row.iter()
                        .map(|elem| {
                            let (rewritten, count) =
                                rewrite_dynamic_indirect_expr(elem, node, sheets, names, results);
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

/// The static replacement for one dynamic `INDIRECT` call, or `None` to
/// leave it on the local path this pass. Cross-sheet targets become the
/// same `SheetCell`/`SheetRange` nodes the literal rewrite produces, so
/// budgets, sparse used-range intersection, ordering edges and cycle
/// detection are identical. Own-sheet qualified targets are left alone
/// (the local sparse `INDIRECT` path already serves them) except a target
/// covering the formula's own cell, which becomes `#REF!`-displayed
/// circular. Unknown sheets and malformed sheet-qualified text become
/// `#REF!`. An argument that evaluates to an error is deferred (`None`)
/// rather than locked, so chains of dynamic `INDIRECT`s resolve over
/// successive passes instead of freezing on a placeholder error.
fn dynamic_indirect_replacement(
    call: &Expr,
    node: Node,
    sheets: &[Sheet],
    names: &HashMap<String, usize>,
    results: &[HashMap<CellRef, Value>],
) -> Option<Expr> {
    let Expr::Func { args, .. } = call else {
        return None;
    };
    if args.is_empty() || args.len() > 2 {
        return None;
    }
    if let Some(second) = args.get(1) {
        if !matches!(second, Expr::Missing) {
            let (value, _) = eval_workbook_node(sheets, names, results, node.0, second, false);
            match crate::functions_util::to_bool(value) {
                Ok(true) => {}
                Ok(false) => return Some(Expr::Error(CalcError::Ref)),
                Err(_) => return None,
            }
        }
    }
    let (value, _) = eval_workbook_node(sheets, names, results, node.0, &args[0], false);
    let text = crate::functions_util::to_text(value).ok()?;
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Some(Expr::Error(CalcError::Ref));
    }
    if !trimmed.contains('!') {
        return None;
    }
    match parse_formula(trimmed) {
        Ok(parsed_ref) => match &parsed_ref.root {
            Expr::SheetCell { sheet, cell } => match names.get(&sheet.to_ascii_lowercase()) {
                Some(&target) if target != node.0 => Some(Expr::SheetCell {
                    sheet: sheet.clone(),
                    cell: *cell,
                }),
                Some(_) if *cell == node.1 => Some(Expr::Error(CalcError::Circular)),
                Some(_) => None,
                None => Some(Expr::Error(CalcError::Ref)),
            },
            Expr::SheetRange { sheet, start, end } => {
                match names.get(&sheet.to_ascii_lowercase()) {
                    Some(&target) if target != node.0 => Some(Expr::SheetRange {
                        sheet: sheet.clone(),
                        start: *start,
                        end: *end,
                    }),
                    Some(_)
                        if start.row.min(end.row) <= node.1.row
                            && node.1.row <= start.row.max(end.row)
                            && start.col.min(end.col) <= node.1.col
                            && node.1.col <= start.col.max(end.col) =>
                    {
                        Some(Expr::Error(CalcError::Circular))
                    }
                    Some(_) => None,
                    None => Some(Expr::Error(CalcError::Ref)),
                }
            }
            _ => Some(Expr::Error(CalcError::Ref)),
        },
        Err(_) => Some(Expr::Error(CalcError::Ref)),
    }
}

/// Replace one foreign range node with a synthetic local range.
fn substitute_range(
    root: &Expr,
    name: &str,
    start: &CellRef,
    end: &CellRef,
    new_start: CellRef,
    new_end: CellRef,
) -> Expr {
    match root {
        Expr::SheetRange {
            sheet,
            start: s,
            end: e,
        } if sheet == name && s == start && e == end => Expr::Range {
            start: new_start,
            end: new_end,
        },
        Expr::Unary(inner) => Expr::Unary(Box::new(substitute_range(
            inner, name, start, end, new_start, new_end,
        ))),
        Expr::Binary { lhs, op, rhs } => Expr::Binary {
            lhs: Box::new(substitute_range(lhs, name, start, end, new_start, new_end)),
            rhs: Box::new(substitute_range(rhs, name, start, end, new_start, new_end)),
            op: *op,
        },
        Expr::Func { name: func, args } => Expr::Func {
            name: func.clone(),
            args: args
                .iter()
                .map(|arg| substitute_range(arg, name, start, end, new_start, new_end))
                .collect(),
        },
        other => other.clone(),
    }
}

/// Replace one foreign cell node with a synthetic local cell.
fn substitute_cell(root: &Expr, name: &str, cell: &CellRef, fresh: CellRef) -> Expr {
    match root {
        Expr::SheetCell { sheet, cell: c } if sheet == name && c == cell => Expr::Cell(fresh),
        Expr::Unary(inner) => Expr::Unary(Box::new(substitute_cell(inner, name, cell, fresh))),
        Expr::Binary { lhs, op, rhs } => Expr::Binary {
            lhs: Box::new(substitute_cell(lhs, name, cell, fresh)),
            rhs: Box::new(substitute_cell(rhs, name, cell, fresh)),
            op: *op,
        },
        Expr::Func { name: func, args } => Expr::Func {
            name: func.clone(),
            args: args
                .iter()
                .map(|arg| substitute_cell(arg, name, cell, fresh))
                .collect(),
        },
        other => other.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Sheet;

    fn workbook() -> Vec<Sheet> {
        let mut data = Sheet::new("Data");
        data.set_str("A1", "10");
        data.set_str("A2", "20");
        data.set_str("B1", "=A1*2");
        let mut report = Sheet::new("Report");
        report.set_str("A1", "=Data!B1+5");
        report.set_str("A2", "=SUM(Data!A1:A2)");
        report.set_str("A3", "='Data'!A1");
        report.set_str("A4", "=Missing!A1");
        report.set_str("A5", "=Data!B1*2");
        vec![data, report]
    }

    #[test]
    fn sequence_spills_rows_and_columns_and_recalculates_earlier_readers() {
        let mut sheet = Sheet::new("Dynamic");
        sheet.set_str("A1", "=D2+1");
        sheet.set_str("B1", "=SEQUENCE(2,3)");

        let values = evaluate_workbook(&[sheet]).remove(0);
        let number = |cell: &str| {
            values
                .get(&CellRef::parse(cell).unwrap())
                .expect("cell has a calculated value")
        };

        assert_eq!(number("A1"), &Value::Number(7.0));
        assert_eq!(
            number("B1"),
            &Value::Array(
                vec![
                    Value::Number(1.0),
                    Value::Number(2.0),
                    Value::Number(3.0),
                    Value::Number(4.0),
                    Value::Number(5.0),
                    Value::Number(6.0),
                ],
                2,
                3,
            )
        );
        for (cell, expected) in [
            ("C1", 2.0),
            ("D1", 3.0),
            ("B2", 4.0),
            ("C2", 5.0),
            ("D2", 6.0),
        ] {
            assert_eq!(
                number(cell),
                &Value::Number(expected),
                "wrong spill at {cell}"
            );
        }
        assert!(!values.contains_key(&CellRef::parse("B3").unwrap()));
        assert!(!values.contains_key(&CellRef::parse("C3").unwrap()));
    }

    #[test]
    fn blocked_sequence_spill_does_not_leave_partial_values() {
        let mut sheet = Sheet::new("Blocked");
        sheet.set_str("A1", "=SEQUENCE(2,2)");
        sheet.set_str("B2", "occupied");

        let values = evaluate_workbook(&[sheet]).remove(0);

        assert_eq!(
            values.get(&CellRef::parse("A1").unwrap()),
            Some(&Value::Error(CalcError::Spill))
        );
        assert_eq!(
            values.get(&CellRef::parse("B2").unwrap()),
            Some(&Value::Text("occupied".into()))
        );
        assert!(!values.contains_key(&CellRef::parse("B1").unwrap()));
        assert!(!values.contains_key(&CellRef::parse("A2").unwrap()));
    }

    #[test]
    fn cross_sheet_values_and_ranges_resolve() {
        let evaluated = evaluate_workbook(&workbook());
        assert_eq!(evaluated.len(), 2);
        let report = &evaluated[1];
        let get = |a1: &str| report.get(&CellRef::parse(a1).unwrap()).unwrap().display();
        assert_eq!(get("A1"), "25");
        assert_eq!(get("A2"), "30");
        assert_eq!(get("A3"), "10");
        assert_eq!(get("A4"), "#REF!");
        assert_eq!(get("A5"), "40");
    }

    #[test]
    fn single_sheet_delegation_matches_evaluate() {
        let mut sheet = Sheet::new("Solo");
        sheet.set_str("A1", "3");
        sheet.set_str("B1", "=A1*3");
        sheet.set_str("C1", "=IF(B1>5,\"big\",\"small\")");
        let direct = crate::evaluate(&sheet);
        let via_workbook = evaluate_workbook(std::slice::from_ref(&sheet));
        assert_eq!(via_workbook.len(), 1);
        assert_eq!(via_workbook[0], direct);
    }

    #[test]
    fn cross_sheet_cycles_are_circular_and_keep_ref_display() {
        let mut first = Sheet::new("First");
        first.set_str("A1", "=Second!A1+1");
        first.set_str("B1", "=A1+1");
        let mut second = Sheet::new("Second");
        second.set_str("A1", "=First!A1+1");
        let evaluated = evaluate_workbook(&[first, second]);
        assert_eq!(
            evaluated[0].get(&CellRef::parse("A1").unwrap()),
            Some(&Value::Error(CalcError::Circular))
        );
        assert_eq!(
            evaluated[0].get(&CellRef::parse("B1").unwrap()),
            Some(&Value::Error(CalcError::Circular))
        );
        assert_eq!(
            evaluated[1].get(&CellRef::parse("A1").unwrap()),
            Some(&Value::Error(CalcError::Circular))
        );
        assert_eq!(
            evaluated[0][&CellRef::parse("A1").unwrap()].display(),
            "#REF!"
        );
        assert_eq!(
            evaluated[0][&CellRef::parse("B1").unwrap()].display(),
            "#REF!"
        );
    }

    #[test]
    fn unresolved_sheet_reference_stays_a_generic_ref_error() {
        let mut sheet = Sheet::new("First");
        sheet.set_str("A1", "=Missing!A1");
        let evaluated = evaluate_workbook(&[sheet]);
        assert_eq!(
            evaluated[0].get(&CellRef::parse("A1").unwrap()),
            Some(&Value::Error(CalcError::Ref))
        );
    }

    #[test]
    fn self_qualified_and_case_insensitive_names_resolve() {
        let mut solo = Sheet::new("Budget");
        solo.set_str("A1", "7");
        solo.set_str("B1", "=BUDGET!A1*2");
        solo.set_str("C1", "='budget'!A1");
        let evaluated = evaluate_workbook(std::slice::from_ref(&solo));
        assert_eq!(
            evaluated[0]
                .get(&CellRef::parse("B1").unwrap())
                .unwrap()
                .display(),
            "14"
        );
        assert_eq!(
            evaluated[0]
                .get(&CellRef::parse("C1").unwrap())
                .unwrap()
                .display(),
            "7"
        );
    }

    #[test]
    fn foreign_range_dependencies_keep_their_sheet_qualifier() {
        let formula = parse_formula("SUM(Second!A1:B2)").expect("range parses");
        let refs = collect_foreign_refs(&formula.root);

        assert_eq!(refs.len(), 4);
        assert!(refs.contains(&("SECOND".to_string(), CellRef { row: 0, col: 0 })));
        assert!(refs.contains(&("SECOND".to_string(), CellRef { row: 0, col: 1 })));
        assert!(refs.contains(&("SECOND".to_string(), CellRef { row: 1, col: 0 })));
        assert!(refs.contains(&("SECOND".to_string(), CellRef { row: 1, col: 1 })));
    }
}
