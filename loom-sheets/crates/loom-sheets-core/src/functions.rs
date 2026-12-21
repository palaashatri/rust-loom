//! Extended spreadsheet formula functions: lookups, text, conditional
//! aggregations, financial functions, and date functions.

use crate::{eval_expr, CalcError, CellRef, Value};

mod date_more;
mod dynamic_arrays;
mod excel_more;

pub(crate) use excel_more::offset_target_range;
mod finance_more;
mod inventory;
pub(crate) mod let_binding;
mod lookup_more;
mod stats_more;
mod text_more;

/// Functions whose result can be an array that spills into the cells around
/// the formula. Workbook evaluation tracks spill dependencies for any formula
/// that calls one of them.
pub(crate) const ARRAY_RESULT_FUNCTIONS: &[&str] = &[
    "SEQUENCE",
    "TRANSPOSE",
    "SORT",
    "SORTBY",
    "UNIQUE",
    "FILTER",
    "XLOOKUP",
    "RANDARRAY",
    "TAKE",
    "DROP",
    "VSTACK",
    "HSTACK",
    "TOCOL",
    "TOROW",
    "WRAPROWS",
    "WRAPCOLS",
    "CHOOSECOLS",
    "CHOOSEROWS",
    "EXPAND",
    "TEXTSPLIT",
];

/// Evaluates extended built-in functions for the formula engine.
pub(crate) fn eval_extended_function(
    name: &str,
    raw_args: &[crate::Expr],
    lookup: &dyn Fn(CellRef) -> Value,
) -> Option<Value> {
    if let Some(v) = crate::functions_math::eval_math_function(name, raw_args, lookup) {
        return Some(v);
    }
    if let Some(v) = crate::functions_stats::eval_stats_function(name, raw_args, lookup) {
        return Some(v);
    }
    if let Some(v) = crate::functions_text::eval_text_function(name, raw_args, lookup) {
        return Some(v);
    }
    if let Some(v) = crate::functions_logic::eval_logic_function(name, raw_args, lookup) {
        return Some(v);
    }
    if let Some(v) = crate::functions_lookup::eval_lookup_function(name, raw_args, lookup) {
        return Some(v);
    }
    if let Some(v) = crate::functions_finance::eval_finance_function(name, raw_args, lookup) {
        return Some(v);
    }
    if let Some(v) = crate::functions_date::eval_date_function(name, raw_args, lookup) {
        return Some(v);
    }
    if let Some(v) = date_more::eval_date_more_function(name, raw_args, lookup) {
        return Some(v);
    }
    if let Some(v) = finance_more::eval_finance_more_function(name, raw_args, lookup) {
        return Some(v);
    }
    if let Some(v) = stats_more::eval_stats_more_function(name, raw_args, lookup) {
        return Some(v);
    }
    if let Some(v) = text_more::eval_text_more_function(name, raw_args, lookup) {
        return Some(v);
    }
    if let Some(v) = lookup_more::eval_lookup_more_function(name, raw_args, lookup) {
        return Some(v);
    }
    if let Some(v) = dynamic_arrays::eval_dynamic_array_function(name, raw_args, lookup) {
        return Some(v);
    }
    if let Some(v) = let_binding::eval_let_function(name, raw_args, lookup) {
        return Some(v);
    }
    if let Some(v) = crate::sparkline::eval_sparkline_function(name, raw_args, lookup) {
        return Some(v);
    }
    if let Some(v) = excel_more::eval_excel_more_function(name, raw_args, lookup) {
        return Some(v);
    }
    match name {
        "HYPERLINK" => eval_hyperlink_fn(raw_args, lookup),
        "LEFT" => eval_left_fn(raw_args, lookup),
        "RIGHT" => eval_right_fn(raw_args, lookup),
        "MID" => eval_mid_fn(raw_args, lookup),
        "LEN" => eval_len_fn(raw_args, lookup),
        "UPPER" => eval_upper_fn(raw_args, lookup),
        "LOWER" => eval_lower_fn(raw_args, lookup),
        "TRIM" => eval_trim_fn(raw_args, lookup),
        "IFERROR" => eval_iferror_fn(raw_args, lookup),
        "SUMIF" | "COUNTIF" | "AVERAGEIF" => eval_sumif_fn(name, raw_args, lookup),
        "TEXTJOIN" => eval_textjoin_fn(raw_args, lookup),
        "PMT" | "FV" | "PV" => eval_pmt_fn(name, raw_args, lookup),
        "SEQUENCE" => eval_sequence_fn(raw_args, lookup),
        "TRANSPOSE" => eval_transpose_fn(raw_args, lookup),
        "SORT" => eval_sort_fn(raw_args, lookup),
        "UNIQUE" => eval_unique_fn(raw_args, lookup),
        "FILTER" => eval_filter_fn(raw_args, lookup),
        "TODAY" => {
            if !raw_args.is_empty() {
                return Some(Value::Error(CalcError::Value));
            }
            Some(Value::Number(crate::eval_context::today_serial()))
        }
        "NOW" => {
            if !raw_args.is_empty() {
                return Some(Value::Error(CalcError::Value));
            }
            Some(Value::Number(crate::eval_context::now_serial()))
        }
        _ => None,
    }
}

#[inline(never)]
/// HYPERLINK(display, [target]): extracted so the dispatcher's frame
/// stays small (see MAX_FUNC_DEPTH in formula.rs).
fn eval_hyperlink_fn(raw_args: &[crate::Expr], lookup: &dyn Fn(CellRef) -> Value) -> Option<Value> {
    if raw_args.is_empty() || raw_args.len() > 2 {
        return Some(Value::Error(CalcError::Value));
    }
    let url = match crate::functions_util::arg_text(raw_args, 0, lookup) {
        Ok(text) => text,
        Err(error) => return Some(Value::Error(error)),
    };
    if raw_args.len() == 2 {
        match crate::functions_util::arg_text(raw_args, 1, lookup) {
            Ok(label) => Some(Value::Text(label)),
            Err(error) => Some(Value::Error(error)),
        }
    } else {
        Some(Value::Text(url))
    }
}

#[inline(never)]
/// LEFT(text, [count]). Extracted from the dispatcher (see [`eval_extended_function`]).
fn eval_left_fn(raw_args: &[crate::Expr], lookup: &dyn Fn(CellRef) -> Value) -> Option<Value> {
    if raw_args.is_empty() || raw_args.len() > 2 {
        return Some(Value::Error(CalcError::Value));
    }
    let text = match crate::functions_util::arg_text(raw_args, 0, lookup) {
        Ok(text) => text,
        Err(error) => return Some(Value::Error(error)),
    };
    let n = if raw_args.len() == 2 {
        match eval_expr(&raw_args[1], lookup) {
            Value::Number(x) if x >= 0.0 => x as usize,
            _ => return Some(Value::Error(CalcError::Value)),
        }
    } else {
        1
    };
    let chars: String = text.chars().take(n).collect();
    Some(Value::Text(chars))
}

#[inline(never)]
/// RIGHT(text, [count]). Extracted from the dispatcher.
fn eval_right_fn(raw_args: &[crate::Expr], lookup: &dyn Fn(CellRef) -> Value) -> Option<Value> {
    if raw_args.is_empty() || raw_args.len() > 2 {
        return Some(Value::Error(CalcError::Value));
    }
    let text = match crate::functions_util::arg_text(raw_args, 0, lookup) {
        Ok(text) => text,
        Err(error) => return Some(Value::Error(error)),
    };
    let n = if raw_args.len() == 2 {
        match eval_expr(&raw_args[1], lookup) {
            Value::Number(x) if x >= 0.0 => x as usize,
            _ => return Some(Value::Error(CalcError::Value)),
        }
    } else {
        1
    };
    let total = text.chars().count();
    let skip = total.saturating_sub(n);
    let chars: String = text.chars().skip(skip).collect();
    Some(Value::Text(chars))
}

#[inline(never)]
/// MID(text, start, count). Extracted from the dispatcher.
fn eval_mid_fn(raw_args: &[crate::Expr], lookup: &dyn Fn(CellRef) -> Value) -> Option<Value> {
    if raw_args.len() != 3 {
        return Some(Value::Error(CalcError::Value));
    }
    let text = match crate::functions_util::arg_text(raw_args, 0, lookup) {
        Ok(text) => text,
        Err(error) => return Some(Value::Error(error)),
    };
    let start = match eval_expr(&raw_args[1], lookup) {
        Value::Number(x) if x >= 1.0 => (x as usize) - 1,
        _ => return Some(Value::Error(CalcError::Value)),
    };
    let count = match eval_expr(&raw_args[2], lookup) {
        Value::Number(x) if x >= 0.0 => x as usize,
        _ => return Some(Value::Error(CalcError::Value)),
    };
    let chars: String = text.chars().skip(start).take(count).collect();
    Some(Value::Text(chars))
}

#[inline(never)]
/// LEN(text). Extracted from the dispatcher.
fn eval_len_fn(raw_args: &[crate::Expr], lookup: &dyn Fn(CellRef) -> Value) -> Option<Value> {
    if raw_args.len() != 1 {
        return Some(Value::Error(CalcError::Value));
    }
    let text = match crate::functions_util::arg_text(raw_args, 0, lookup) {
        Ok(text) => text,
        Err(error) => return Some(Value::Error(error)),
    };
    Some(Value::Number(text.chars().count() as f64))
}

#[inline(never)]
/// UPPER(text). Extracted from the dispatcher.
fn eval_upper_fn(raw_args: &[crate::Expr], lookup: &dyn Fn(CellRef) -> Value) -> Option<Value> {
    if raw_args.len() != 1 {
        return Some(Value::Error(CalcError::Value));
    }
    Some(match crate::functions_util::arg_text(raw_args, 0, lookup) {
        Ok(text) => {
            crate::eval_context::capped_text_value(crate::functions_util::excel_upper(&text))
        }
        Err(error) => Value::Error(error),
    })
}

#[inline(never)]
/// LOWER(text). Extracted from the dispatcher.
fn eval_lower_fn(raw_args: &[crate::Expr], lookup: &dyn Fn(CellRef) -> Value) -> Option<Value> {
    if raw_args.len() != 1 {
        return Some(Value::Error(CalcError::Value));
    }
    Some(match crate::functions_util::arg_text(raw_args, 0, lookup) {
        // to_lowercase can expand a character into several (#128 cap).
        Ok(text) => crate::eval_context::capped_text_value(text.to_lowercase()),
        Err(error) => Value::Error(error),
    })
}

#[inline(never)]
/// TRIM(text). Extracted from the dispatcher.
fn eval_trim_fn(raw_args: &[crate::Expr], lookup: &dyn Fn(CellRef) -> Value) -> Option<Value> {
    if raw_args.len() != 1 {
        return Some(Value::Error(CalcError::Value));
    }
    Some(match crate::functions_util::arg_text(raw_args, 0, lookup) {
        Ok(text) => Value::Text(excel_trim(&text)),
        Err(error) => Value::Error(error),
    })
}

#[inline(never)]
/// IFERROR(value, fallback) as reached from the generic dispatcher.
/// (The evaluator intercepts IFERROR earlier; see `eval.rs`.)
fn eval_iferror_fn(raw_args: &[crate::Expr], lookup: &dyn Fn(CellRef) -> Value) -> Option<Value> {
    if raw_args.len() != 2 {
        return Some(Value::Error(CalcError::Value));
    }
    let first = eval_expr(&raw_args[0], lookup);
    match first {
        Value::Error(_) => Some(eval_expr(&raw_args[1], lookup)),
        other => Some(other),
    }
}

/// Canonical `f64` bits for histogram keys (`-0.0` folds into `0.0`, as
/// `==` treats them equal in `criteria_matches`).
fn criteria_number_bits(n: f64) -> u64 {
    if n == 0.0 {
        0.0f64.to_bits()
    } else {
        n.to_bits()
    }
}

/// Equality-criteria `COUNTIF` over one range via the session histogram
/// (#131). `Some` only for `=` criteria (explicit or implicit) without
/// wildcards over a local range with an occupied-range session;
/// everything else returns `None` and the caller scans, preserving the
/// exact `criteria_matches` semantics for ordering/wildcard criteria.
pub(crate) fn countif_histogram_count(
    range_expr: &crate::Expr,
    criteria_text: &str,
    lookup: &dyn Fn(CellRef) -> Value,
) -> Option<Value> {
    let (op, operand) = if let Some(rest) = criteria_text.strip_prefix('=') {
        ("=", rest)
    } else if criteria_text.starts_with(['>', '<']) {
        return None;
    } else {
        ("=", criteria_text)
    };
    if op != "=" || operand.contains(['*', '?', '~']) {
        return None;
    }
    let (crate::Expr::Range { start, end } | crate::Expr::IndirectRange { start, end }) =
        range_expr
    else {
        return None;
    };
    let (start, end) = (*start, *end);
    let ops_failed = std::cell::Cell::new(false);
    let histogram = crate::eval_context::criteria_histogram_cached(start, end, || {
        let occupied = crate::eval_context::occupied_in_range(start, end)?;
        if crate::eval_context::consume_ops(occupied.len()).is_err() {
            ops_failed.set(true);
            return None;
        }
        let mut histogram = crate::eval_context::CriteriaHistogram {
            numeric: std::collections::HashMap::new(),
            text: std::collections::HashMap::new(),
            number_display: std::collections::HashMap::new(),
            area: crate::eval_context::range_area(start, end) as u64,
            occupied_count: occupied.len() as u64,
        };
        for cell in occupied {
            let value = lookup(cell);
            match &value {
                Value::Number(n) => {
                    *histogram
                        .numeric
                        .entry(criteria_number_bits(*n))
                        .or_insert(0) += 1;
                    *histogram
                        .number_display
                        .entry(value.display().to_ascii_lowercase())
                        .or_insert(0) += 1;
                }
                Value::Sparkline(..) => {}
                _ => {
                    *histogram
                        .text
                        .entry(value.display().to_ascii_lowercase())
                        .or_insert(0) += 1;
                }
            }
        }
        Some(histogram)
    });
    let histogram = match histogram {
        Some(histogram) => histogram,
        None if ops_failed.get() => return Some(Value::Error(CalcError::Num)),
        None => return None,
    };
    if crate::eval_context::consume_ops(1).is_err() {
        return Some(Value::Error(CalcError::Num));
    }
    let operand_lower = operand.to_ascii_lowercase();
    let mut count: u64 = 0;
    match crate::number_text::parse_finite_number(operand) {
        Some(target) => {
            count += histogram
                .numeric
                .get(&criteria_number_bits(target))
                .copied()
                .unwrap_or(0) as u64;
            count += histogram.text.get(&operand_lower).copied().unwrap_or(0) as u64;
        }
        None => {
            count += histogram.text.get(&operand_lower).copied().unwrap_or(0) as u64;
            count += histogram
                .number_display
                .get(&operand_lower)
                .copied()
                .unwrap_or(0) as u64;
        }
    }
    if operand_lower.is_empty() {
        // Unoccupied positions are empty cells, which `=` against ""
        // matches; occupied empties are already in the text bucket.
        count += histogram.area.saturating_sub(histogram.occupied_count);
    }
    Some(Value::Number(count as f64))
}

#[inline(never)]
/// SUMIF/COUNTIF/AVERAGEIF(range, criteria[, sum_range]).
/// Extracted from the dispatcher so its locals do not inflate every
/// extended-function frame.
fn eval_sumif_fn(
    name: &str,
    raw_args: &[crate::Expr],
    lookup: &dyn Fn(CellRef) -> Value,
) -> Option<Value> {
    // SUMIF/COUNTIF/AVERAGEIF take (range, criteria[, sum_range]).
    if raw_args.len() < 2 || raw_args.len() > 3 {
        return Some(Value::Error(CalcError::Value));
    }
    let criteria = eval_expr(&raw_args[1], lookup);
    if let Value::Error(e) = criteria {
        return Some(Value::Error(e));
    }
    let criteria_text = criteria_text(&criteria);
    // Equality COUNTIF over a range shares one histogram per evaluation
    // session (#131): a column of COUNTIFs is O(range + cells), not
    // O(cells * range). Non-equality criteria fall through to the scans.
    if name == "COUNTIF" && raw_args.len() == 2 {
        if let Some(value) = countif_histogram_count(&raw_args[0], &criteria_text, lookup) {
            return Some(value);
        }
    }
    if let crate::Expr::Range { start, end } | crate::Expr::IndirectRange { start, end } =
        &raw_args[0]
    {
        if crate::eval_context::range_area(*start, *end)
            > crate::eval_context::MAX_DENSE_RANGE_CELLS
        {
            // Sparse path: iterate occupied criteria cells only. The
            // sum range (when present) is anchored at its top-left
            // and resized to the criteria shape, as Excel does.
            let sum_origin = match raw_args.get(2) {
                None => Some(*start),
                Some(
                    crate::Expr::Range { start: s, .. }
                    | crate::Expr::IndirectRange { start: s, .. },
                ) => Some(*s),
                Some(crate::Expr::Cell(c)) => Some(*c),
                Some(_) => None,
            };
            if let (Some(origin), Some(occupied)) = (
                sum_origin,
                crate::eval_context::occupied_in_range(*start, *end),
            ) {
                let rows = (start.row.max(end.row) - start.row.min(end.row)) as usize + 1;
                let cols = (start.col.max(end.col) - start.col.min(end.col)) as usize + 1;
                let total_cells = rows.saturating_mul(cols);
                let empty_matches = criteria_matches(&Value::Empty, &criteria_text);
                let offset_cell = |base: CellRef, dr: u32, dc: u32| -> Option<CellRef> {
                    Some(CellRef {
                        row: base.row.checked_add(dr)?,
                        col: base.col.checked_add(dc)?,
                    })
                };
                let crit_origin = CellRef {
                    row: start.row.min(end.row),
                    col: start.col.min(end.col),
                };
                let mut matched_occ = 0usize;
                let mut total = 0.0;
                let mut numeric_count = 0usize;
                for cell in &occupied {
                    let v = lookup(*cell);
                    if criteria_matches(&v, &criteria_text) {
                        matched_occ += 1;
                        let Some(sum_cell) = offset_cell(
                            origin,
                            cell.row - crit_origin.row,
                            cell.col - crit_origin.col,
                        ) else {
                            return Some(Value::Error(CalcError::Ref));
                        };
                        match lookup(sum_cell) {
                            Value::Number(n) => {
                                total += n;
                                numeric_count += 1;
                            }
                            Value::Error(e) => return Some(Value::Error(e)),
                            _ => {}
                        }
                    }
                }
                if raw_args.len() == 3 && empty_matches {
                    // Empty criteria cells matching the criteria can
                    // still contribute numeric sum-range cells.
                    let sum_end = offset_cell(origin, rows as u32 - 1, cols as u32 - 1);
                    if let Some(sum_end) = sum_end {
                        if let Some(occupied_sum) =
                            crate::eval_context::occupied_in_range(origin, sum_end)
                        {
                            for sc in occupied_sum {
                                let Some(crit) = offset_cell(
                                    crit_origin,
                                    sc.row - origin.row,
                                    sc.col - origin.col,
                                ) else {
                                    continue;
                                };
                                if occupied.binary_search(&crit).is_err() {
                                    match lookup(sc) {
                                        Value::Number(n) => {
                                            total += n;
                                            numeric_count += 1;
                                        }
                                        Value::Error(e) => return Some(Value::Error(e)),
                                        _ => {}
                                    }
                                }
                            }
                        }
                    }
                }
                let count = if empty_matches {
                    total_cells.saturating_sub(occupied.len()) + matched_occ
                } else {
                    matched_occ
                };
                return Some(match name {
                    "COUNTIF" => Value::Number(count as f64),
                    "SUMIF" => Value::Number(total),
                    "AVERAGEIF" => {
                        let denom = if raw_args.len() == 3 {
                            numeric_count
                        } else {
                            count
                        };
                        if denom == 0 {
                            Value::Error(CalcError::DivZero)
                        } else {
                            Value::Number(total / denom as f64)
                        }
                    }
                    _ => Value::Error(CalcError::Name),
                });
            }
        }
    }
    // Two-argument COUNTIF that reached the scan (non-equality criteria,
    // or no histogram session): count directly over the coordinates
    // without materializing the range twice (cells + clone + mask).
    if name == "COUNTIF" && raw_args.len() == 2 {
        match &raw_args[0] {
            crate::Expr::Range { start, end } | crate::Expr::IndirectRange { start, end } => {
                if let Some(occupied) = crate::eval_context::occupied_in_range(*start, *end) {
                    if crate::eval_context::consume_ops(occupied.len()).is_err() {
                        return Some(Value::Error(CalcError::Num));
                    }
                    let mut count = occupied
                        .iter()
                        .filter(|&&cell| criteria_matches(&lookup(cell), &criteria_text))
                        .count() as u64;
                    if criteria_matches(&Value::Empty, &criteria_text) {
                        let rows = (start.row.max(end.row) - start.row.min(end.row)) as u64 + 1;
                        let cols = (start.col.max(end.col) - start.col.min(end.col)) as u64 + 1;
                        let area_u64 = rows.saturating_mul(cols);
                        count =
                            count.saturating_add(area_u64.saturating_sub(occupied.len() as u64));
                    }
                    return Some(Value::Number(count as f64));
                }
                let area = crate::eval_context::range_area(*start, *end);
                if area > crate::eval_context::MAX_DENSE_RANGE_CELLS {
                    return Some(Value::Error(CalcError::Num));
                }
                if crate::eval_context::consume_ops(area).is_err() {
                    return Some(Value::Error(CalcError::Num));
                }
                let mut count = 0usize;
                for row in start.row.min(end.row)..=start.row.max(end.row) {
                    for col in start.col.min(end.col)..=start.col.max(end.col) {
                        if criteria_matches(&lookup(CellRef { row, col }), &criteria_text) {
                            count += 1;
                        }
                    }
                }
                return Some(Value::Number(count as f64));
            }
            crate::Expr::Cell(cell) => {
                let count = usize::from(criteria_matches(&lookup(*cell), &criteria_text));
                return Some(Value::Number(count as f64));
            }
            _ => {}
        }
    }
    let range_cells = match expand_cells(&raw_args[0]) {
        Some(cells) if !cells.is_empty() => cells,
        _ => return Some(Value::Error(CalcError::Num)),
    };
    let mask_cells = range_cells.clone();
    // The sum range starts at its own top-left cell but takes the
    // shape of the criteria range, as Excel resizes it.
    let sum_cells = if raw_args.len() == 3 {
        match (&raw_args[0], expand_cells(&raw_args[2])) {
            (_, Some(cells)) if cells.len() == range_cells.len() => cells,
            (
                crate::Expr::Range { start, end } | crate::Expr::IndirectRange { start, end },
                Some(cells),
            ) if !cells.is_empty() => {
                let top = cells
                    .iter()
                    .map(|c| (c.row, c.col))
                    .min()
                    .unwrap_or_default();
                let rows = start.row.max(end.row) - start.row.min(end.row);
                let cols = start.col.max(end.col) - start.col.min(end.col);
                let mut resized = Vec::new();
                for dr in 0..=rows {
                    for dc in 0..=cols {
                        resized.push(CellRef {
                            row: top.0 + dr,
                            col: top.1 + dc,
                        });
                    }
                }
                resized
            }
            _ => return Some(Value::Error(CalcError::Value)),
        }
    } else {
        range_cells.clone()
    };
    let mask: Vec<bool> = mask_cells
        .iter()
        .map(|cell| {
            let v = lookup(*cell);
            criteria_matches(&v, &criteria_text)
        })
        .collect();
    match name {
        "COUNTIF" => {
            let count = mask.iter().filter(|&&m| m).count() as f64;
            Some(Value::Number(count))
        }
        "SUMIF" => {
            let mut total = 0.0;
            for (matched, cell) in mask.iter().zip(sum_cells.iter()) {
                if !matched {
                    continue;
                }
                match lookup(*cell) {
                    Value::Number(n) => total += n,
                    Value::Error(e) => return Some(Value::Error(e)),
                    _ => {}
                }
            }
            Some(Value::Number(total))
        }
        "AVERAGEIF" => {
            let mut total = 0.0;
            let mut count = 0usize;
            for (matched, cell) in mask.iter().zip(sum_cells.iter()) {
                if !matched {
                    continue;
                }
                match lookup(*cell) {
                    Value::Number(n) => {
                        total += n;
                        count += 1;
                    }
                    Value::Error(e) => return Some(Value::Error(e)),
                    _ => {}
                }
            }
            if count == 0 {
                Some(Value::Error(CalcError::DivZero))
            } else {
                Some(Value::Number(total / count as f64))
            }
        }
        _ => Some(Value::Error(CalcError::Name)),
    }
}

#[inline(never)]
/// TEXTJOIN(delimiter, ignore_empty, values...). Extracted from the dispatcher.
fn eval_textjoin_fn(raw_args: &[crate::Expr], lookup: &dyn Fn(CellRef) -> Value) -> Option<Value> {
    if raw_args.len() < 3 {
        return Some(Value::Error(CalcError::Value));
    }
    let delimiter = match eval_expr(&raw_args[0], lookup) {
        Value::Error(e) => return Some(Value::Error(e)),
        other => other.display(),
    };
    let ignore_empty = match eval_expr(&raw_args[1], lookup) {
        Value::Error(e) => return Some(Value::Error(e)),
        Value::Bool(b) => b,
        Value::Number(n) => n != 0.0,
        Value::Empty => false,
        _ => return Some(Value::Error(CalcError::Value)),
    };
    // Build into one string under the cell-text cap (#128): the result
    // errors with #VALUE! as soon as it would pass 32,767 chars, instead
    // of materializing an unbounded join (issue repro: a 5,005,013-char
    // cell from TEXTJOIN over 1,000-char cells).
    let cap = crate::eval_context::MAX_TEXT_CHARS;
    let delimiter_chars = delimiter.chars().take(cap + 1).count();
    let mut out = String::new();
    let mut out_chars = 0usize;
    let mut pieces = 0usize;
    // Returns false when the next piece would pass the cap.
    let push_piece =
        |out: &mut String, out_chars: &mut usize, pieces: &mut usize, text: &str| -> bool {
            let extra = if *pieces > 0 { delimiter_chars } else { 0 };
            let text_chars = text.chars().take(cap + 1).count();
            if *out_chars + extra + text_chars > cap {
                return false;
            }
            if *pieces > 0 {
                out.push_str(&delimiter);
            }
            out.push_str(text);
            *out_chars += extra + text_chars;
            *pieces += 1;
            true
        };
    for arg in &raw_args[2..] {
        match arg {
            crate::Expr::Range { start, end } | crate::Expr::IndirectRange { start, end } => {
                let (min_row, max_row) = (start.row.min(end.row), start.row.max(end.row));
                let (min_col, max_col) = (start.col.min(end.col), start.col.max(end.col));
                if ignore_empty || delimiter.is_empty() {
                    // Empty slots contribute nothing (no text, and either
                    // skipped or an empty delimiter), so iterate only
                    // occupied cells when a session is available.
                    match crate::eval_context::occupied_in_range(*start, *end) {
                        Some(occupied) => {
                            if crate::eval_context::consume_ops(occupied.len()).is_err() {
                                return Some(Value::Error(CalcError::Num));
                            }
                            for cell in occupied {
                                match lookup(cell) {
                                    Value::Error(e) => return Some(Value::Error(e)),
                                    v => {
                                        let text = v.display();
                                        if (!ignore_empty || !text.is_empty())
                                            && !push_piece(
                                                &mut out,
                                                &mut out_chars,
                                                &mut pieces,
                                                &text,
                                            )
                                        {
                                            return Some(Value::Error(CalcError::Value));
                                        }
                                    }
                                }
                            }
                        }
                        None => {
                            let area = crate::eval_context::range_area(*start, *end);
                            if area > crate::eval_context::MAX_DENSE_RANGE_CELLS {
                                return Some(Value::Error(CalcError::Num));
                            }
                            for row in min_row..=max_row {
                                for col in min_col..=max_col {
                                    match lookup(CellRef { row, col }) {
                                        Value::Error(e) => return Some(Value::Error(e)),
                                        v => {
                                            let text = v.display();
                                            if (!ignore_empty || !text.is_empty())
                                                && !push_piece(
                                                    &mut out,
                                                    &mut out_chars,
                                                    &mut pieces,
                                                    &text,
                                                )
                                            {
                                                return Some(Value::Error(CalcError::Value));
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                } else {
                    // Every slot contributes a delimiter: the delimiters
                    // alone pass the cap on huge ranges, check that
                    // before iterating (#128).
                    let area =
                        ((max_row - min_row) as u128 + 1) * ((max_col - min_col) as u128 + 1);
                    if area > 1
                        && (area - 1) * (delimiter_chars as u128).min(cap as u128 + 1) > cap as u128
                    {
                        if let Some(occupied) = crate::eval_context::occupied_in_range(*start, *end)
                        {
                            if crate::eval_context::consume_ops(occupied.len()).is_err() {
                                return Some(Value::Error(CalcError::Num));
                            }
                            for cell in occupied {
                                if let Value::Error(e) = lookup(cell) {
                                    return Some(Value::Error(e));
                                }
                            }
                        } else if area <= crate::eval_context::MAX_DENSE_RANGE_CELLS as u128 {
                            for row in min_row..=max_row {
                                for col in min_col..=max_col {
                                    if let Value::Error(e) = lookup(CellRef { row, col }) {
                                        return Some(Value::Error(e));
                                    }
                                }
                            }
                        }
                        return Some(Value::Error(CalcError::Value));
                    }
                    if crate::eval_context::consume_ops(area as usize).is_err() {
                        return Some(Value::Error(CalcError::Num));
                    }
                    for row in min_row..=max_row {
                        for col in min_col..=max_col {
                            match lookup(CellRef { row, col }) {
                                Value::Error(e) => return Some(Value::Error(e)),
                                v => {
                                    let text = v.display();
                                    if !push_piece(&mut out, &mut out_chars, &mut pieces, &text) {
                                        return Some(Value::Error(CalcError::Value));
                                    }
                                }
                            }
                        }
                    }
                }
            }
            _ => match eval_expr(arg, lookup) {
                Value::Error(e) => return Some(Value::Error(e)),
                Value::Array(flat, _, _) => {
                    for element in flat {
                        match element {
                            Value::Error(e) => {
                                return Some(Value::Error(e));
                            }
                            v => {
                                let text = v.display();
                                if (!ignore_empty || !text.is_empty())
                                    && !push_piece(&mut out, &mut out_chars, &mut pieces, &text)
                                {
                                    return Some(Value::Error(CalcError::Value));
                                }
                            }
                        }
                    }
                }
                v => {
                    let text = v.display();
                    if (!ignore_empty || !text.is_empty())
                        && !push_piece(&mut out, &mut out_chars, &mut pieces, &text)
                    {
                        return Some(Value::Error(CalcError::Value));
                    }
                }
            },
        }
    }
    Some(Value::Text(out))
}

#[inline(never)]
/// PMT/FV/PV(rate, nper, pmt/pv[, fv[, type]]). Extracted from the dispatcher.
fn eval_pmt_fn(
    name: &str,
    raw_args: &[crate::Expr],
    lookup: &dyn Fn(CellRef) -> Value,
) -> Option<Value> {
    if raw_args.len() < 3 || raw_args.len() > 5 {
        return Some(Value::Error(CalcError::Value));
    }
    let mut numbers = Vec::with_capacity(raw_args.len());
    for arg in raw_args {
        match eval_expr(arg, lookup) {
            Value::Number(n) => numbers.push(n),
            Value::Error(e) => return Some(Value::Error(e)),
            _ => return Some(Value::Error(CalcError::Value)),
        }
    }
    let rate = numbers[0];
    let nper = numbers[1];
    let third = numbers[2];
    let fourth = numbers.get(3).copied().unwrap_or(0.0);
    let end_of_period = numbers.get(4).copied().unwrap_or(0.0) == 0.0;
    let result = match name {
        "PMT" => crate::pmt(rate, nper, third, fourth, end_of_period),
        "FV" => crate::fv(rate, nper, third, fourth, end_of_period),
        _ => crate::pv(rate, nper, third, fourth, end_of_period),
    };
    match result {
        Ok(n) => Some(Value::Number(n)),
        Err(_) => Some(Value::Error(CalcError::Num)),
    }
}

/// SEQUENCE's validated `(rows, cols, start, step)` without materializing
/// the array, so ROWS/COLUMNS can report the dimensions of a sequence too
/// large to build (#130). Limits follow Excel's sheet size (1,048,576
/// rows, 16,384 columns); materialization keeps its own dense budget in
/// [`eval_sequence_fn`]. A zero dimension stays `#CALC!` (the empty-array
/// result), other out-of-range dimensions are `#VALUE!`, and argument
/// errors propagate unchanged.
pub(crate) fn sequence_dimensions(
    raw_args: &[crate::Expr],
    lookup: &dyn Fn(CellRef) -> Value,
) -> Result<(usize, usize, f64, f64), CalcError> {
    if raw_args.is_empty() || raw_args.len() > 4 {
        return Err(CalcError::Value);
    }
    let mut dims = Vec::with_capacity(raw_args.len());
    for arg in raw_args {
        match eval_expr(arg, lookup) {
            Value::Number(n) => dims.push(n),
            Value::Error(e) => return Err(e),
            _ => return Err(CalcError::Value),
        }
    }
    let rows = dims[0].floor() as i64;
    let cols = dims.get(1).copied().unwrap_or(1.0).floor() as i64;
    let start = dims.get(2).copied().unwrap_or(1.0);
    let step = dims.get(3).copied().unwrap_or(1.0);
    if rows == 0 || cols == 0 {
        return Err(CalcError::Calc);
    }
    if rows < 1 || cols < 1 || rows > crate::MAX_ROWS as i64 || cols > crate::MAX_COLUMNS as i64 {
        return Err(CalcError::Value);
    }
    Ok((rows as usize, cols as usize, start, step))
}

#[inline(never)]
/// SEQUENCE(rows, [cols], [start], [step]). Extracted from the dispatcher.
fn eval_sequence_fn(raw_args: &[crate::Expr], lookup: &dyn Fn(CellRef) -> Value) -> Option<Value> {
    let (rows, cols, start, step) = match sequence_dimensions(raw_args, lookup) {
        Ok(dims) => dims,
        Err(e) => return Some(Value::Error(e)),
    };
    // Materializing budget: the same dense cap every other array producer
    // obeys. ROWS(SEQUENCE(...)) past this cap still reads its dimensions.
    if rows.saturating_mul(cols) > crate::eval_context::MAX_DENSE_RANGE_CELLS {
        return Some(Value::Error(CalcError::Value));
    }
    let mut flat = Vec::with_capacity(rows * cols);
    for index in 0..rows * cols {
        flat.push(Value::Number(start + index as f64 * step));
    }
    Some(Value::Array(flat, rows, cols))
}

#[inline(never)]
/// TRANSPOSE(array). Extracted from the dispatcher.
fn eval_transpose_fn(raw_args: &[crate::Expr], lookup: &dyn Fn(CellRef) -> Value) -> Option<Value> {
    if raw_args.len() != 1 {
        return Some(Value::Error(CalcError::Value));
    }
    let (matrix, rows, cols) = to_matrix(&raw_args[0], lookup);
    let mut flat = Vec::with_capacity(rows * cols);
    if let Some(first_row) = matrix.first() {
        for (col, _) in first_row.iter().enumerate() {
            for row in &matrix {
                flat.push(row[col].clone());
            }
        }
    }
    Some(Value::Array(flat, cols, rows))
}

#[inline(never)]
/// SORT(array, [index], [order], [by_col]). Extracted from the dispatcher.
fn eval_sort_fn(raw_args: &[crate::Expr], lookup: &dyn Fn(CellRef) -> Value) -> Option<Value> {
    if raw_args.is_empty() || raw_args.len() > 4 {
        return Some(Value::Error(CalcError::Value));
    }
    let (mut matrix, rows, cols) = to_matrix(&raw_args[0], lookup);
    if rows == 0 || cols == 0 {
        return Some(Value::Error(CalcError::Value));
    }
    let index = match raw_args.get(1).map(|arg| eval_expr(arg, lookup)) {
        None => 1i64,
        Some(Value::Number(n)) => n.floor() as i64,
        Some(Value::Error(e)) => return Some(Value::Error(e)),
        Some(_) => return Some(Value::Error(CalcError::Value)),
    };
    let descending = match raw_args.get(2).map(|arg| eval_expr(arg, lookup)) {
        None => false,
        Some(Value::Number(1.0)) => false,
        Some(Value::Number(-1.0)) => true,
        Some(Value::Error(e)) => return Some(Value::Error(e)),
        Some(_) => return Some(Value::Error(CalcError::Value)),
    };
    let by_col = match raw_args.get(3).map(|arg| eval_expr(arg, lookup)) {
        None => false,
        Some(Value::Number(n)) => n != 0.0,
        Some(Value::Bool(b)) => b,
        Some(Value::Error(e)) => return Some(Value::Error(e)),
        Some(_) => return Some(Value::Error(CalcError::Value)),
    };
    if by_col {
        matrix = transpose_grid(matrix);
    }
    let key_position = (index - 1) as usize;
    if index < 1 || key_position >= matrix[0].len() {
        return Some(Value::Error(CalcError::Value));
    }
    for row in &matrix {
        if let Value::Error(e) = row[key_position] {
            return Some(Value::Error(e));
        }
    }
    matrix.sort_by(|a, b| {
        let ordering = sort_key_order(&a[key_position], &b[key_position]);
        let blank = a[key_position] == Value::Empty || b[key_position] == Value::Empty;
        if descending && !blank {
            ordering.reverse()
        } else {
            ordering
        }
    });
    if by_col {
        matrix = transpose_grid(matrix);
    }
    let (rows, cols) = (matrix.len(), matrix[0].len());
    let flat = matrix.into_iter().flatten().collect::<Vec<_>>();
    Some(Value::Array(flat, rows, cols))
}

#[inline(never)]
/// UNIQUE(array, [by_col], [exactly_once]). Extracted from the dispatcher.
fn eval_unique_fn(raw_args: &[crate::Expr], lookup: &dyn Fn(CellRef) -> Value) -> Option<Value> {
    if raw_args.is_empty() || raw_args.len() > 3 {
        return Some(Value::Error(CalcError::Value));
    }
    let (mut matrix, rows, _) = to_matrix(&raw_args[0], lookup);
    if rows == 0 {
        return Some(Value::Error(CalcError::Value));
    }
    let by_col = match raw_args.get(1).map(|arg| eval_expr(arg, lookup)) {
        None => false,
        Some(Value::Number(n)) => n != 0.0,
        Some(Value::Bool(b)) => b,
        Some(Value::Error(e)) => return Some(Value::Error(e)),
        Some(_) => return Some(Value::Error(CalcError::Value)),
    };
    let exactly_once = match raw_args.get(2).map(|arg| eval_expr(arg, lookup)) {
        None => false,
        Some(Value::Number(n)) => n != 0.0,
        Some(Value::Bool(b)) => b,
        Some(Value::Error(e)) => return Some(Value::Error(e)),
        Some(_) => return Some(Value::Error(CalcError::Value)),
    };
    if by_col {
        matrix = transpose_grid(matrix);
    }
    let mut counts: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    for row in &matrix {
        let key = row_key(row);
        // Errors propagate instead of grouping silently.
        if row.iter().any(|v| matches!(v, Value::Error(_))) {
            let error = row
                .iter()
                .find_map(|v| match v {
                    Value::Error(e) => Some(*e),
                    _ => None,
                })
                .unwrap_or(CalcError::Value);
            return Some(Value::Error(error));
        }
        *counts.entry(key).or_insert(0) += 1;
    }
    let mut kept: Vec<Vec<Value>> = Vec::new();
    for row in matrix {
        let count = counts.get(&row_key(&row)).copied().unwrap_or(0);
        if (!exactly_once && count >= 1) || (exactly_once && count == 1) {
            // First-appearance order; drop later duplicates.
            if kept
                .iter()
                .all(|kept_row| row_key(kept_row) != row_key(&row))
            {
                kept.push(row);
            }
        }
    }
    if kept.is_empty() {
        return Some(Value::Error(CalcError::Value));
    }
    if by_col {
        kept = transpose_grid(kept);
    }
    let (rows, cols) = (kept.len(), kept[0].len());
    let flat = kept.into_iter().flatten().collect::<Vec<_>>();
    Some(Value::Array(flat, rows, cols))
}

#[inline(never)]
/// FILTER(array, include[, if_empty]). Extracted from the dispatcher.
fn eval_filter_fn(raw_args: &[crate::Expr], lookup: &dyn Fn(CellRef) -> Value) -> Option<Value> {
    if raw_args.len() < 2 || raw_args.len() > 3 {
        return Some(Value::Error(CalcError::Value));
    }
    let (matrix, rows, _) = to_matrix(&raw_args[0], lookup);
    let (include, include_rows, _) = to_matrix(&raw_args[1], lookup);
    if rows == 0 || include_rows != rows {
        return Some(Value::Error(CalcError::Value));
    }
    let mut kept = Vec::new();
    for (row, mask_row) in matrix.into_iter().zip(include) {
        let mut keep = false;
        for flag in &mask_row {
            match flag {
                Value::Bool(b) => keep = keep || *b,
                Value::Number(n) => keep = keep || *n != 0.0,
                Value::Empty => {}
                Value::Error(e) => return Some(Value::Error(*e)),
                _ => return Some(Value::Error(CalcError::Value)),
            }
        }
        if keep {
            kept.push(row);
        }
    }
    if kept.is_empty() {
        return match raw_args.get(2).map(|arg| eval_expr(arg, lookup)) {
            None => Some(Value::Error(CalcError::Calc)),
            Some(Value::Error(e)) => Some(Value::Error(e)),
            Some(Value::Array(_, _, _)) => Some(Value::Error(CalcError::Value)),
            Some(scalar) => Some(Value::Array(vec![scalar], 1, 1)),
        };
    }
    let (rows, cols) = (kept.len(), kept[0].len());
    let flat = kept.into_iter().flatten().collect::<Vec<_>>();
    Some(Value::Array(flat, rows, cols))
}

/// Cell coordinates of a Range or single-Cell argument, in row-major order.
pub(crate) fn expand_cells(expr: &crate::Expr) -> Option<Vec<CellRef>> {
    match expr {
        crate::Expr::Range { start, end } | crate::Expr::IndirectRange { start, end } => {
            let area = crate::eval_context::range_area(*start, *end);
            if area > crate::eval_context::MAX_DENSE_RANGE_CELLS {
                return None;
            }
            let mut cells = Vec::with_capacity(area);
            for row in start.row.min(end.row)..=start.row.max(end.row) {
                for col in start.col.min(end.col)..=start.col.max(end.col) {
                    cells.push(CellRef { row, col });
                }
            }
            Some(cells)
        }
        crate::Expr::Cell(cell) => Some(vec![*cell]),
        _ => None,
    }
}

/// The criteria string for a *IF-family criteria value: an empty cell
/// *referenced* as the criterion reads as the number 0 in Excel (and
/// LibreOffice), so `COUNTIF(K1:K3,K1)` over blanks counts zeroes —
/// while a literal `""` criterion still counts blank cells (#130).
pub(crate) fn criteria_text(value: &Value) -> String {
    if matches!(value, Value::Empty) {
        "0".to_string()
    } else {
        value.display()
    }
}

/// Whether a looked-up cell value satisfies a SUMIF/COUNTIF-style criteria
/// string: optional `>=`, `<=`, `<>`, `>`, `<`, `=` operator prefix, then a
/// number, text, or `*`/`?` wildcard pattern (wildcards apply to `=`/`<>`).
pub(crate) fn criteria_matches(value: &Value, criteria: &str) -> bool {
    let (op, operand) = if let Some(rest) = criteria.strip_prefix(">=") {
        (">=", rest)
    } else if let Some(rest) = criteria.strip_prefix("<=") {
        ("<=", rest)
    } else if let Some(rest) = criteria.strip_prefix("<>") {
        ("<>", rest)
    } else if let Some(rest) = criteria.strip_prefix('>') {
        (">", rest)
    } else if let Some(rest) = criteria.strip_prefix('<') {
        ("<", rest)
    } else if let Some(rest) = criteria.strip_prefix('=') {
        ("=", rest)
    } else {
        ("=", criteria)
    };
    let cell_text = value.display();
    // A blank cell never satisfies an ordering test against text.
    if *value == Value::Empty
        && matches!(op, ">" | "<" | ">=" | "<=")
        && crate::number_text::parse_finite_number(operand).is_none()
    {
        return false;
    }
    if matches!(value, Value::Sparkline(..)) {
        return op == "<>";
    }
    let cell_num = match value {
        Value::Number(n) => Some(*n),
        _ => None,
    };
    let ordering = matches!(op, ">" | "<" | ">=" | "<=");
    // Ordering against a number counts numbers only, never numeric text.
    let numeric_operand = crate::number_text::parse_finite_number(operand);
    if ordering
        && (numeric_operand.is_some() != cell_num.is_some() || matches!(value, Value::Bool(_)))
    {
        return false;
    }
    // Numeric comparison when both sides are numbers.
    if let (Some(cell), Some(target)) = (cell_num, numeric_operand) {
        return match op {
            "=" => cell == target,
            "<>" => cell != target,
            ">" => cell > target,
            "<" => cell < target,
            ">=" => cell >= target,
            "<=" => cell <= target,
            _ => false,
        };
    }
    // Text comparison (case-insensitive); wildcards only for equality.
    match op {
        "=" => {
            if operand.contains(['*', '?', '~']) {
                matches!(value, Value::Text(_)) && wildcard_match(operand, &cell_text)
            } else {
                cell_text.eq_ignore_ascii_case(operand)
            }
        }
        "<>" => {
            if operand.contains(['*', '?', '~']) {
                !(matches!(value, Value::Text(_)) && wildcard_match(operand, &cell_text))
            } else {
                !cell_text.eq_ignore_ascii_case(operand)
            }
        }
        ">" => cell_text.to_uppercase() > operand.to_uppercase(),
        "<" => cell_text.to_uppercase() < operand.to_uppercase(),
        ">=" => cell_text.to_uppercase() >= operand.to_uppercase(),
        "<=" => cell_text.to_uppercase() <= operand.to_uppercase(),
        _ => false,
    }
}

/// Case-insensitive wildcard match: `*` spans any run, `?` one character.
pub(crate) fn wildcard_match(pattern: &str, text: &str) -> bool {
    let pattern: Vec<char> = pattern.to_uppercase().chars().collect();
    let text: Vec<char> = text.to_uppercase().chars().collect();
    fn go(pattern: &[char], text: &[char]) -> bool {
        if pattern.is_empty() {
            return text.is_empty();
        }
        if pattern[0] == '*' {
            return (0..=text.len()).any(|skip| go(&pattern[1..], &text[skip..]));
        }
        if text.is_empty() {
            return false;
        }
        // `~` makes the next wildcard character literal.
        if pattern[0] == '~' && pattern.len() > 1 {
            return pattern[1] == text[0] && go(&pattern[2..], &text[1..]);
        }
        if pattern[0] == '?' || pattern[0] == text[0] {
            go(&pattern[1..], &text[1..])
        } else {
            false
        }
    }
    go(&pattern, &text)
}

/// Read an argument as a value matrix for spill producers: ranges expand to
/// lookup grids, single cells and scalars become 1x1, and nested arrays pass
/// through with their dimensions.
fn to_matrix(
    arg: &crate::Expr,
    lookup: &dyn Fn(CellRef) -> Value,
) -> (Vec<Vec<Value>>, usize, usize) {
    match arg {
        crate::Expr::Range { start, end } | crate::Expr::IndirectRange { start, end } => {
            let area = crate::eval_context::range_area(*start, *end);
            if area > crate::eval_context::MAX_DENSE_RANGE_CELLS {
                return (vec![vec![Value::Error(CalcError::Num)]], 1, 1);
            }
            let min_row = start.row.min(end.row);
            let max_row = start.row.max(end.row);
            let min_col = start.col.min(end.col);
            let max_col = start.col.max(end.col);
            let mut matrix = Vec::new();
            for row in min_row..=max_row {
                let mut line = Vec::new();
                for col in min_col..=max_col {
                    line.push(lookup(CellRef { row, col }));
                }
                matrix.push(line);
            }
            let rows = matrix.len();
            let cols = matrix[0].len();
            (matrix, rows, cols)
        }
        crate::Expr::Cell(cell) => (vec![vec![lookup(*cell)]], 1, 1),
        _ => match eval_expr(arg, lookup) {
            Value::Array(flat, rows, cols) => {
                let mut matrix = Vec::with_capacity(rows);
                let mut cells = flat.into_iter();
                for _ in 0..rows {
                    let mut line = Vec::with_capacity(cols);
                    for _ in 0..cols {
                        line.push(cells.next().unwrap_or(Value::Empty));
                    }
                    matrix.push(line);
                }
                let cols = matrix[0].len();
                (matrix, rows, cols)
            }
            scalar => (vec![vec![scalar]], 1, 1),
        },
    }
}

/// Transpose a value matrix.
fn transpose_grid(matrix: Vec<Vec<Value>>) -> Vec<Vec<Value>> {
    if matrix.is_empty() {
        return matrix;
    }
    let cols = matrix[0].len();
    let mut out: Vec<Vec<Value>> = (0..cols).map(|_| Vec::new()).collect();
    for row in matrix {
        for (col, value) in row.into_iter().enumerate() {
            if col < out.len() {
                out[col].push(value);
            }
        }
    }
    out
}

/// Join key for row identity in UNIQUE: display text per cell.
fn row_key(row: &[Value]) -> String {
    row.iter()
        .map(|value| value.display())
        .collect::<Vec<_>>()
        .join("\0")
}

/// Total ordering for SORT keys: numbers numerically, everything else by
/// display text, empty cells always last.
fn sort_key_order(left: &Value, right: &Value) -> std::cmp::Ordering {
    match (left, right) {
        (Value::Empty, Value::Empty) => std::cmp::Ordering::Equal,
        (Value::Empty, _) => std::cmp::Ordering::Greater,
        (_, Value::Empty) => std::cmp::Ordering::Less,
        (Value::Number(a), Value::Number(b)) => a.total_cmp(b),
        _ => left
            .display()
            .to_uppercase()
            .cmp(&right.display().to_uppercase()),
    }
}

/// Excel TRIM: strip leading/trailing spaces and collapse inner space runs.
fn excel_trim(text: &str) -> String {
    text.split(' ')
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use crate::{evaluate, Sheet, Value};

    #[test]
    fn test_vlookup_formula() {
        let mut sheet = Sheet::new("lookup");
        sheet.set_str("A1", "Apple");
        sheet.set_str("B1", "1.50");
        sheet.set_str("A2", "Banana");
        sheet.set_str("B2", "0.75");
        sheet.set_str("C1", "=VLOOKUP(\"Banana\", A1:B2, 2, 1)");

        let vals = evaluate(&sheet);
        let cell = crate::CellRef::parse("C1").unwrap();
        assert_eq!(vals.get(&cell).unwrap().display(), "0.75");
    }

    #[test]
    fn test_text_formulas() {
        let mut sheet = Sheet::new("text");
        sheet.set_str("A1", "  Hello World  ");
        sheet.set_str("B1", "=TRIM(A1)");
        sheet.set_str("B2", "=UPPER(B1)");
        sheet.set_str("B3", "=LEFT(B2, 5)");
        sheet.set_str("B4", "=LEN(B1)");

        let vals = evaluate(&sheet);
        assert_eq!(
            vals.get(&crate::CellRef::parse("B1").unwrap())
                .unwrap()
                .display(),
            "Hello World"
        );
        assert_eq!(
            vals.get(&crate::CellRef::parse("B2").unwrap())
                .unwrap()
                .display(),
            "HELLO WORLD"
        );
        assert_eq!(
            vals.get(&crate::CellRef::parse("B3").unwrap())
                .unwrap()
                .display(),
            "HELLO"
        );
        assert_eq!(
            vals.get(&crate::CellRef::parse("B4").unwrap())
                .unwrap()
                .display(),
            "11"
        );
    }

    #[test]
    fn test_iferror_formula() {
        let mut sheet = Sheet::new("err");
        sheet.set_str("A1", "=1/0");
        sheet.set_str("A2", "=IFERROR(A1, \"Fallback\")");

        let vals = evaluate(&sheet);
        assert_eq!(
            vals.get(&crate::CellRef::parse("A2").unwrap())
                .unwrap()
                .display(),
            "Fallback"
        );
    }

    #[test]
    fn test_sumif_countif_averageif_formulas() {
        let mut sheet = Sheet::new("cond");
        for (c, v) in [
            ("A1", "Food"),
            ("A2", "Rent"),
            ("A3", "Food"),
            ("B1", "10"),
            ("B2", "20"),
            ("B3", "30"),
        ] {
            sheet.set_str(c, v);
        }
        sheet.set_str("C1", "=SUMIF(A1:A3, \"Food\", B1:B3)");
        sheet.set_str("C2", "=COUNTIF(A1:A3, \"Food\")");
        sheet.set_str("C3", "=AVERAGEIF(B1:B3, \">15\")");
        sheet.set_str("C4", "=COUNTIF(B1:B3, \">=20\")");
        sheet.set_str("C5", "=SUMIF(A1:A3, \"F*\", B1:B3)");

        let vals = evaluate(&sheet);
        let get = |a1: &str| {
            vals.get(&crate::CellRef::parse(a1).unwrap())
                .unwrap()
                .display()
        };
        assert_eq!(get("C1"), "40");
        assert_eq!(get("C2"), "2");
        assert_eq!(get("C3"), "25");
        assert_eq!(get("C4"), "2");
        assert_eq!(get("C5"), "40");
    }

    #[test]
    fn test_minifs_maxifs_formulas() {
        let mut sheet = Sheet::new("extremes");
        for (c, v) in [
            ("A1", "Food"),
            ("A2", "Rent"),
            ("A3", "Food"),
            ("B1", "10"),
            ("B2", "20"),
            ("B3", "30"),
        ] {
            sheet.set_str(c, v);
        }
        sheet.set_str("C1", "=MINIFS(B1:B3, A1:A3, \"Food\")");
        sheet.set_str("C2", "=MAXIFS(B1:B3, A1:A3, \"Food\")");
        sheet.set_str("C3", "=MINIFS(B1:B3, A1:A3, \"Absent\")");

        let vals = evaluate(&sheet);
        let get = |a1: &str| {
            vals.get(&crate::CellRef::parse(a1).unwrap())
                .unwrap()
                .display()
        };
        assert_eq!(get("C1"), "10");
        assert_eq!(get("C2"), "30");
        assert_eq!(get("C3"), "0");
    }

    #[test]
    fn test_textjoin_and_concatenate_formulas() {
        let mut sheet = Sheet::new("join");
        sheet.set_str("A1", "a");
        sheet.set_str("A2", "");
        sheet.set_str("A3", "c");
        sheet.set_str("B1", "=TEXTJOIN(\", \", 1, A1:A3)");
        sheet.set_str("B2", "=TEXTJOIN(\"-\", 0, A1:A3)");
        sheet.set_str("B3", "=CONCATENATE(A1, \"!\", A3)");

        let vals = evaluate(&sheet);
        let get = |a1: &str| {
            vals.get(&crate::CellRef::parse(a1).unwrap())
                .unwrap()
                .display()
        };
        assert_eq!(get("B1"), "a, c");
        assert_eq!(get("B2"), "a--c");
        assert_eq!(get("B3"), "a!c");
    }

    #[test]
    fn test_financial_and_date_formulas() {
        let mut sheet = Sheet::new("fin");
        sheet.set_str("A1", "=PMT(0.05/12, 12, 1000)");
        sheet.set_str("A2", "=FV(0.05/12, 12, -100, -1000)");
        sheet.set_str("A3", "=PV(0.05, 10, -100)");
        sheet.set_str("A4", "=TODAY()");
        sheet.set_str("A5", "=NOW()");

        let vals = evaluate(&sheet);
        let get = |a1: &str| vals.get(&crate::CellRef::parse(a1).unwrap()).unwrap();
        match get("A1") {
            Value::Number(n) => assert!((*n + 85.61).abs() < 0.05, "PMT ≈ -85.61, got {n}"),
            other => panic!("PMT should be numeric, got {other:?}"),
        }
        assert!(matches!(get("A2"), Value::Number(_)));
        assert!(matches!(get("A3"), Value::Number(_)));
        // Serial days since 1970-01-01: must exceed 2020-01-01 (18262).
        match get("A4") {
            Value::Number(n) => assert!(*n > 18262.0, "TODAY serial {n} too small"),
            other => panic!("TODAY should be numeric, got {other:?}"),
        }
        match (get("A4"), get("A5")) {
            (Value::Number(today), Value::Number(now)) => {
                assert!(*now >= *today && *now < *today + 1.0)
            }
            other => panic!("TODAY/NOW should be numeric, got {other:?}"),
        }
    }
}
