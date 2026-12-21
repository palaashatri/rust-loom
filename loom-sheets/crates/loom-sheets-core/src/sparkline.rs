//! Sparkline formula function (`=SPARKLINE(range, [type])`) and mini-chart encoding.

use crate::{eval_expr, CalcError, CellRef, Expr, Value};

/// Marker prefix emitted by `=SPARKLINE(...)` so grid cells render inline mini-charts.
pub const SPARKLINE_PREFIX: &str = "__sparkline__:";

/// Visual variant of an inline cell sparkline.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SparklineKind {
    #[default]
    Line,
    Bar,
    WinLoss,
}

impl SparklineKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Line => "line",
            Self::Bar => "bar",
            Self::WinLoss => "winloss",
        }
    }

    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "bar" | "column" => Self::Bar,
            "winloss" | "win-loss" | "win_loss" => Self::WinLoss,
            _ => Self::Line,
        }
    }
}

/// Encode a sparkline kind and numeric series into a cell display marker.
pub fn encode_sparkline(kind: SparklineKind, values: &[f64]) -> String {
    let vals: Vec<String> = values
        .iter()
        .filter(|v| v.is_finite())
        .map(|v| v.to_string())
        .collect();
    format!("{SPARKLINE_PREFIX}{}:{}", kind.as_str(), vals.join(","))
}

/// Decode a cell sparkline marker into its kind and raw numeric values.
pub fn decode_sparkline(raw: &str) -> Option<(SparklineKind, Vec<f64>)> {
    let body = raw.strip_prefix(SPARKLINE_PREFIX)?;
    let (kind_raw, vals_raw) = body.split_once(':')?;
    let kind = SparklineKind::parse(kind_raw);
    let values = if vals_raw.trim().is_empty() {
        Vec::new()
    } else {
        vals_raw
            .split(',')
            .filter_map(|s| s.trim().parse::<f64>().ok())
            .filter(|v| v.is_finite())
            .collect()
    };
    Some((kind, values))
}

/// Normalize sparkline data into `0.0..=1.0` coordinates (with `0.5` for flat series).
pub fn normalize_sparkline(values: &[f64]) -> Vec<f32> {
    if values.is_empty() {
        return Vec::new();
    }
    let min = values.iter().copied().fold(f64::INFINITY, f64::min);
    let max = values.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    if !min.is_finite() || !max.is_finite() {
        return Vec::new();
    }
    let span = max - min;
    if span.abs() < f64::EPSILON {
        return vec![0.5; values.len()];
    }
    values
        .iter()
        .map(|v| ((v - min) / span).clamp(0.0, 1.0) as f32)
        .collect()
}

/// Build an SVG path string inside `(width, height)` for a line sparkline.
pub fn sparkline_svg_path(values: &[f64], width: f32, height: f32) -> String {
    let norm = normalize_sparkline(values);
    if norm.is_empty() || width <= 2.0 || height <= 2.0 {
        return String::new();
    }
    let pad = 2.0_f32;
    let inner_w = (width - 2.0 * pad).max(1.0);
    let inner_h = (height - 2.0 * pad).max(1.0);
    let denom = (norm.len().saturating_sub(1)).max(1) as f32;
    let mut path = String::new();
    for (idx, n) in norm.iter().enumerate() {
        let x = if norm.len() == 1 {
            pad + inner_w * 0.5
        } else {
            pad + (idx as f32 / denom) * inner_w
        };
        let y = pad + (1.0 - n) * inner_h;
        if idx == 0 {
            path.push_str(&format!("M {x:.1} {y:.1}"));
        } else {
            path.push_str(&format!(" L {x:.1} {y:.1}"));
        }
    }
    path
}

/// Build an SVG path string inside `(width, height)` for any [`SparklineKind`].
pub fn sparkline_path_commands(
    kind: SparklineKind,
    values: &[f64],
    width: f32,
    height: f32,
) -> String {
    match kind {
        SparklineKind::Line => sparkline_svg_path(values, width, height),
        SparklineKind::Bar => {
            let norm = normalize_sparkline(values);
            if norm.is_empty() || width <= 2.0 || height <= 2.0 {
                return String::new();
            }
            let pad = 2.0_f32;
            let inner_w = (width - 2.0 * pad).max(1.0);
            let inner_h = (height - 2.0 * pad).max(1.0);
            let bottom = pad + inner_h;
            let step = inner_w / norm.len() as f32;
            let mut path = String::new();
            for (idx, n) in norm.iter().enumerate() {
                let x = pad + (idx as f32 + 0.5) * step;
                let bar_h = (n * inner_h).max(1.0);
                let top = bottom - bar_h;
                if !path.is_empty() {
                    path.push(' ');
                }
                path.push_str(&format!("M {x:.1} {bottom:.1} L {x:.1} {top:.1}"));
            }
            path
        }
        SparklineKind::WinLoss => {
            if values.is_empty() || width <= 2.0 || height <= 2.0 {
                return String::new();
            }
            let pad = 2.0_f32;
            let inner_w = (width - 2.0 * pad).max(1.0);
            let inner_h = (height - 2.0 * pad).max(1.0);
            let mid = pad + inner_h * 0.5;
            let step = inner_w / values.len() as f32;
            let mut path = String::new();
            for (idx, &v) in values.iter().enumerate() {
                if !v.is_finite() || v == 0.0 {
                    continue;
                }
                let x = pad + (idx as f32 + 0.5) * step;
                let y_end = if v > 0.0 { pad } else { pad + inner_h };
                if !path.is_empty() {
                    path.push(' ');
                }
                path.push_str(&format!("M {x:.1} {mid:.1} L {x:.1} {y_end:.1}"));
            }
            path
        }
    }
}

/// Evaluate `=SPARKLINE(range, [type])`.
pub(crate) fn eval_sparkline_function(
    name: &str,
    raw_args: &[Expr],
    lookup: &dyn Fn(CellRef) -> Value,
) -> Option<Value> {
    if name != "SPARKLINE" {
        return None;
    }
    if raw_args.is_empty() || raw_args.len() > 2 {
        return Some(Value::Error(CalcError::Value));
    }
    let values = match &raw_args[0] {
        Expr::Range { start: a, end: b } | Expr::IndirectRange { start: a, end: b } => {
            let mut nums = Vec::new();
            let r0 = a.row.min(b.row);
            let r1 = a.row.max(b.row);
            let c0 = a.col.min(b.col);
            let c1 = a.col.max(b.col);
            for r in r0..=r1 {
                for c in c0..=c1 {
                    match lookup(CellRef { row: r, col: c }) {
                        Value::Number(n) if n.is_finite() => nums.push(n),
                        Value::Error(err) => return Some(Value::Error(err)),
                        _ => {}
                    }
                }
            }
            nums
        }
        other => match eval_expr(other, lookup) {
            Value::Number(n) if n.is_finite() => vec![n],
            Value::Error(err) => return Some(Value::Error(err)),
            _ => Vec::new(),
        },
    };
    let kind = if raw_args.len() == 2 {
        match eval_expr(&raw_args[1], lookup) {
            Value::Text(s) => SparklineKind::parse(&s),
            Value::Error(err) => return Some(Value::Error(err)),
            _ => SparklineKind::Line,
        }
    } else {
        SparklineKind::Line
    };
    Some(Value::Sparkline(kind, values))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{evaluate, Sheet};

    #[test]
    fn sparkline_formula_evaluates_and_decodes_cleanly() {
        let mut sheet = Sheet::new("Spark");
        sheet.set_str("A1", "10");
        sheet.set_str("B1", "30");
        sheet.set_str("C1", "20");
        sheet.set_str("D1", "=SPARKLINE(A1:C1, \"bar\")");
        let vals = evaluate(&sheet);
        let d1 = vals.get(&CellRef::parse("D1").unwrap()).unwrap();
        let Value::Sparkline(kind, series) = d1 else {
            panic!("expected sparkline value, got {d1:?}");
        };
        assert_eq!(*kind, SparklineKind::Bar);
        assert_eq!(*series, vec![10.0, 30.0, 20.0]);
        let encoded = encode_sparkline(*kind, series);
        let (decoded_kind, decoded_series) = decode_sparkline(&encoded).expect("decode sparkline");
        assert_eq!(decoded_kind, SparklineKind::Bar);
        assert_eq!(decoded_series, *series);
        assert_eq!(normalize_sparkline(series), vec![0.0, 1.0, 0.5]);
        assert!(sparkline_svg_path(series, 64.0, 20.0).starts_with("M "));
        assert!(sparkline_path_commands(SparklineKind::Bar, series, 64.0, 20.0).contains("L "));
        assert!(
            sparkline_path_commands(SparklineKind::WinLoss, &[1.0, -2.0, 0.0], 64.0, 20.0)
                .contains("M ")
        );
    }

    #[test]
    fn sparkline_preserves_small_values_without_collapsing() {
        let small = [0.00001, 0.00002, 0.00003];
        let encoded = encode_sparkline(SparklineKind::Line, &small);
        let (_, decoded) = decode_sparkline(&encoded).expect("decode small sparkline");
        assert_eq!(normalize_sparkline(&decoded), vec![0.0, 0.5, 1.0]);
    }

    #[test]
    fn sparkline_scalar_comparison_concat_and_countifs() {
        let mut sheet = Sheet::new("SparkOps");
        sheet.set_str("A1", "10");
        sheet.set_str("D1", "=SPARKLINE(A1:A1)");
        sheet.set_str("E1", "=D1=42");
        sheet.set_str("F1", "=D1&\"x\"");
        sheet.set_str("G1", "=COUNTIFS(D1:D1,\"<>\")");
        let vals = evaluate(&sheet);
        assert_eq!(
            vals.get(&CellRef::parse("E1").unwrap()),
            Some(&Value::Bool(false))
        );
        assert_eq!(
            vals.get(&CellRef::parse("F1").unwrap()),
            Some(&Value::Text("x".to_string()))
        );
        assert_eq!(
            vals.get(&CellRef::parse("G1").unwrap()),
            Some(&Value::Number(1.0))
        );
    }
}
