//! Multi-rule Sort and Multi-condition Filter builders for the Organize inspector.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::{CellRef, Sheet, Value};

/// One sort level in a multi-column sort specification.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SortRule {
    pub col: u32,
    pub ascending: bool,
}

/// Comparison operator for a multi-rule filter condition.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum FilterOp {
    #[default]
    Contains,
    Equals,
    NotEquals,
    GreaterThan,
    LessThan,
    IsEmpty,
    NotEmpty,
}

impl FilterOp {
    pub fn label(self) -> &'static str {
        match self {
            Self::Contains => "contains",
            Self::Equals => "is",
            Self::NotEquals => "is not",
            Self::GreaterThan => ">",
            Self::LessThan => "<",
            Self::IsEmpty => "is blank",
            Self::NotEmpty => "is not blank",
        }
    }

    pub fn from_index(idx: i32) -> Self {
        match idx {
            1 => Self::Equals,
            2 => Self::NotEquals,
            3 => Self::GreaterThan,
            4 => Self::LessThan,
            5 => Self::IsEmpty,
            6 => Self::NotEmpty,
            _ => Self::Contains,
        }
    }

    pub fn index(self) -> i32 {
        match self {
            Self::Contains => 0,
            Self::Equals => 1,
            Self::NotEquals => 2,
            Self::GreaterThan => 3,
            Self::LessThan => 4,
            Self::IsEmpty => 5,
            Self::NotEmpty => 6,
        }
    }
}

/// One column filter rule in the Organize rule builder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FilterCondition {
    pub col: u32,
    pub op: FilterOp,
    pub value: String,
    pub enabled: bool,
}

fn parse_num(raw: &str) -> Option<f64> {
    let trimmed = raw.trim();
    let is_pct = trimmed.ends_with('%');
    let parsed = trimmed
        .trim_start_matches('$')
        .trim_end_matches('%')
        .replace(',', "")
        .parse::<f64>()
        .ok()
        .filter(|n| n.is_finite())?;
    Some(if is_pct { parsed / 100.0 } else { parsed })
}

/// Evaluate whether `cell_text` satisfies a single [`FilterCondition`].
pub fn matches_filter_condition(cell_text: &str, cond: &FilterCondition) -> bool {
    if !cond.enabled {
        return true;
    }
    let trimmed = cell_text.trim();
    let needle = cond.value.trim();
    match cond.op {
        FilterOp::Contains => trimmed
            .to_ascii_lowercase()
            .contains(&needle.to_ascii_lowercase()),
        FilterOp::Equals => trimmed.eq_ignore_ascii_case(needle),
        FilterOp::NotEquals => !trimmed.eq_ignore_ascii_case(needle),
        FilterOp::GreaterThan => match (parse_num(trimmed), parse_num(needle)) {
            (Some(a), Some(b)) => a > b,
            _ => trimmed.to_ascii_lowercase() > needle.to_ascii_lowercase(),
        },
        FilterOp::LessThan => match (parse_num(trimmed), parse_num(needle)) {
            (Some(a), Some(b)) => a < b,
            _ => trimmed.to_ascii_lowercase() < needle.to_ascii_lowercase(),
        },
        FilterOp::IsEmpty => trimmed.is_empty(),
        FilterOp::NotEmpty => !trimmed.is_empty(),
    }
}

fn display_for_filter(
    sheet: &Sheet,
    values: &HashMap<CellRef, Value>,
    row: u32,
    col: u32,
) -> String {
    let cell = CellRef { row, col };
    match values.get(&cell) {
        Some(Value::Number(n)) => format!("{n}"),
        Some(Value::Text(s)) => s.clone(),
        Some(Value::Bool(b)) => if *b { "TRUE" } else { "FALSE" }.to_string(),
        Some(Value::Error(e)) => format!("#{}", e.code()),
        _ => sheet.raw(cell).unwrap_or("").to_string(),
    }
}

/// Apply all enabled `conditions` (AND semantics) over `start_row..=end_row`.
/// Returns the number of visible (matching) data rows.
pub fn apply_multi_filter(
    sheet: &mut Sheet,
    values: &HashMap<CellRef, Value>,
    header_row: u32,
    start_row: u32,
    end_row: u32,
    conditions: &[FilterCondition],
) -> usize {
    let mut visible = 0usize;
    for row in start_row..=end_row {
        if row == header_row {
            sheet.hidden_rows.remove(&row);
            continue;
        }
        let passes = conditions.iter().all(|cond| {
            let text = display_for_filter(sheet, values, row, cond.col);
            matches_filter_condition(&text, cond)
        });
        if passes {
            sheet.hidden_rows.remove(&row);
            visible += 1;
        } else {
            sheet.hidden_rows.insert(row);
        }
    }
    visible
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percentage_filter_operands_scale_by_100() {
        let cond = FilterCondition {
            col: 0,
            op: FilterOp::GreaterThan,
            value: "50%".to_string(),
            enabled: true,
        };
        assert!(matches_filter_condition("0.6", &cond));
        assert!(!matches_filter_condition("0.4", &cond));
        assert!(!matches_filter_condition("40%", &cond));
    }
    use crate::evaluate;

    #[test]
    fn multi_condition_filter_hides_non_matching_rows() {
        let mut sheet = Sheet::new("Data");
        sheet.set_str("A1", "Item");
        sheet.set_str("B1", "Cost");
        sheet.set_str("A2", "Apple");
        sheet.set_str("B2", "120");
        sheet.set_str("A3", "Apricot");
        sheet.set_str("B3", "40");
        sheet.set_str("A4", "Banana");
        sheet.set_str("B4", "200");
        let vals = evaluate(&sheet);
        let conds = vec![
            FilterCondition {
                col: 0,
                op: FilterOp::Contains,
                value: "ap".to_string(),
                enabled: true,
            },
            FilterCondition {
                col: 1,
                op: FilterOp::GreaterThan,
                value: "50".to_string(),
                enabled: true,
            },
        ];
        let visible = apply_multi_filter(&mut sheet, &vals, 0, 1, 3, &conds);
        assert_eq!(visible, 1);
        assert!(!sheet.hidden_rows.contains(&1));
        assert!(sheet.hidden_rows.contains(&2));
        assert!(sheet.hidden_rows.contains(&3));
    }
}
