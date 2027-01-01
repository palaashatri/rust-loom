//! Multi-sheet workbook evaluation with cross-sheet references.
//!
//! `evaluate_workbook` generalizes the single-sheet topological evaluator to
//! a combined dependency graph over `(sheet, cell)` nodes. Foreign nodes such
//! as `Sheet2!A1` are rewritten to fresh synthetic locals backed by an
//! overlay map, so the existing scalar evaluator runs unchanged: no signature
//! churn, identical single-sheet semantics (including cycle handling).

use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, HashSet};

use crate::cycles::cycle_members;
use crate::{
    collect_dep_targets, eval_context, eval_expr, parse_formula, parse_literal, CalcError, CellRef,
    Expr, Sheet, Value,
};

#[cfg(test)]
mod evaluation_regression_tests;
mod foreign_offset;
pub(crate) mod indirect_rewrite;
#[cfg(test)]
mod indirect_spill_tests;

/// A node in the combined workbook dependency graph.
pub(crate) type Node = (usize, CellRef);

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
        names.entry(sheet.name.to_lowercase()).or_insert(index);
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
    let mut range_cache: RangeFormulaCache = HashMap::new();
    for &(index, cell) in &formula_cells {
        let raw_body = sheets[index].raw(cell).unwrap()[1..].trim();
        let body = if sheets[index].named_ranges.is_empty() {
            raw_body.to_string()
        } else {
            crate::data_tools::expand_named_ranges_in_formula(raw_body, &sheets[index].named_ranges)
        };
        match parse_formula(&body) {
            Ok(mut formula) => {
                // Literal INDIRECT targets (same-sheet and cross-sheet)
                // become static Cell/Range/SheetCell/SheetRange nodes the
                // dependency edges and foreign overlay understand (#127).
                formula.root =
                    indirect_rewrite::rewrite_literal_indirect(&formula.root, &names, index);
                formula.root = foreign_offset::fold(&formula.root);
                let edges =
                    workbook_dep_edges(sheets, &names, index, &formula.root, &mut range_cache);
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
    // The COUNTIF histogram cache (#131) must not hide reads from the
    // spill-phase dirty detection below.
    eval_context::set_criteria_cache_enabled(!track_spill_dependencies);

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
    let rewrite_pass_cap = parsed
        .values()
        .map(|formula| count_indirect_calls(&formula.root))
        .sum::<usize>();
    // No INDIRECT calls remain: the pass loop runs exactly once, so the
    // snapshot clone and the rewrite sweep cannot change anything.
    let has_dynamic_indirect = rewrite_pass_cap > 0;
    let pre_pass_results = if has_dynamic_indirect {
        results.clone()
    } else {
        Vec::new()
    };
    for pass in 0..=rewrite_pass_cap {
        if pass > 0 {
            // Edges were refreshed for every root the previous sweep
            // rewrote, so `deps` already matches the current roots.
            results = pre_pass_results.clone();
            track_spill_dependencies = parsed
                .values()
                .any(|formula| expression_may_spill(&formula.root));
            eval_context::set_criteria_cache_enabled(!track_spill_dependencies);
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
        // Formulas whose foreign OFFSET target is only known at runtime.
        let dynamic_offsets: HashSet<Node> = parsed
            .iter()
            .filter(|(_, formula)| foreign_offset::is_used(&formula.root))
            .map(|(node, _)| *node)
            .collect();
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
            let graph = cycle_graph(&deps, &reads, &dynamic_offsets);
            // Every formula of a cycle is circular, IFERROR inside it included.
            for node in cycle_members(&graph) {
                if rerun.contains(&node) {
                    results[node.0].insert(node.1, Value::Error(CalcError::Circular));
                    reads.remove(&node);
                    evaluated.insert(node);
                }
            }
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
                            reads.remove(&node);
                            evaluated.insert(node);
                            continue;
                        }
                        stack.push(Frame::Eval(node));
                        if let Some(depset) = graph.get(&node) {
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
                            let (mut value, seen) = eval_formula_root(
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
        let (rewritten, rewritten_nodes) = if has_dynamic_indirect {
            indirect_rewrite::rewrite_dynamic_indirect_targets(
                &mut parsed,
                &deps,
                sheets,
                &names,
                &results,
            )
        } else {
            (0, Vec::new())
        };
        if rewritten == 0 {
            break;
        }
        for node in rewritten_nodes {
            let edges = workbook_dep_edges(
                sheets,
                &names,
                node.0,
                &parsed[&node].root,
                &mut range_cache,
            );
            deps.insert(node, edges);
        }
    }

    results
}

/// Dependency edges for cycle detection. Static edges cannot name the target
/// of a foreign `OFFSET` whose arguments are computed, so for those formulas
/// the cells their last evaluation read join the graph; a loop through the
/// runtime target is then found like any other cycle.
fn cycle_graph<'a>(
    deps: &'a HashMap<Node, HashSet<Node>>,
    reads: &HashMap<Node, HashMap<Node, Value>>,
    dynamic_offsets: &HashSet<Node>,
) -> std::borrow::Cow<'a, HashMap<Node, HashSet<Node>>> {
    if dynamic_offsets.is_empty() {
        return std::borrow::Cow::Borrowed(deps);
    }
    let mut graph = deps.clone();
    for node in dynamic_offsets {
        if let Some(seen) = reads.get(node) {
            graph.entry(*node).or_default().extend(seen.keys().copied());
        }
    }
    std::borrow::Cow::Owned(graph)
}

/// Memoized formula cells inside one rectangle: a column of `COUNTIF`s
/// over the same range (#131) otherwise re-walks every band of the
/// range for every formula while building the graph.
pub(crate) type RangeFormulaCache = HashMap<(usize, CellRef, CellRef), Vec<Node>>;

fn range_formula_nodes(
    sheets: &[Sheet],
    cache: &mut RangeFormulaCache,
    sheet_idx: usize,
    start: CellRef,
    end: CellRef,
) -> Vec<Node> {
    let key = (
        sheet_idx,
        CellRef {
            row: start.row.min(end.row),
            col: start.col.min(end.col),
        },
        CellRef {
            row: start.row.max(end.row),
            col: start.col.max(end.col),
        },
    );
    cache
        .entry(key)
        .or_insert_with(|| {
            sheets[sheet_idx]
                .cells
                .iter_range_formulas(key.1, key.2)
                .map(|(cell, _)| (sheet_idx, *cell))
                .collect()
        })
        .clone()
}

/// Dependency edges of one formula: local formula cells/ranges on its own
/// sheet plus formula cells behind every foreign single/range node.
pub(crate) fn workbook_dep_edges(
    sheets: &[Sheet],
    names: &HashMap<String, usize>,
    index: usize,
    root: &Expr,
    cache: &mut RangeFormulaCache,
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
        for node in range_formula_nodes(sheets, cache, index, range.start, range.end) {
            edges.insert(node);
        }
    }
    let mut foreign_ranges: Vec<(String, CellRef, CellRef)> = Vec::new();
    let mut foreign_singles: Vec<(String, CellRef)> = Vec::new();
    collect_foreign_nodes(root, &mut foreign_ranges, &mut foreign_singles);
    for (name, dep) in foreign_singles {
        if let Some(&target) = names.get(&name.to_lowercase()) {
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
        if let Some(&target) = names.get(&name.to_lowercase()) {
            for node in range_formula_nodes(sheets, cache, target, start, end) {
                edges.insert(node);
            }
        }
    }
    edges
}

/// Evaluate one formula node: foreign references resolve from the current
/// memo through a synthetic-cell overlay, then the plain scalar evaluator
/// runs. Returns the value plus every memo cell read (local and foreign) so
/// the phase driver can detect cells invalidated by later spill placement.
pub(crate) fn eval_workbook_node(
    sheets: &[Sheet],
    names: &HashMap<String, usize>,
    results: &[HashMap<CellRef, Value>],
    index: usize,
    root: &Expr,
    track_reads: bool,
) -> (Value, Option<HashMap<Node, Value>>) {
    eval_node(sheets, names, results, index, root, track_reads, false)
}

/// Evaluate a formula's own root, where a top-level foreign `OFFSET` area
/// must spill as an array.
fn eval_formula_root(
    sheets: &[Sheet],
    names: &HashMap<String, usize>,
    results: &[HashMap<CellRef, Value>],
    index: usize,
    root: &Expr,
    track_reads: bool,
) -> (Value, Option<HashMap<Node, Value>>) {
    eval_node(sheets, names, results, index, root, track_reads, true)
}

fn eval_node(
    sheets: &[Sheet],
    names: &HashMap<String, usize>,
    results: &[HashMap<CellRef, Value>],
    index: usize,
    root: &Expr,
    track_reads: bool,
    top: bool,
) -> (Value, Option<HashMap<Node, Value>>) {
    let seen = track_reads.then(|| RefCell::new(HashMap::<Node, Value>::new()));
    // An `OFFSET` over another sheet with computed arguments names its range
    // only now; the reads made finding it trigger a rerun like any other.
    let resolved = foreign_offset::is_used(root).then(|| {
        foreign_offset::resolve(root, top, &|arg| {
            let (value, reads) =
                eval_workbook_node(sheets, names, results, index, arg, track_reads);
            if let (Some(seen), Some(reads)) = (&seen, reads) {
                seen.borrow_mut().extend(reads);
            }
            value
        })
    });
    let root = resolved.as_ref().unwrap_or(root);
    let mut range_blocks: Vec<(String, CellRef, CellRef)> = Vec::new();
    let mut single_cells: Vec<(String, CellRef)> = Vec::new();
    collect_foreign_nodes(root, &mut range_blocks, &mut single_cells);
    if range_blocks.is_empty() && single_cells.is_empty() {
        let lookup = |cell: CellRef| -> Value {
            let value = results[index].get(&cell).cloned().unwrap_or(Value::Empty);
            if let Some(seen) = &seen {
                seen.borrow_mut().insert((index, cell), value.clone());
            }
            spill_anchor_scalar(value)
        };
        let value = formula_result(eval_expr(root, &lookup));
        return (value, seen.map(RefCell::into_inner));
    }
    // Resolve every foreign cell up front.
    let mut overlay: HashMap<CellRef, Value> = HashMap::new();
    let mut taken: BTreeSet<(u32, u32)> =
        sheets[index].cells.keys().map(|c| (c.row, c.col)).collect();
    let mut rewritten = root.clone();
    // One substitution covers every repeat of a range, and all full-shape
    // ranges share a total, so many large ones cannot multiply the memory.
    let mut seen_blocks = BTreeSet::new();
    let mut dense_left = 4 * eval_context::MAX_DENSE_RANGE_CELLS;
    for (name, start, end) in range_blocks {
        // Substitution matches the sheet name as written, so this does too.
        let key = (name.clone(), start.row, start.col, end.row, end.col);
        if !seen_blocks.insert(key) {
            continue;
        }
        let Some(&target) = names.get(&name.to_lowercase()) else {
            // Only this reference is #REF!, so IF and IFERROR still work.
            rewritten =
                substitute_range_with(&rewritten, &name, &start, &end, Expr::Error(CalcError::Ref));
            continue;
        };
        // A range within the dense budget keeps its full shape, so positions
        // (INDEX, MATCH) and blanks (COUNTBLANK) match the sheet. Only a
        // larger one is trimmed, from the far corner, to the occupied cells.
        let top = start.row.min(end.row);
        let left = start.col.min(end.col);
        let bottom = start.row.max(end.row);
        let right = start.col.max(end.col);
        let requested = ((bottom - top) as usize + 1).saturating_mul((right - left) as usize + 1);
        let limit = dense_left.min(eval_context::MAX_DENSE_RANGE_CELLS);
        let dense = requested <= limit;
        // Occupied means stored cells plus evaluated results (formula
        // values and spill placements) inside the requested rectangle.
        // A disjoint rectangle is genuinely empty: it must never fall
        // back to reading A1 through a (0, 0, 0, 0) intersection.
        let occupied = if dense {
            BTreeSet::new()
        } else {
            foreign_range_occupied(&sheets[target], &results[target], start, end)
        };
        if !dense && occupied.is_empty() {
            rewritten = substitute_range_with(
                &rewritten,
                &name,
                &start,
                &end,
                Expr::ArrayConst { rows: Vec::new() },
            );
            continue;
        }
        let (min_row, min_col) = (top, left);
        let max_row = occupied.iter().map(|c| c.row).max().unwrap_or(bottom);
        let max_col = occupied.iter().map(|c| c.col).max().unwrap_or(right);
        let height = (max_row - min_row + 1) as usize;
        let width = (max_col - min_col + 1) as usize;
        if height.saturating_mul(width) > limit {
            // Sparse far-apart occupied cells: flatten-based aggregates
            // (SUM and kin) iterate occupied cells only; shape-needing
            // consumers keep the dense #NUM! budget error.
            if occupied.len() > eval_context::MAX_DENSE_RANGE_CELLS {
                return (Value::Error(CalcError::Num), seen.map(RefCell::into_inner));
            }
            let values: Vec<Value> = occupied
                .iter()
                .map(|&cell| resolve_foreign(names, results, &name, cell))
                .collect();
            if let Some(seen) = &seen {
                for (&cell, value) in occupied.iter().zip(&values) {
                    seen.borrow_mut().insert((target, cell), value.clone());
                }
            }
            let sparse = Expr::ArrayConst {
                rows: vec![values
                    .into_iter()
                    .map(|value| Expr::Constant(spill_anchor_scalar(value)))
                    .collect::<Vec<Expr>>()],
            };
            match substitute_sparse_range(&rewritten, &name, &start, &end, &sparse) {
                Some(next) => {
                    rewritten = next;
                    continue;
                }
                None => return (Value::Error(CalcError::Num), seen.map(RefCell::into_inner)),
            }
        }
        dense_left = dense_left.saturating_sub(height * width);
        let (block_row, block_col) = claim_block(&mut taken, width, height);
        // `target` is the sheet this range resolved to, so its cells are
        // read directly; the name lookup would otherwise repeat per cell.
        for dr in 0..height {
            for dc in 0..width {
                let row = min_row + dr as u32;
                let col = min_col + dc as u32;
                let cell = CellRef { row, col };
                let value = results[target].get(&cell).cloned().unwrap_or(Value::Empty);
                if let Some(seen) = &seen {
                    seen.borrow_mut().insert((target, cell), value.clone());
                }
                overlay.insert(
                    CellRef {
                        row: block_row + dr as u32,
                        col: block_col + dc as u32,
                    },
                    spill_anchor_scalar(value),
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
        if let (Some(seen), Some(&target)) = (&seen, names.get(&name.to_lowercase())) {
            seen.borrow_mut().insert((target, cell), value.clone());
        }
        let fresh = claim_cell(&mut taken);
        overlay.insert(fresh, spill_anchor_scalar(value));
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
        spill_anchor_scalar(value)
    };
    eval_context::set_temp_overlay(overlay.keys().copied());
    let value = formula_result(eval_expr(&rewritten, &lookup));
    eval_context::clear_temp_overlay();
    (value, seen.map(RefCell::into_inner))
}

/// The value a reader sees in a spill anchor. An anchor keeps its whole
/// array in its own slot (its spilled siblings live in the cells beside
/// it), so a reference or range read takes the top-left element, as Excel
/// does. Dependency snapshots keep the raw slot value.
fn spill_anchor_scalar(value: Value) -> Value {
    match value {
        Value::Array(items, ..) => items.into_iter().next().unwrap_or(Value::Empty),
        other => other,
    }
}

/// What a formula cell shows: a formula that only points at a blank cell
/// (`=C7`) is 0, as in Excel, not a blank that falls back to its own text.
/// Text results over the cell-text cap become `#VALUE!` (#128), including
/// text elements inside array results.
pub(crate) fn formula_result(value: Value) -> Value {
    match value {
        Value::Empty => Value::Number(0.0),
        Value::Text(text) => eval_context::capped_text_value(text),
        Value::Array(items, rows, cols) => Value::Array(
            items
                .into_iter()
                .map(|item| match item {
                    Value::Text(text) if eval_context::text_exceeds_cap(&text) => {
                        Value::Error(CalcError::Value)
                    }
                    other => other,
                })
                .collect(),
            rows,
            cols,
        ),
        other => other,
    }
}

/// Check whether a formula tree contains an operation that can return a
/// dynamic array. This is deliberately conservative: it also enables spill
/// tracking for array functions nested inside scalar functions.
fn expression_may_spill(expr: &Expr) -> bool {
    match expr {
        Expr::IndirectRange { .. } | Expr::ArrayConst { .. } => true,
        // An operator applied to a range broadcasts over it.
        Expr::Unary(inner) => operand_may_spill(inner),
        Expr::Binary { lhs, rhs, .. } => operand_may_spill(lhs) || operand_may_spill(rhs),
        Expr::Func { name, args } => {
            name.eq_ignore_ascii_case("OFFSET")
                || crate::functions::ARRAY_RESULT_FUNCTIONS
                    .iter()
                    .any(|array_function| name.eq_ignore_ascii_case(array_function))
                || args.iter().any(expression_may_spill)
        }
        _ => false,
    }
}

fn operand_may_spill(expr: &Expr) -> bool {
    matches!(expr, Expr::Range { .. } | Expr::SheetRange { .. }) || expression_may_spill(expr)
}

/// Read a foreign cell: evaluated value when available, empty for blank
/// cells, `#REF!` for unknown sheets.
fn resolve_foreign(
    names: &HashMap<String, usize>,
    results: &[HashMap<CellRef, Value>],
    name: &str,
    cell: CellRef,
) -> Value {
    match names.get(&name.to_lowercase()) {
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
            if row >= crate::MAX_ROWS || col >= crate::MAX_COLUMNS {
                blocked = true;
                break;
            }
            let cell = CellRef { row, col };
            let target = (owner.0, cell);
            let occupied = sheets[owner.0]
                .raw(cell)
                .map(|raw| !raw.is_empty())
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
        Expr::Func { name, args } => {
            // #130 (surgical, parallel-owned file): mirror
            // `collect_dep_targets` — ROW/COLUMN/FORMULATEXT/ISFORMULA and
            // ROWS/COLUMNS of a direct reference read positions, not
            // values, so their foreign argument creates no edge and is
            // not rewritten to a synthetic overlay cell (whose occupied
            // bounding box would corrupt a ROWS/COLUMNS dimension).
            if is_reference_aware(name) {
                return;
            }
            if matches!(name.as_str(), "ROWS" | "COLUMNS")
                && args.len() == 1
                && matches!(
                    &args[0],
                    Expr::Cell(_)
                        | Expr::Range { .. }
                        | Expr::IndirectRange { .. }
                        | Expr::SheetCell { .. }
                        | Expr::SheetRange { .. }
                )
            {
                return;
            }
            for arg in args {
                collect_foreign_nodes(arg, ranges, singles);
            }
        }
        Expr::ArrayConst { rows } => {
            for row in rows {
                for elem in row {
                    collect_foreign_nodes(elem, ranges, singles);
                }
            }
        }
        _ => {}
    }
}

/// Number of `INDIRECT` calls anywhere in `expr` (rewrite-pass budget).
pub(crate) fn count_indirect_calls(expr: &Expr) -> usize {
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

/// Functions that inspect the reference itself, so their foreign argument
/// keeps its original coordinates instead of the synthetic overlay cell.
fn is_reference_aware(func: &str) -> bool {
    matches!(func, "ROW" | "COLUMN" | "FORMULATEXT" | "ISFORMULA")
}

/// Occupied cells of a foreign rectangle (stored plus evaluated/spilled),
/// row-major.
fn foreign_range_occupied(
    sheet: &Sheet,
    sheet_results: &HashMap<CellRef, Value>,
    start: CellRef,
    end: CellRef,
) -> BTreeSet<CellRef> {
    let (r0, r1) = (start.row.min(end.row), start.row.max(end.row));
    let (c0, c1) = (start.col.min(end.col), start.col.max(end.col));
    let mut occupied: BTreeSet<CellRef> = sheet
        .cells
        .iter_range(start, end)
        .map(|(cell, _)| *cell)
        .collect();
    occupied.extend(
        sheet_results
            .keys()
            .filter(|cell| cell.row >= r0 && cell.row <= r1 && cell.col >= c0 && cell.col <= c1)
            .copied(),
    );
    occupied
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
fn substitute_foreign(root: &Expr, replace: &dyn Fn(&Expr) -> Option<Expr>) -> Expr {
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
fn substitute_range_with(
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
fn substitute_sparse_range(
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
fn substitute_cell(root: &Expr, name: &str, cell: &CellRef, fresh: CellRef) -> Expr {
    substitute_foreign(root, &|expr| match expr {
        Expr::SheetCell { sheet, cell: c } if sheet == name && c == cell => Some(Expr::Cell(fresh)),
        _ => None,
    })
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
    fn offset_over_another_sheet_takes_computed_arguments() {
        let mut main = Sheet::new("Main");
        let mut data = Sheet::new("Data");
        for (cell, raw) in [("A1", "=OFFSET(Data!A1,B1,0)"), ("B1", "=1+1")] {
            main.set_raw(CellRef::parse(cell).unwrap(), raw);
        }
        main.set_raw(
            CellRef::parse("A2").unwrap(),
            "=SUM(OFFSET(Data!A1,0,0,Data!B1,1))",
        );
        // The target and the height are formulas evaluated later.
        for (cell, raw) in [("A1", "1"), ("A2", "2"), ("A3", "=A2*10"), ("B1", "=1+2")] {
            data.set_raw(CellRef::parse(cell).unwrap(), raw);
        }
        let results = evaluate_workbook(&[main, data]);
        let at = |cell| results[0][&CellRef::parse(cell).unwrap()].clone();
        assert_eq!(at("A1"), Value::Number(20.0));
        assert_eq!(at("A2"), Value::Number(23.0));
    }

    #[test]
    fn computed_offset_target_joins_cycle_detection() {
        // The computed base argument `1+0` names Data!A2 only at runtime, so
        // the static dependency edges miss the loop Main!A1 -> Data!A2 ->
        // Main!A1. Both formulas must still report a circular reference.
        let mut main = Sheet::new("Main");
        let mut data = Sheet::new("Data");
        main.set_raw(CellRef::parse("A1").unwrap(), "=OFFSET(Data!A1,1+0,0)");
        data.set_raw(CellRef::parse("A1").unwrap(), "0");
        data.set_raw(CellRef::parse("A2").unwrap(), "=Main!A1");
        let results = evaluate_workbook(&[main, data]);
        assert_eq!(
            results[0][&CellRef::parse("A1").unwrap()],
            Value::Error(CalcError::Circular)
        );
        assert_eq!(
            results[1][&CellRef::parse("A2").unwrap()],
            Value::Error(CalcError::Circular)
        );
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
        assert!(refs.contains(&("Second".to_string(), CellRef { row: 0, col: 0 })));
        assert!(refs.contains(&("Second".to_string(), CellRef { row: 0, col: 1 })));
        assert!(refs.contains(&("Second".to_string(), CellRef { row: 1, col: 0 })));
        assert!(refs.contains(&("Second".to_string(), CellRef { row: 1, col: 1 })));
    }

    #[test]
    fn wave_c3_indirect_offset_and_eval_regressions() {
        // 4898600171: SUM(INDIRECT("B1",)) with omitted second arg
        let mut s = Sheet::new("S");
        s.set_raw(CellRef::parse("A1").unwrap(), "=SUM(INDIRECT(\"B1\",))");
        s.set_raw(CellRef::parse("B1").unwrap(), "1");
        let mut cache = crate::CalculationCache::default();
        cache.rebuild(&s);
        assert_eq!(
            cache.values[&CellRef::parse("A1").unwrap()],
            Value::Number(1.0)
        );
        s.set_raw(CellRef::parse("B1").unwrap(), "2");
        cache.recalculate(&s, &[CellRef::parse("B1").unwrap()]);
        assert_eq!(
            cache.values[&CellRef::parse("A1").unwrap()],
            Value::Number(2.0)
        );

        // 4898600175: TEXTJOIN preserves input error even when delimiter length exceeds limit
        let mut s = Sheet::new("S");
        s.set_raw(CellRef::parse("A1").unwrap(), "=1/0");
        s.set_raw(
            CellRef::parse("B1").unwrap(),
            "=TEXTJOIN(\"-\",FALSE,A1:A32769)",
        );
        let v = crate::evaluate(&s);
        assert_eq!(
            v[&CellRef::parse("B1").unwrap()],
            Value::Error(CalcError::DivZero)
        );

        // 4898603541: ISFORMULA invalidates when target changes 1 -> =1
        let mut s = Sheet::new("S");
        s.set_raw(CellRef::parse("A1").unwrap(), "=ISFORMULA(B1)");
        s.set_raw(CellRef::parse("B1").unwrap(), "1");
        let mut cache = crate::CalculationCache::default();
        cache.rebuild(&s);
        assert_eq!(
            cache.values[&CellRef::parse("A1").unwrap()],
            Value::Bool(false)
        );
        s.set_raw(CellRef::parse("B1").unwrap(), "=1");
        cache.recalculate(&s, &[CellRef::parse("B1").unwrap()]);
        assert_eq!(
            cache.values[&CellRef::parse("A1").unwrap()],
            Value::Bool(true)
        );

        // 4898603547: ABS(OFFSET(B1,0,0)) on blank B1 returns 0
        let mut s = Sheet::new("S");
        s.set_raw(CellRef::parse("A1").unwrap(), "=ABS(OFFSET(B1,0,0))");
        let v = crate::evaluate(&s);
        assert_eq!(v[&CellRef::parse("A1").unwrap()], Value::Number(0.0));

        // 4898603550 & 4898603574: ROWS(INDIRECT("A1")) and ROWS(INDIRECT(B1))
        let mut s = Sheet::new("S");
        s.set_raw(CellRef::parse("A1").unwrap(), "=ROWS(INDIRECT(B1))");
        s.set_raw(CellRef::parse("B1").unwrap(), "A1");
        let v = crate::evaluate(&s);
        assert_eq!(v[&CellRef::parse("A1").unwrap()], Value::Number(1.0));

        // 4898603555: whitespace before ! preserves sheet name
        let mut s1 = Sheet::new("Données");
        s1.set_raw(CellRef::parse("A1").unwrap(), "42");
        let mut s2 = Sheet::new("Main");
        s2.set_raw(CellRef::parse("A1").unwrap(), "=Données !A1");
        let w = evaluate_workbook(&[s1, s2]);
        assert_eq!(w[1][&CellRef::parse("A1").unwrap()], Value::Number(42.0));

        // 4898603563: TEXT(REPT("a",32767),REPT("@",32767)) returns #VALUE!
        let mut s = Sheet::new("S");
        s.set_raw(
            CellRef::parse("A1").unwrap(),
            "=TEXT(REPT(\"a\",32767),REPT(\"@\",32767))",
        );
        let v = crate::evaluate(&s);
        assert_eq!(
            v[&CellRef::parse("A1").unwrap()],
            Value::Error(CalcError::Value)
        );

        // 4898603566: SUM(OFFSET(B1,1,0,1048575,1)) with B2==5
        let mut s = Sheet::new("S");
        s.set_raw(
            CellRef::parse("A1").unwrap(),
            "=SUM(OFFSET(B1,1,0,1048575,1))",
        );
        s.set_raw(CellRef::parse("B2").unwrap(), "=5");
        let v = crate::evaluate(&s);
        assert_eq!(v[&CellRef::parse("A1").unwrap()], Value::Number(5.0));

        // 4898603578: provisional dynamic INDIRECT deferral
        let mut main_s = Sheet::new("Main");
        main_s.set_raw(CellRef::parse("A1").unwrap(), "=INDIRECT(B1)");
        main_s.set_raw(
            CellRef::parse("B1").unwrap(),
            "=IF(IFERROR(INDIRECT(C1),0)=0,\"D1\",\"E1\")",
        );
        main_s.set_raw(CellRef::parse("C1").unwrap(), "Other!F1");
        main_s.set_raw(CellRef::parse("D1").unwrap(), "10");
        main_s.set_raw(CellRef::parse("E1").unwrap(), "20");
        let mut other = Sheet::new("Other");
        other.set_raw(CellRef::parse("F1").unwrap(), "1");
        let w = evaluate_workbook(&[main_s, other]);
        assert_eq!(w[0][&CellRef::parse("A1").unwrap()], Value::Number(20.0));

        // 4898603580: untaken IF(FALSE, INDIRECT("A1"), 7)
        let mut s = Sheet::new("S");
        s.set_raw(
            CellRef::parse("A1").unwrap(),
            "=IF(FALSE,INDIRECT(\"A1\"),7)",
        );
        let v = crate::evaluate(&s);
        assert_eq!(v[&CellRef::parse("A1").unwrap()], Value::Number(7.0));

        // 4898603583: INDIRECT("B1:B2") spills both rows
        let mut s = Sheet::new("S");
        s.set_raw(CellRef::parse("B1").unwrap(), "10");
        s.set_raw(CellRef::parse("B2").unwrap(), "20");
        s.set_raw(CellRef::parse("A1").unwrap(), "=INDIRECT(\"B1:B2\")");
        let v = crate::evaluate(&s);
        assert_eq!(
            v[&CellRef::parse("A1").unwrap()],
            Value::Array(vec![Value::Number(10.0), Value::Number(20.0)], 2, 1)
        );
        assert_eq!(v[&CellRef::parse("A2").unwrap()], Value::Number(20.0));
    }
}
