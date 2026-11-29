//! Conditional formatting rules for worksheet cell ranges.

use std::collections::HashMap;

use crate::style::FillColor;
use crate::{CellRange, CellRef, Sheet, Value};

/// Comparison operator for a conditional formatting rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ConditionalOperator {
    GreaterThan,
    LessThan,
    EqualTo,
    Contains,
}

impl ConditionalOperator {
    /// Canonical lowercase key used in persistence and command strings.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::GreaterThan => "gt",
            Self::LessThan => "lt",
            Self::EqualTo => "eq",
            Self::Contains => "contains",
        }
    }

    /// Human-readable label for UI display.
    pub fn label(self) -> &'static str {
        match self {
            Self::GreaterThan => "Greater than",
            Self::LessThan => "Less than",
            Self::EqualTo => "Equal to",
            Self::Contains => "Contains",
        }
    }

    /// Parse an operator key (case-insensitive).
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "gt" | ">" | "greater" | "greater_than" => Some(Self::GreaterThan),
            "lt" | "<" | "less" | "less_than" => Some(Self::LessThan),
            "eq" | "=" | "==" | "equal" | "equal_to" | "equals" => Some(Self::EqualTo),
            "contains" => Some(Self::Contains),
            _ => None,
        }
    }
}

/// A single conditional formatting rule targeting a range of cells.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CellConditionalRule {
    /// Target cell range (inclusive).
    pub range: CellRange,
    /// Comparison operator.
    pub operator: ConditionalOperator,
    /// Operand value to compare against.
    pub value: String,
    /// Highlight fill color when the rule matches.
    pub fill: FillColor,
    /// Optional highlight text color (`0xRRGGBB`) when the rule matches.
    pub text_color: Option<u32>,
}

impl CellConditionalRule {
    /// Returns `true` if `display_value` satisfies this rule.
    pub fn matches(&self, display_value: &str) -> bool {
        let cell_trimmed = display_value.trim();
        let target_trimmed = self.value.trim();
        match self.operator {
            ConditionalOperator::GreaterThan => {
                match (parse_numeric(cell_trimmed), parse_numeric(target_trimmed)) {
                    (Some(a), Some(b)) => a > b,
                    _ => false,
                }
            }
            ConditionalOperator::LessThan => {
                match (parse_numeric(cell_trimmed), parse_numeric(target_trimmed)) {
                    (Some(a), Some(b)) => a < b,
                    _ => false,
                }
            }
            ConditionalOperator::EqualTo => {
                match (parse_numeric(cell_trimmed), parse_numeric(target_trimmed)) {
                    (Some(a), Some(b)) => (a - b).abs() < 1e-9,
                    _ => !cell_trimmed.is_empty() && cell_trimmed == target_trimmed,
                }
            }
            ConditionalOperator::Contains => {
                !target_trimmed.is_empty()
                    && cell_trimmed
                        .to_ascii_lowercase()
                        .contains(&target_trimmed.to_ascii_lowercase())
            }
        }
    }
}

fn parse_numeric(raw: &str) -> Option<f64> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let (body, is_percent) = match trimmed.strip_suffix('%') {
        Some(rest) => (rest.trim_end(), true),
        None => (trimmed, false),
    };
    let cleaned = body.trim_start_matches('$').replace(',', "");
    let value = cleaned.parse::<f64>().ok().filter(|n| n.is_finite())?;
    let scaled = if is_percent { value / 100.0 } else { value };
    scaled.is_finite().then_some(scaled)
}

/// Data bar conditional formatting rule for a numeric range.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct DataBarRule {
    pub range: CellRange,
    pub color: u32,
}

impl DataBarRule {
    /// Returns the normalized `[0.0, 1.0]` bar fill fraction for `value`.
    pub fn fraction(&self, value: f64, min: f64, max: f64) -> f32 {
        if !value.is_finite() || !min.is_finite() || !max.is_finite() || (max - min).abs() < 1e-12 {
            return 0.0;
        }
        ((value - min) / (max - min)).clamp(0.0, 1.0) as f32
    }
}

/// 2-color scale conditional formatting rule for a numeric range.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ColorScaleRule {
    pub range: CellRange,
    pub min_color: u32,
    pub max_color: u32,
}

impl ColorScaleRule {
    /// Linearly interpolates `0xRRGGBB` between `min_color` and `max_color`.
    pub fn interpolate(&self, value: f64, min: f64, max: f64) -> u32 {
        let t = if !value.is_finite()
            || !min.is_finite()
            || !max.is_finite()
            || (max - min).abs() < 1e-12
        {
            0.0
        } else {
            ((value - min) / (max - min)).clamp(0.0, 1.0)
        };
        let lerp = |shift: u32| -> u32 {
            let a = ((self.min_color >> shift) & 0xFF) as f64;
            let b = ((self.max_color >> shift) & 0xFF) as f64;
            (a + (b - a) * t).round().clamp(0.0, 255.0) as u32
        };
        (lerp(16) << 16) | (lerp(8) << 8) | lerp(0)
    }
}

/// WCAG 2.1 relative luminance for a `0xRRGGBB` sRGB color in `[0.0, 1.0]`.
pub fn relative_luminance(rgb: u32) -> f64 {
    let channel = |shift: u32| -> f64 {
        let c = ((rgb >> shift) & 0xFF) as f64 / 255.0;
        if c <= 0.03928 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * channel(16) + 0.7152 * channel(8) + 0.0722 * channel(0)
}

/// WCAG 2.1 contrast ratio between two `0xRRGGBB` sRGB colors (`1.0..=21.0`).
pub fn wcag_contrast_ratio(rgb_a: u32, rgb_b: u32) -> f64 {
    let lum_a = relative_luminance(rgb_a);
    let lum_b = relative_luminance(rgb_b);
    let (hi, lo) = if lum_a >= lum_b {
        (lum_a, lum_b)
    } else {
        (lum_b, lum_a)
    };
    (hi + 0.05) / (lo + 0.05)
}

/// Returns a foreground text RGB (`0xRRGGBB`) guaranteed to achieve at least
/// `4.5:1` WCAG AA contrast against `bg_rgb` across the entire 24-bit sRGB gamut.
pub fn readable_ink_for_fill(bg_rgb: u32) -> u32 {
    const DARK_INK: u32 = 0x111827;
    const PURE_BLACK: u32 = 0x000000;
    const PURE_WHITE: u32 = 0xFFFFFF;

    let ratio_dark = wcag_contrast_ratio(bg_rgb, DARK_INK);
    let ratio_white = wcag_contrast_ratio(bg_rgb, PURE_WHITE);
    if ratio_dark >= 4.5 && ratio_dark >= ratio_white {
        DARK_INK
    } else if ratio_white >= 4.5 {
        PURE_WHITE
    } else {
        PURE_BLACK
    }
}

/// Projected in-cell visual overlays for data bars and color scales.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ConditionalVisual {
    /// Normalized `[0.0, 1.0]` bar fill width (`0.0` = no bar).
    pub data_bar_fraction: f32,
    /// `0xRRGGBB` bar accent color, or `-1` when no bar applies.
    pub data_bar_color: i32,
    /// `0xRRGGBB` smooth color-scale fill, or `-1` when no color scale applies.
    pub color_scale_bg: i32,
    /// Guaranteed `>= 4.5:1` readable ink (`0xRRGGBB`) for `color_scale_bg`, or `-1`.
    pub color_scale_fg: i32,
}

impl Default for ConditionalVisual {
    fn default() -> Self {
        Self {
            data_bar_fraction: 0.0,
            data_bar_color: -1,
            color_scale_bg: -1,
            color_scale_fg: -1,
        }
    }
}

/// Precomputed per-rule `(min, max)` bounds for fast O(1)-when-empty viewport projection.
#[derive(Debug, Clone, Default)]
pub struct ConditionalVisualContext {
    data_bars: Vec<(DataBarRule, f64, f64)>,
    color_scales: Vec<(ColorScaleRule, f64, f64)>,
}

fn cell_numeric(sheet: &Sheet, values: &HashMap<CellRef, Value>, cell: CellRef) -> Option<f64> {
    match values.get(&cell) {
        Some(Value::Number(n)) if n.is_finite() => Some(*n),
        Some(Value::Empty) | None => sheet.raw(cell).and_then(parse_numeric),
        Some(Value::Text(s)) => parse_numeric(s),
        _ => None,
    }
}

fn range_numeric_bounds(
    sheet: &Sheet,
    values: &HashMap<CellRef, Value>,
    range: CellRange,
) -> Option<(f64, f64)> {
    let mut min_v = f64::INFINITY;
    let mut max_v = f64::NEG_INFINITY;
    let mut found = false;
    // Iterate only populated cells when the range is large to stay O(populated).
    let area =
        (range.end.row - range.start.row + 1) as u64 * (range.end.col - range.start.col + 1) as u64;
    if area <= 4_096 {
        for r in range.start.row..=range.end.row {
            for c in range.start.col..=range.end.col {
                if let Some(v) = cell_numeric(sheet, values, CellRef { row: r, col: c }) {
                    min_v = min_v.min(v);
                    max_v = max_v.max(v);
                    found = true;
                }
            }
        }
    } else {
        for (cell, _) in sheet.cells.iter() {
            if range.contains(*cell) {
                if let Some(v) = cell_numeric(sheet, values, *cell) {
                    min_v = min_v.min(v);
                    max_v = max_v.max(v);
                    found = true;
                }
            }
        }
    }
    found.then_some((min_v, max_v))
}

impl ConditionalVisualContext {
    /// Precompute range bounds for all data-bar and color-scale rules on `sheet`.
    pub fn from_sheet(sheet: &Sheet, values: &HashMap<CellRef, Value>) -> Self {
        if sheet.annotations.data_bars.is_empty() && sheet.annotations.color_scales.is_empty() {
            return Self::default();
        }
        let data_bars = sheet
            .annotations
            .data_bars
            .iter()
            .filter_map(|rule| {
                range_numeric_bounds(sheet, values, rule.range)
                    .map(|(min_v, max_v)| (rule.clone(), min_v, max_v))
            })
            .collect();
        let color_scales = sheet
            .annotations
            .color_scales
            .iter()
            .filter_map(|rule| {
                range_numeric_bounds(sheet, values, rule.range)
                    .map(|(min_v, max_v)| (rule.clone(), min_v, max_v))
            })
            .collect();
        Self {
            data_bars,
            color_scales,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.data_bars.is_empty() && self.color_scales.is_empty()
    }

    /// Evaluate the conditional data bar and color scale visuals for `cell`.
    pub fn visual_for(
        &self,
        sheet: &Sheet,
        values: &HashMap<CellRef, Value>,
        cell: CellRef,
    ) -> ConditionalVisual {
        if self.is_empty() {
            return ConditionalVisual::default();
        }
        let Some(val) = cell_numeric(sheet, values, cell) else {
            return ConditionalVisual::default();
        };
        let mut out = ConditionalVisual::default();
        for (rule, min_v, max_v) in self.data_bars.iter().rev() {
            if rule.range.contains(cell) {
                let frac = if (*max_v - *min_v).abs() < 1e-12 {
                    if val > 0.0 {
                        1.0
                    } else {
                        0.0
                    }
                } else {
                    rule.fraction(val, *min_v, *max_v)
                };
                out.data_bar_fraction = frac;
                out.data_bar_color = if rule.color == 0 {
                    -1
                } else {
                    (rule.color & 0x00FF_FFFF) as i32
                };
                break;
            }
        }
        for (rule, min_v, max_v) in self.color_scales.iter().rev() {
            if rule.range.contains(cell) {
                let bg = rule.interpolate(val, *min_v, *max_v) & 0x00FF_FFFF;
                out.color_scale_bg = bg as i32;
                out.color_scale_fg = (readable_ink_for_fill(bg) & 0x00FF_FFFF) as i32;
                break;
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::CellRef;

    fn sample_rule(op: ConditionalOperator, value: &str) -> CellConditionalRule {
        CellConditionalRule {
            range: CellRange::new(CellRef { row: 0, col: 0 }, CellRef { row: 5, col: 5 }),
            operator: op,
            value: value.to_string(),
            fill: FillColor::Red,
            text_color: Some(0x00C6_2828),
        }
    }

    #[test]
    fn numeric_gt_lt_eq_rules_handle_formatted_numbers() {
        let gt = sample_rule(ConditionalOperator::GreaterThan, "100");
        assert!(gt.matches("150"));
        assert!(gt.matches("$1,200.50"));
        assert!(!gt.matches("100"));
        assert!(!gt.matches("hello"));
        assert!(!gt.matches(""));

        let lt = sample_rule(ConditionalOperator::LessThan, "50");
        assert!(lt.matches("12.5"));
        assert!(lt.matches("-5"));
        assert!(!lt.matches("50"));
        assert!(!lt.matches("abc"));

        let eq = sample_rule(ConditionalOperator::EqualTo, "42");
        assert!(eq.matches("42"));
        assert!(eq.matches("42.0"));
        assert!(!eq.matches("42.1"));
    }

    #[test]
    fn text_eq_and_contains_rules() {
        let eq = sample_rule(ConditionalOperator::EqualTo, "PASS");
        assert!(eq.matches("PASS"));
        assert!(!eq.matches("pass"));
        assert!(!eq.matches(""));

        let contains = sample_rule(ConditionalOperator::Contains, "err");
        assert!(contains.matches("Error: #DIV/0!"));
        assert!(contains.matches("ERR"));
        assert!(!contains.matches("OK"));

        let empty_contains = sample_rule(ConditionalOperator::Contains, "");
        assert!(!empty_contains.matches("anything"));
    }

    #[test]
    fn operator_roundtrip() {
        for op in [
            ConditionalOperator::GreaterThan,
            ConditionalOperator::LessThan,
            ConditionalOperator::EqualTo,
            ConditionalOperator::Contains,
        ] {
            assert_eq!(ConditionalOperator::parse(op.as_str()), Some(op));
        }
        assert_eq!(ConditionalOperator::parse("unknown"), None);
    }

    #[test]
    fn percentage_values_compare_as_numeric_fractions() {
        let gt_point_two = sample_rule(ConditionalOperator::GreaterThan, "0.2");
        assert!(!gt_point_two.matches("12.5%"));
        assert!(gt_point_two.matches("25%"));

        let gt_twenty_pct = sample_rule(ConditionalOperator::GreaterThan, "20%");
        assert!(!gt_twenty_pct.matches("12.5%"));
        assert!(gt_twenty_pct.matches("0.25"));

        let eq_fraction = sample_rule(ConditionalOperator::EqualTo, "0.125");
        assert!(eq_fraction.matches("12.5%"));
    }

    #[test]
    fn databar_and_colorscale_normalize_values() {
        let bar = DataBarRule {
            range: CellRange::new(CellRef { row: 0, col: 0 }, CellRef { row: 2, col: 0 }),
            color: 0x002B_579A,
        };
        assert!((bar.fraction(50.0, 0.0, 100.0) - 0.5).abs() < 1e-6);

        let scale = ColorScaleRule {
            range: CellRange::new(CellRef { row: 0, col: 0 }, CellRef { row: 2, col: 0 }),
            min_color: 0x00FF_0000,
            max_color: 0x0000_FF00,
        };
        assert_eq!(scale.interpolate(0.0, 0.0, 100.0), 0x00FF_0000);
        assert_eq!(scale.interpolate(100.0, 0.0, 100.0), 0x0000_FF00);
    }

    #[test]
    fn readable_ink_guarantees_wcag_aa_across_color_gamut() {
        // Sample a dense 3D RGB cube (including dark, mid-tone, saturated, and bright colors).
        for r in (0..=255u32).step_by(17) {
            for g in (0..=255u32).step_by(17) {
                for b in (0..=255u32).step_by(17) {
                    let bg = (r << 16) | (g << 8) | b;
                    let fg = readable_ink_for_fill(bg);
                    let ratio = wcag_contrast_ratio(bg, fg);
                    assert!(
                        ratio >= 4.5,
                        "bg #{bg:06X} with fg #{fg:06X} only achieved {ratio:.2}:1 (< 4.5:1)"
                    );
                }
            }
        }
    }

    #[test]
    fn conditional_visual_context_projects_data_bars_and_color_scales() {
        let mut sheet = Sheet::new("CF");
        sheet.set_str("A1", "10");
        sheet.set_str("A2", "55");
        sheet.set_str("A3", "100");
        sheet.set_str("A4", "text");
        let range = CellRange::parse("A1:A4").unwrap();
        sheet.annotations.data_bars.push(DataBarRule {
            range,
            color: 0x2563EB,
        });
        sheet.annotations.color_scales.push(ColorScaleRule {
            range,
            min_color: 0xFEF2F2,
            max_color: 0x166534,
        });
        let values = crate::evaluate(&sheet);
        let ctx = ConditionalVisualContext::from_sheet(&sheet, &values);

        let v1 = ctx.visual_for(&sheet, &values, CellRef::parse("A1").unwrap());
        let v2 = ctx.visual_for(&sheet, &values, CellRef::parse("A2").unwrap());
        let v3 = ctx.visual_for(&sheet, &values, CellRef::parse("A3").unwrap());
        let v4 = ctx.visual_for(&sheet, &values, CellRef::parse("A4").unwrap());

        assert_eq!(v1.data_bar_fraction, 0.0);
        assert!((v2.data_bar_fraction - 0.5).abs() < 1e-5);
        assert_eq!(v3.data_bar_fraction, 1.0);
        assert_eq!(v3.data_bar_color, 0x2563EB);
        assert_eq!(v1.color_scale_bg, 0xFEF2F2);
        assert_eq!(v3.color_scale_bg, 0x166534);
        assert!(wcag_contrast_ratio(v1.color_scale_bg as u32, v1.color_scale_fg as u32) >= 4.5);
        assert!(wcag_contrast_ratio(v2.color_scale_bg as u32, v2.color_scale_fg as u32) >= 4.5);
        assert!(wcag_contrast_ratio(v3.color_scale_bg as u32, v3.color_scale_fg as u32) >= 4.5);
        assert_eq!(v4, ConditionalVisual::default());
    }
}
