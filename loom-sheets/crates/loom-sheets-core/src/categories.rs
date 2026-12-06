//! Smart row grouping and subtotals (Apple Numbers Categories parity).

use std::collections::{BTreeMap, BTreeSet, HashMap};

use serde::{Deserialize, Serialize};

use crate::{CellRef, Sheet, Value};

/// Aggregation applied to each category group's summary column.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum CategorySummaryOp {
    #[default]
    Count,
    Sum,
    Average,
    Min,
    Max,
}

impl CategorySummaryOp {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Count => "Count",
            Self::Sum => "Sum",
            Self::Average => "Average",
            Self::Min => "Min",
            Self::Max => "Max",
        }
    }

    pub fn from_index(idx: i32) -> Self {
        match idx {
            1 => Self::Sum,
            2 => Self::Average,
            3 => Self::Min,
            4 => Self::Max,
            _ => Self::Count,
        }
    }

    pub fn index(self) -> i32 {
        match self {
            Self::Count => 0,
            Self::Sum => 1,
            Self::Average => 2,
            Self::Min => 3,
            Self::Max => 4,
        }
    }
}

/// Active category grouping configuration for a worksheet.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct CategoryConfig {
    pub enabled: bool,
    pub group_by_col: u32,
    pub summary_col: Option<u32>,
    pub op: CategorySummaryOp,
    #[serde(default)]
    pub collapsed_keys: BTreeSet<String>,
}

/// Internal key for empty cells so they never collide with literal `"(Blank)"` text.
pub const BLANK_CATEGORY_KEY: &str = "\0blank";

/// One computed category group with its member rows and subtotal.
#[derive(Debug, Clone, PartialEq)]
pub struct CategoryGroup {
    pub key: String,
    pub row_indices: Vec<u32>,
    pub collapsed: bool,
    pub summary_value: Option<f64>,
}

impl CategoryGroup {
    pub fn display_label(&self) -> &str {
        if self.key == BLANK_CATEGORY_KEY {
            "(Blank)"
        } else {
            &self.key
        }
    }
}

fn cell_display(sheet: &Sheet, values: &HashMap<CellRef, Value>, row: u32, col: u32) -> String {
    let cell = CellRef { row, col };
    match values.get(&cell) {
        Some(Value::Number(n)) => format!("{n}"),
        Some(Value::Text(s)) => s.clone(),
        Some(Value::Bool(b)) => if *b { "TRUE" } else { "FALSE" }.to_string(),
        Some(Value::Error(e)) => format!("#{}", e.code()),
        _ => sheet.raw(cell).unwrap_or("").to_string(),
    }
}

fn numeric_value(
    sheet: &Sheet,
    values: &HashMap<CellRef, Value>,
    row: u32,
    col: u32,
) -> Option<f64> {
    let cell = CellRef { row, col };
    match values.get(&cell) {
        Some(Value::Number(n)) if n.is_finite() => Some(*n),
        _ => sheet
            .raw(cell)
            .and_then(|s| {
                s.trim()
                    .trim_start_matches('$')
                    .replace(',', "")
                    .parse::<f64>()
                    .ok()
            })
            .filter(|n| n.is_finite()),
    }
}

/// Group `start_row..=end_row` by `cfg.group_by_col` and compute per-group subtotals.
pub fn compute_category_groups(
    sheet: &Sheet,
    values: &HashMap<CellRef, Value>,
    start_row: u32,
    end_row: u32,
    cfg: &CategoryConfig,
) -> Vec<CategoryGroup> {
    if !cfg.enabled || start_row > end_row {
        return Vec::new();
    }
    let mut grouped: BTreeMap<String, Vec<u32>> = BTreeMap::new();
    for row in start_row..=end_row {
        let key = cell_display(sheet, values, row, cfg.group_by_col);
        let key = if key.trim().is_empty() {
            BLANK_CATEGORY_KEY.to_string()
        } else {
            key
        };
        grouped.entry(key).or_default().push(row);
    }

    let sum_col = cfg.summary_col.unwrap_or(cfg.group_by_col);
    grouped
        .into_iter()
        .map(|(key, row_indices)| {
            let nums: Vec<f64> = row_indices
                .iter()
                .filter_map(|&r| numeric_value(sheet, values, r, sum_col))
                .collect();
            let summary_value = match cfg.op {
                CategorySummaryOp::Count => Some(row_indices.len() as f64),
                CategorySummaryOp::Sum => Some(nums.iter().sum()),
                CategorySummaryOp::Average => {
                    (!nums.is_empty()).then(|| nums.iter().sum::<f64>() / nums.len() as f64)
                }
                CategorySummaryOp::Min => nums.iter().copied().reduce(f64::min),
                CategorySummaryOp::Max => nums.iter().copied().reduce(f64::max),
            };
            let collapsed = cfg.collapsed_keys.contains(&key);
            CategoryGroup {
                key,
                row_indices,
                collapsed,
                summary_value,
            }
        })
        .collect()
}

/// Apply group collapse visibility to `sheet.hidden_rows` for `groups`,
/// preserving rows hidden manually or by AutoFilter.
pub fn apply_category_collapse(sheet: &mut Sheet, groups: &[CategoryGroup]) {
    for group in groups {
        for &row in &group.row_indices {
            if group.collapsed {
                if !sheet.hidden_rows.contains(&row) {
                    sheet.category_hidden_rows.insert(row);
                    sheet.hidden_rows.insert(row);
                }
            } else if sheet.category_hidden_rows.remove(&row) {
                sheet.hidden_rows.remove(&row);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::evaluate;

    #[test]
    fn groups_and_computes_subtotals_and_collapse() {
        let mut sheet = Sheet::new("Sales");
        sheet.set_str("A1", "Region");
        sheet.set_str("B1", "Amount");
        sheet.set_str("A2", "North");
        sheet.set_str("B2", "100");
        sheet.set_str("A3", "South");
        sheet.set_str("B3", "50");
        sheet.set_str("A4", "North");
        sheet.set_str("B4", "200");
        let vals = evaluate(&sheet);
        let mut cfg = CategoryConfig {
            enabled: true,
            group_by_col: 0,
            summary_col: Some(1),
            op: CategorySummaryOp::Sum,
            collapsed_keys: BTreeSet::new(),
        };
        cfg.collapsed_keys.insert("South".to_string());
        let groups = compute_category_groups(&sheet, &vals, 1, 3, &cfg);
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].key, "North");
        assert_eq!(groups[0].summary_value, Some(300.0));
        assert!(!groups[0].collapsed);
        assert_eq!(groups[1].key, "South");
        assert_eq!(groups[1].summary_value, Some(50.0));
        assert!(groups[1].collapsed);

        apply_category_collapse(&mut sheet, &groups);
        assert!(sheet.hidden_rows.contains(&2));
        assert!(!sheet.hidden_rows.contains(&1));
    }
}
