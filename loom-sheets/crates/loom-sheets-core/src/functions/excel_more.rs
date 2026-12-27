//! Additional Excel-compatible worksheet functions (`#100`):
//! `SUBTOTAL`, `ROW`, `COLUMN`, `OFFSET`, `INDIRECT`, `ADDRESS`, `FACT`, `GCD`,
//! `LCM`, `COMBIN`, `SUMSQ`, `EVEN`, `ODD`, `ISODD`, `ISEVEN`, `T`, `TYPE`,
//! `FIXED`, `DOLLAR`, `NUMBERVALUE`, `FORMULATEXT`, `ISFORMULA`.

use crate::eval_context;
use crate::functions_util::{arg_number, arg_text, numbers, opt_number, to_bool};
use crate::{eval_expr, parse_formula, CalcError, CellRef, Expr, Value};

type Lookup<'a> = &'a dyn Fn(CellRef) -> Value;

pub(crate) fn eval_excel_more_function(name: &str, args: &[Expr], lookup: Lookup) -> Option<Value> {
    match name {
        "SUBTOTAL" => Some(subtotal(args, lookup)),
        "ROW" => Some(row_fn(args)),
        "COLUMN" => Some(column_fn(args)),
        "OFFSET" => Some(offset_fn(args, lookup)),
        "INDIRECT" => Some(indirect_fn(args, lookup)),
        "ADDRESS" => Some(address_fn(args, lookup)),
        "FACT" => Some(fact_fn(args, lookup)),
        "GCD" => Some(gcd_fn(args, lookup)),
        "LCM" => Some(lcm_fn(args, lookup)),
        "COMBIN" => Some(combin_fn(args, lookup)),
        "SUMSQ" => Some(sumsq_fn(args, lookup)),
        "EVEN" => Some(even_odd_fn(args, lookup, true)),
        "ODD" => Some(even_odd_fn(args, lookup, false)),
        "ISEVEN" => Some(is_even_odd_fn(args, lookup, true)),
        "ISODD" => Some(is_even_odd_fn(args, lookup, false)),
        "T" => Some(t_fn(args, lookup)),
        "TYPE" => Some(type_fn(args, lookup)),
        "FIXED" => Some(fixed_fn(args, lookup)),
        "DOLLAR" => Some(dollar_fn(args, lookup)),
        "NUMBERVALUE" => Some(numbervalue_fn(args, lookup)),
        "FORMULATEXT" => Some(formulatext_fn(args)),
        "ISFORMULA" => Some(isformula_fn(args)),
        _ => None,
    }
}

fn subtotal(args: &[Expr], lookup: Lookup) -> Value {
    if args.len() < 2 {
        return Value::Error(CalcError::Value);
    }
    let code = match arg_number(args, 0, lookup) {
        Ok(n) => n.trunc() as i32,
        Err(e) => return Value::Error(e),
    };
    let (ignore_hidden, op) = match code {
        1..=11 => (false, code),
        101..=111 => (true, code - 100),
        _ => return Value::Error(CalcError::Value),
    };

    let mut all_values: Vec<Value> = Vec::new();
    for arg in &args[1..] {
        match arg {
            Expr::Range { start, end } | Expr::IndirectRange { start, end } => {
                let coords: Vec<CellRef> =
                    if let Some(occ) = eval_context::occupied_in_range(*start, *end) {
                        occ
                    } else {
                        let area = eval_context::range_area(*start, *end);
                        if area > eval_context::MAX_DENSE_RANGE_CELLS {
                            return Value::Error(CalcError::Num);
                        }
                        let mut v = Vec::with_capacity(area);
                        for r in start.row.min(end.row)..=start.row.max(end.row) {
                            for c in start.col.min(end.col)..=start.col.max(end.col) {
                                v.push(CellRef { row: r, col: c });
                            }
                        }
                        v
                    };
                for c in coords {
                    if ignore_hidden && eval_context::is_row_hidden(c.row) {
                        continue;
                    }
                    if let Some(raw) = eval_context::raw_cell(None, c) {
                        if raw
                            .trim_start()
                            .to_ascii_uppercase()
                            .starts_with("=SUBTOTAL(")
                        {
                            continue;
                        }
                    }
                    all_values.push(lookup(c));
                }
            }
            Expr::Cell(c) => {
                if ignore_hidden && eval_context::is_row_hidden(c.row) {
                    continue;
                }
                if let Some(raw) = eval_context::raw_cell(None, *c) {
                    if raw
                        .trim_start()
                        .to_ascii_uppercase()
                        .starts_with("=SUBTOTAL(")
                    {
                        continue;
                    }
                }
                all_values.push(lookup(*c));
            }
            _ => all_values.push(eval_expr(arg, lookup)),
        }
    }

    let mut nums = Vec::new();
    let mut non_empty = 0usize;
    for v in &all_values {
        match v {
            Value::Error(e) => return Value::Error(*e),
            Value::Number(n) => {
                nums.push(*n);
                non_empty += 1;
            }
            Value::Empty => {}
            _ => non_empty += 1,
        }
    }

    fn finite_number(n: f64) -> Value {
        if n.is_finite() {
            Value::Number(n)
        } else {
            Value::Error(CalcError::Num)
        }
    }

    match op {
        1 => {
            if nums.is_empty() {
                Value::Error(CalcError::DivZero)
            } else {
                finite_number(nums.iter().sum::<f64>() / nums.len() as f64)
            }
        }
        2 => Value::Number(nums.len() as f64),
        3 => Value::Number(non_empty as f64),
        4 => Value::Number(nums.iter().copied().reduce(f64::max).unwrap_or(0.0)),
        5 => Value::Number(nums.iter().copied().reduce(f64::min).unwrap_or(0.0)),
        6 => finite_number(if nums.is_empty() {
            0.0
        } else {
            nums.iter().product()
        }),
        7 | 8 => {
            let sample = op == 7;
            let needed = if sample { 2 } else { 1 };
            if nums.len() < needed {
                return Value::Error(CalcError::DivZero);
            }
            let mean = nums.iter().sum::<f64>() / nums.len() as f64;
            let sq: f64 = nums.iter().map(|v| (v - mean).powi(2)).sum();
            let denom = if sample { nums.len() - 1 } else { nums.len() } as f64;
            finite_number((sq / denom).sqrt())
        }
        9 => finite_number(nums.iter().sum()),
        10 | 11 => {
            let sample = op == 10;
            let needed = if sample { 2 } else { 1 };
            if nums.len() < needed {
                return Value::Error(CalcError::DivZero);
            }
            let mean = nums.iter().sum::<f64>() / nums.len() as f64;
            let sq: f64 = nums.iter().map(|v| (v - mean).powi(2)).sum();
            let denom = if sample { nums.len() - 1 } else { nums.len() } as f64;
            finite_number(sq / denom)
        }
        _ => Value::Error(CalcError::Value),
    }
}

fn row_fn(args: &[Expr]) -> Value {
    if args.is_empty() {
        return eval_context::current_cell()
            .map(|c| Value::Number((c.row + 1) as f64))
            .unwrap_or(Value::Error(CalcError::Ref));
    }
    if args.len() != 1 {
        return Value::Error(CalcError::Value);
    }
    match &args[0] {
        Expr::Cell(c) => Value::Number((c.row + 1) as f64),
        Expr::SheetCell { sheet, cell: c } => {
            if eval_context::sheet_exists(sheet) {
                Value::Number((c.row + 1) as f64)
            } else {
                Value::Error(CalcError::Ref)
            }
        }
        Expr::Range { start, .. } | Expr::IndirectRange { start, .. } => {
            Value::Number((start.row + 1) as f64)
        }
        Expr::SheetRange { sheet, start, .. } => {
            if eval_context::sheet_exists(sheet) {
                Value::Number((start.row + 1) as f64)
            } else {
                Value::Error(CalcError::Ref)
            }
        }
        _ => Value::Error(CalcError::Value),
    }
}

fn column_fn(args: &[Expr]) -> Value {
    if args.is_empty() {
        return eval_context::current_cell()
            .map(|c| Value::Number((c.col + 1) as f64))
            .unwrap_or(Value::Error(CalcError::Ref));
    }
    if args.len() != 1 {
        return Value::Error(CalcError::Value);
    }
    match &args[0] {
        Expr::Cell(c) => Value::Number((c.col + 1) as f64),
        Expr::SheetCell { sheet, cell: c } => {
            if eval_context::sheet_exists(sheet) {
                Value::Number((c.col + 1) as f64)
            } else {
                Value::Error(CalcError::Ref)
            }
        }
        Expr::Range { start, .. } | Expr::IndirectRange { start, .. } => {
            Value::Number((start.col + 1) as f64)
        }
        Expr::SheetRange { sheet, start, .. } => {
            if eval_context::sheet_exists(sheet) {
                Value::Number((start.col + 1) as f64)
            } else {
                Value::Error(CalcError::Ref)
            }
        }
        _ => Value::Error(CalcError::Value),
    }
}

/// The `(start, end)` rectangle an OFFSET call denotes, without reading
/// any cell in it — aggregations over a sheet-sized OFFSET range iterate
/// its occupied cells sparsely through this (#130), while the function
/// itself keeps the dense materialization budget below.
pub(crate) fn offset_target_range(
    args: &[Expr],
    lookup: Lookup,
) -> Result<(CellRef, CellRef), CalcError> {
    if args.len() < 3 || args.len() > 5 {
        return Err(CalcError::Value);
    }
    let (base_start, base_end) = match &args[0] {
        Expr::Cell(c) => (*c, *c),
        Expr::Range { start, end } | Expr::IndirectRange { start, end } => (*start, *end),
        _ => return Err(CalcError::Value),
    };
    // Bound offsets in f64 before casting: a shift larger than the sheet is
    // necessarily out of bounds (`#REF!`), and unbounded casts/adds overflowed.
    let d_rows = match arg_number(args, 1, lookup) {
        Ok(n) if n.abs() <= crate::MAX_ROWS as f64 => n.trunc() as i64,
        Ok(_) => return Err(CalcError::Ref),
        Err(e) => return Err(e),
    };
    let d_cols = match arg_number(args, 2, lookup) {
        Ok(n) if n.abs() <= crate::MAX_COLUMNS as f64 => n.trunc() as i64,
        Ok(_) => return Err(CalcError::Ref),
        Err(e) => return Err(e),
    };
    let default_h =
        (base_end.row.max(base_start.row) - base_start.row.min(base_end.row) + 1) as f64;
    let default_w =
        (base_end.col.max(base_start.col) - base_start.col.min(base_end.col) + 1) as f64;
    let height = match opt_number(args, 3, default_h, lookup) {
        Ok(n) if n.trunc() >= 1.0 && n.trunc() <= crate::MAX_ROWS as f64 => n.trunc() as i64,
        Ok(_) => return Err(CalcError::Ref),
        Err(e) => return Err(e),
    };
    let width = match opt_number(args, 4, default_w, lookup) {
        Ok(n) if n.trunc() >= 1.0 && n.trunc() <= crate::MAX_COLUMNS as f64 => n.trunc() as i64,
        Ok(_) => return Err(CalcError::Ref),
        Err(e) => return Err(e),
    };
    let r0 = base_start.row.min(base_end.row) as i64 + d_rows;
    let c0 = base_start.col.min(base_end.col) as i64 + d_cols;
    let r1 = r0 + height - 1;
    let c1 = c0 + width - 1;
    if r0 < 0 || c0 < 0 || r1 >= crate::MAX_ROWS as i64 || c1 >= crate::MAX_COLUMNS as i64 {
        return Err(CalcError::Ref);
    }
    Ok((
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

/// `args` with each `OFFSET(...)` replaced by the reference it names, for
/// functions that need cells rather than values.
pub(crate) fn resolve_offsets(args: &[Expr], lookup: Lookup) -> Vec<Expr> {
    args.iter()
        .map(|arg| match arg {
            Expr::Func { name, args } if name == "OFFSET" => {
                match offset_target_range(args, lookup) {
                    Ok((start, end)) if start == end => Expr::Cell(start),
                    Ok((start, end)) => Expr::IndirectRange { start, end },
                    Err(error) => Expr::Error(error),
                }
            }
            other => other.clone(),
        })
        .collect()
}

fn offset_fn(args: &[Expr], lookup: Lookup) -> Value {
    let (start, end) = match offset_target_range(args, lookup) {
        Ok(range) => range,
        Err(e) => return Value::Error(e),
    };
    let height = (end.row - start.row + 1) as usize;
    let width = (end.col - start.col + 1) as usize;
    let area = height.saturating_mul(width);
    if area > eval_context::MAX_DENSE_RANGE_CELLS {
        return Value::Error(CalcError::Num);
    }
    if height == 1 && width == 1 {
        return lookup(start);
    }
    let mut items = Vec::with_capacity(area);
    for row in start.row..=end.row {
        for col in start.col..=end.col {
            items.push(lookup(CellRef { row, col }));
        }
    }
    Value::Array(items, height, width)
}

fn indirect_fn(args: &[Expr], lookup: Lookup) -> Value {
    if args.is_empty() || args.len() > 2 {
        return Value::Error(CalcError::Value);
    }
    // R1C1 style (`INDIRECT("R1C1", FALSE)`) is not supported.
    if let Some(second) = args.get(1) {
        if !matches!(second, Expr::Missing) {
            match to_bool(eval_expr(second, lookup)) {
                Ok(true) => {}
                Ok(false) => return Value::Error(CalcError::Ref),
                Err(e) => return Value::Error(e),
            }
        }
    }
    let text = match arg_text(args, 0, lookup) {
        Ok(s) => s,
        Err(e) => return Value::Error(e),
    };
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Value::Error(CalcError::Ref);
    }
    // Parse as a formula expression (A1, A1:B2, A:A, etc.). Ranges return a
    // dense array within the materialization budget (whole-column targets
    // are served sparsely inside aggregations via `flatten`); cross-sheet
    // targets on other sheets cannot be served by the local lookup.
    fn range_value(start: CellRef, end: CellRef, lookup: Lookup) -> Value {
        let area = eval_context::range_area(start, end);
        if area > eval_context::MAX_DENSE_RANGE_CELLS {
            return Value::Error(CalcError::Num);
        }
        let (top, bottom) = (start.row.min(end.row), start.row.max(end.row));
        let (left, right) = (start.col.min(end.col), start.col.max(end.col));
        if top == bottom && left == right {
            return lookup(start);
        }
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
    match parse_formula(trimmed) {
        Ok(f) => match &f.root {
            Expr::Cell(r) => lookup(*r),
            Expr::Range { start, end } | Expr::IndirectRange { start, end } => {
                range_value(*start, *end, lookup)
            }
            Expr::SheetCell { sheet, cell } if eval_context::is_active_sheet(sheet) => {
                lookup(*cell)
            }
            Expr::SheetRange { sheet, start, end } if eval_context::is_active_sheet(sheet) => {
                range_value(*start, *end, lookup)
            }
            _ => Value::Error(CalcError::Ref),
        },
        Err(_) => Value::Error(CalcError::Ref),
    }
}

fn address_fn(args: &[Expr], lookup: Lookup) -> Value {
    if args.len() < 2 || args.len() > 5 {
        return Value::Error(CalcError::Value);
    }
    let row = match arg_number(args, 0, lookup) {
        Ok(n) if n >= 1.0 && n <= crate::MAX_ROWS as f64 => n.trunc() as u32,
        Ok(_) => return Value::Error(CalcError::Value),
        Err(e) => return Value::Error(e),
    };
    let col = match arg_number(args, 1, lookup) {
        Ok(n) if n >= 1.0 && n <= crate::MAX_COLUMNS as f64 => n.trunc() as u32,
        Ok(_) => return Value::Error(CalcError::Value),
        Err(e) => return Value::Error(e),
    };
    let abs_num = match opt_number(args, 2, 1.0, lookup) {
        Ok(n) => n.trunc() as i32,
        Err(e) => return Value::Error(e),
    };
    let a1_style = match args.get(3) {
        None | Some(Expr::Missing) => true,
        Some(expr) => match to_bool(eval_expr(expr, lookup)) {
            Ok(b) => b,
            Err(e) => return Value::Error(e),
        },
    };
    let sheet_prefix = match args.get(4) {
        None | Some(Expr::Missing) => String::new(),
        Some(_) => match arg_text(args, 4, lookup) {
            Ok(s) if s.is_empty() => String::new(),
            Ok(s) if s.contains([' ', '\'', '!']) => {
                format!("'{}'!", s.replace('\'', "''"))
            }
            Ok(s) => format!("{s}!"),
            Err(e) => return Value::Error(e),
        },
    };
    let body = if a1_style {
        let mut c = col;
        let mut col_letters = String::new();
        while c > 0 {
            let rem = (c - 1) % 26;
            col_letters.insert(0, (b'A' + rem as u8) as char);
            c = (c - 1) / 26;
        }
        match abs_num {
            1 => format!("${col_letters}${row}"),
            2 => format!("{col_letters}${row}"),
            3 => format!("${col_letters}{row}"),
            4 => format!("{col_letters}{row}"),
            _ => return Value::Error(CalcError::Value),
        }
    } else {
        format!("R{row}C{col}")
    };
    Value::Text(format!("{sheet_prefix}{body}"))
}

fn fact_fn(args: &[Expr], lookup: Lookup) -> Value {
    if args.len() != 1 {
        return Value::Error(CalcError::Value);
    }
    let n = match arg_number(args, 0, lookup) {
        Ok(n) if n >= 0.0 => n.trunc() as u64,
        Ok(_) => return Value::Error(CalcError::Num),
        Err(e) => return Value::Error(e),
    };
    if n > 170 {
        return Value::Error(CalcError::Num);
    }
    let mut acc = 1.0f64;
    for i in 2..=n {
        acc *= i as f64;
    }
    Value::Number(acc)
}

fn gcd_pair(mut a: u64, mut b: u64) -> u64 {
    while b != 0 {
        let r = a % b;
        a = b;
        b = r;
    }
    a
}

fn gcd_fn(args: &[Expr], lookup: Lookup) -> Value {
    if args.is_empty() {
        return Value::Error(CalcError::Value);
    }
    let nums = match numbers(args, lookup) {
        Ok(v) => v,
        Err(e) => return Value::Error(e),
    };
    let mut acc = 0u64;
    for n in nums {
        // NaN is not rejected here (it truncates to 0), so exclude it explicitly.
        if !(0.0..=9e15).contains(&n) && !n.is_nan() {
            return Value::Error(CalcError::Num);
        }
        acc = gcd_pair(acc, n.trunc() as u64);
    }
    Value::Number(acc as f64)
}

fn lcm_fn(args: &[Expr], lookup: Lookup) -> Value {
    if args.is_empty() {
        return Value::Error(CalcError::Value);
    }
    let nums = match numbers(args, lookup) {
        Ok(v) => v,
        Err(e) => return Value::Error(e),
    };
    if nums.is_empty() {
        return Value::Number(0.0);
    }
    let mut acc = 1u64;
    for n in nums {
        // NaN is not rejected here (it truncates to 0), so exclude it explicitly.
        if !(0.0..=9e15).contains(&n) && !n.is_nan() {
            return Value::Error(CalcError::Num);
        }
        let v = n.trunc() as u64;
        if v == 0 {
            return Value::Number(0.0);
        }
        let g = gcd_pair(acc, v);
        acc = match (acc / g).checked_mul(v) {
            Some(prod) => prod,
            None => return Value::Error(CalcError::Num),
        };
    }
    Value::Number(acc as f64)
}

fn combin_fn(args: &[Expr], lookup: Lookup) -> Value {
    if args.len() != 2 {
        return Value::Error(CalcError::Value);
    }
    let n = match arg_number(args, 0, lookup) {
        Ok(x) if x >= 0.0 => x.trunc() as u64,
        Ok(_) => return Value::Error(CalcError::Num),
        Err(e) => return Value::Error(e),
    };
    let k = match arg_number(args, 1, lookup) {
        Ok(x) if x >= 0.0 => x.trunc() as u64,
        Ok(_) => return Value::Error(CalcError::Num),
        Err(e) => return Value::Error(e),
    };
    if k > n {
        return Value::Error(CalcError::Num);
    }
    let k = k.min(n - k);
    let mut res = 1.0f64;
    for i in 1..=k {
        res = res * ((n - k + i) as f64) / (i as f64);
        if !res.is_finite() {
            return Value::Error(CalcError::Num);
        }
    }
    Value::Number(res.round())
}

fn sumsq_fn(args: &[Expr], lookup: Lookup) -> Value {
    if args.is_empty() {
        return Value::Error(CalcError::Value);
    }
    match numbers(args, lookup) {
        Ok(vals) => {
            let s: f64 = vals.iter().map(|v| v * v).sum();
            if s.is_finite() {
                Value::Number(s)
            } else {
                Value::Error(CalcError::Num)
            }
        }
        Err(e) => Value::Error(e),
    }
}

fn even_odd_fn(args: &[Expr], lookup: Lookup, even: bool) -> Value {
    if args.len() != 1 {
        return Value::Error(CalcError::Value);
    }
    let n = match arg_number(args, 0, lookup) {
        Ok(x) => x,
        Err(e) => return Value::Error(e),
    };
    if n == 0.0 {
        return Value::Number(if even { 0.0 } else { 1.0 });
    }
    let abs_ceil = n.abs().ceil();
    // Beyond i64 range the cast saturates and `k += 1` overflowed (panic in
    // debug, wrapped wrong sign in release). Excel-scale magnitudes that
    // large are integral float values; report `#NUM!` instead of panicking.
    if abs_ceil >= 9.223_372_036_854_776e18 {
        return Value::Error(CalcError::Num);
    }
    let mut k = abs_ceil as i64;
    if (even && k % 2 != 0) || (!even && k % 2 == 0) {
        k = match k.checked_add(1) {
            Some(next) => next,
            None => return Value::Error(CalcError::Num),
        };
    }
    Value::Number((k as f64).copysign(n))
}

fn is_even_odd_fn(args: &[Expr], lookup: Lookup, even: bool) -> Value {
    if args.len() != 1 {
        return Value::Error(CalcError::Value);
    }
    match eval_expr(&args[0], lookup) {
        Value::Bool(_) => Value::Error(CalcError::Value),
        other => match crate::functions_util::to_number(other) {
            Ok(n) => {
                // Float remainder is exact; an `as i64` cast saturates.
                Value::Bool((n.trunc() % 2.0 == 0.0) == even)
            }
            Err(e) => Value::Error(e),
        },
    }
}

fn t_fn(args: &[Expr], lookup: Lookup) -> Value {
    if args.len() != 1 {
        return Value::Error(CalcError::Value);
    }
    match eval_expr(&args[0], lookup) {
        Value::Text(s) => eval_context::capped_text_value(s),
        Value::Error(e) => Value::Error(e),
        _ => Value::Text(String::new()),
    }
}

fn type_fn(args: &[Expr], lookup: Lookup) -> Value {
    if args.len() != 1 {
        return Value::Error(CalcError::Value);
    }
    let code = match eval_expr(&args[0], lookup) {
        Value::Number(_) | Value::Empty => 1.0,
        Value::Text(_) => 2.0,
        Value::Bool(_) => 4.0,
        Value::Error(_) => 16.0,
        Value::Array(..) => 64.0,
        Value::Sparkline(..) => 64.0,
    };
    Value::Number(code)
}

fn format_grouped_number(n: f64, decimals: i32, commas: bool) -> String {
    let factor = 10f64.powi(decimals);
    let scaled = n * factor;
    // Too large to scale: there is nothing to round away.
    let rounded = if scaled.is_finite() {
        scaled.round() / factor
    } else {
        n
    };
    let neg = rounded < 0.0;
    let abs = rounded.abs();
    let formatted = if decimals >= 0 {
        format!("{abs:.prec$}", prec = decimals as usize)
    } else {
        format!("{}", abs.round())
    };
    let (int_part, frac_part) = match formatted.split_once('.') {
        Some((i, f)) => (i, Some(f)),
        None => (formatted.as_str(), None),
    };
    let grouped = if commas {
        let chars: Vec<char> = int_part.chars().collect();
        let mut out = String::with_capacity(chars.len() + chars.len() / 3);
        for (i, c) in chars.iter().enumerate() {
            if i > 0 && (chars.len() - i).is_multiple_of(3) {
                out.push(',');
            }
            out.push(*c);
        }
        out
    } else {
        int_part.to_string()
    };
    let sign = if neg && abs != 0.0 { "-" } else { "" };
    match frac_part {
        Some(f) => format!("{sign}{grouped}.{f}"),
        None => format!("{sign}{grouped}"),
    }
}

fn fixed_fn(args: &[Expr], lookup: Lookup) -> Value {
    if args.is_empty() || args.len() > 3 {
        return Value::Error(CalcError::Value);
    }
    let n = match arg_number(args, 0, lookup) {
        Ok(x) => x,
        Err(e) => return Value::Error(e),
    };
    let decimals = match opt_number(args, 1, 2.0, lookup) {
        Ok(x) => (x.trunc() as i32).clamp(-10, 10),
        Err(e) => return Value::Error(e),
    };
    let no_commas = match args.get(2) {
        None | Some(Expr::Missing) => false,
        Some(expr) => match to_bool(eval_expr(expr, lookup)) {
            Ok(b) => b,
            Err(e) => return Value::Error(e),
        },
    };
    Value::Text(format_grouped_number(n, decimals, !no_commas))
}

fn dollar_fn(args: &[Expr], lookup: Lookup) -> Value {
    if args.is_empty() || args.len() > 2 {
        return Value::Error(CalcError::Value);
    }
    let n = match arg_number(args, 0, lookup) {
        Ok(x) => x,
        Err(e) => return Value::Error(e),
    };
    let decimals = match opt_number(args, 1, 2.0, lookup) {
        Ok(x) => (x.trunc() as i32).clamp(-10, 10),
        Err(e) => return Value::Error(e),
    };
    let formatted = format_grouped_number(n.abs(), decimals, true);
    // An amount that rounds to zero carries no sign.
    if n < 0.0 && formatted.bytes().any(|b| matches!(b, b'1'..=b'9')) {
        Value::Text(format!("(${formatted})"))
    } else {
        Value::Text(format!("${formatted}"))
    }
}

fn numbervalue_fn(args: &[Expr], lookup: Lookup) -> Value {
    if args.is_empty() || args.len() > 3 {
        return Value::Error(CalcError::Value);
    }
    let text = match arg_text(args, 0, lookup) {
        Ok(s) => s,
        Err(e) => return Value::Error(e),
    };
    let dec_sep = match args.get(1) {
        None | Some(Expr::Missing) => ".".to_string(),
        Some(_) => match arg_text(args, 1, lookup) {
            Ok(s) if !s.is_empty() => s.chars().take(1).collect(),
            Ok(_) => return Value::Error(CalcError::Value),
            Err(e) => return Value::Error(e),
        },
    };
    let grp_sep = match args.get(2) {
        None | Some(Expr::Missing) => ",".to_string(),
        Some(_) => match arg_text(args, 2, lookup) {
            Ok(s) if !s.is_empty() => s.chars().take(1).collect(),
            Ok(_) => return Value::Error(CalcError::Value),
            Err(e) => return Value::Error(e),
        },
    };
    if dec_sep == grp_sep {
        return Value::Error(CalcError::Value);
    }
    let mut s: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    if s.is_empty() {
        return Value::Number(0.0);
    }
    let mut pct_count = 0usize;
    while s.ends_with('%') {
        s.pop();
        pct_count += 1;
    }
    let cleaned = s.replace(&grp_sep, "").replace(&dec_sep, ".");
    match crate::number_text::parse_finite_number(&cleaned) {
        Some(mut n) => {
            for _ in 0..pct_count {
                n /= 100.0;
            }
            Value::Number(n)
        }
        None => Value::Error(CalcError::Value),
    }
}

fn formulatext_fn(args: &[Expr]) -> Value {
    if args.len() != 1 {
        return Value::Error(CalcError::Value);
    }
    let (sheet_opt, cell) = match &args[0] {
        Expr::Cell(c) => (None, *c),
        Expr::SheetCell { sheet, cell } => (Some(sheet.as_str()), *cell),
        _ => return Value::Error(CalcError::NA),
    };
    match eval_context::raw_cell(sheet_opt, cell) {
        Some(raw) if raw.starts_with('=') => Value::Text(raw),
        _ => Value::Error(CalcError::NA),
    }
}

fn isformula_fn(args: &[Expr]) -> Value {
    if args.len() != 1 {
        return Value::Error(CalcError::Value);
    }
    let (sheet_opt, cell) = match &args[0] {
        Expr::Cell(c) => (None, *c),
        Expr::SheetCell { sheet, cell } => (Some(sheet.as_str()), *cell),
        _ => return Value::Error(CalcError::Value),
    };
    let is_f = eval_context::raw_cell(sheet_opt, cell).is_some_and(|raw| raw.starts_with('='));
    Value::Bool(is_f)
}
