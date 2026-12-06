//! Live persistent Pivot Table definitions and interactive Slicer models.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::pivot_builder::{plan_pivot_updates, PivotFieldConfig};
use crate::{CellRange, CellRef, PivotAggregation, Sheet};

/// Persisted live Pivot Table specification linked to a source range.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PivotDefinition {
    pub id: String,
    pub title: String,
    pub source_range: CellRange,
    pub row_field: u32,
    pub col_field: Option<u32>,
    pub value_field: u32,
    pub aggregation: PivotAggregation,
    pub destination_cell: CellRef,
    #[serde(default = "default_true")]
    pub auto_refresh: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_output_range: Option<CellRange>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_output_sheet: Option<String>,
}

fn default_true() -> bool {
    true
}

impl PivotDefinition {
    pub fn try_to_field_config(&self) -> Result<PivotFieldConfig, String> {
        let min_col = self.source_range.start.col;
        let max_col = self.source_range.end.col;
        let check_col = |label: &str, col: u32| -> Result<usize, String> {
            if col < min_col || col > max_col {
                Err(format!(
                    "pivot {label} column {col} is outside source range {min_col}..={max_col}"
                ))
            } else {
                Ok((col - min_col) as usize)
            }
        };
        let row_offset = check_col("row_field", self.row_field)?;
        let col_offset = self
            .col_field
            .map(|c| check_col("col_field", c))
            .transpose()?;
        let val_offset = check_col("value_field", self.value_field)?;
        Ok(PivotFieldConfig {
            source_range: self.source_range,
            row_fields: vec![row_offset],
            col_field: col_offset,
            value_fields: vec![(val_offset, self.aggregation)],
            filter_field: None,
            destination_new_sheet: false,
            destination_cell: Some(self.destination_cell),
            title: self.title.clone(),
        })
    }

    pub fn to_field_config(&self) -> PivotFieldConfig {
        let row_offset = self.row_field.saturating_sub(self.source_range.start.col) as usize;
        let col_offset = self
            .col_field
            .map(|c| c.saturating_sub(self.source_range.start.col) as usize);
        let val_offset = self.value_field.saturating_sub(self.source_range.start.col) as usize;
        PivotFieldConfig {
            source_range: self.source_range,
            row_fields: vec![row_offset],
            col_field: col_offset,
            value_fields: vec![(val_offset, self.aggregation)],
            filter_field: None,
            destination_new_sheet: false,
            destination_cell: Some(self.destination_cell),
            title: self.title.clone(),
        }
    }
}

/// Interactive canvas Slicer bound to one column of a source range.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SlicerDef {
    pub id: String,
    pub title: String,
    pub source_range: CellRange,
    pub field_col: u32,
    #[serde(default)]
    pub selected_values: BTreeSet<String>,
}

/// Recompute and write a [`PivotDefinition`]'s cells into `target` from `source`.
pub fn refresh_pivot_in_sheet(
    source: &Sheet,
    target: &mut Sheet,
    def: &mut PivotDefinition,
) -> Result<usize, String> {
    let cfg = def.try_to_field_config()?;
    let qualify_source = source.name != target.name;
    let updates = plan_pivot_updates(source, &cfg, def.destination_cell, qualify_source)?;
    let new_cells: BTreeSet<CellRef> = updates.iter().map(|(c, _, _)| *c).collect();
    if let Some(prev) = def
        .last_output_range
        .filter(|_| def.last_output_sheet.as_deref() == Some(target.name.as_str()))
    {
        for r in prev.start.row..=prev.end.row {
            for c in prev.start.col..=prev.end.col {
                let cr = CellRef { row: r, col: c };
                if !new_cells.contains(&cr) {
                    target.cells.remove(&cr);
                    let mut style = target.cell_style(cr);
                    style.bold = false;
                    target.set_cell_style(cr, style);
                }
            }
        }
    }
    let count = updates.len();
    let mut min_r = u32::MAX;
    let mut max_r = 0u32;
    let mut min_c = u32::MAX;
    let mut max_c = 0u32;
    for (cell, val, is_bold) in updates {
        min_r = min_r.min(cell.row);
        max_r = max_r.max(cell.row);
        min_c = min_c.min(cell.col);
        max_c = max_c.max(cell.col);
        if val.raw.is_empty() {
            target.cells.remove(&cell);
        } else if val.text {
            target.set_literal(cell, &val.raw);
        } else {
            target.set_raw(cell, &val.raw);
        }
        let mut style = target.cell_style(cell);
        style.bold = is_bold;
        target.set_cell_style(cell, style);
    }
    def.last_output_range = (count > 0).then(|| {
        CellRange::new(
            CellRef {
                row: min_r,
                col: min_c,
            },
            CellRef {
                row: max_r,
                col: max_c,
            },
        )
    });
    def.last_output_sheet = (count > 0).then(|| target.name.clone());
    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_pivot_refreshes_when_source_updates() {
        let mut sheet = Sheet::new("Data");
        sheet.set_str("A1", "Category");
        sheet.set_str("B1", "Amount");
        sheet.set_str("A2", "Rent");
        sheet.set_str("B2", "1000");
        sheet.set_str("A3", "Food");
        sheet.set_str("B3", "250");

        let mut def = PivotDefinition {
            id: "pivot-1".to_string(),
            title: "By Category".to_string(),
            source_range: CellRange::parse("A1:B3").unwrap(),
            row_field: 0,
            col_field: None,
            value_field: 1,
            aggregation: PivotAggregation::Sum,
            destination_cell: CellRef::parse("D1").unwrap(),
            auto_refresh: true,
            last_output_range: None,
            last_output_sheet: None,
        };
        let mut target = sheet.clone();
        let written = refresh_pivot_in_sheet(&sheet, &mut target, &mut def).expect("refresh pivot");
        assert!(written > 0);
        assert_eq!(target.raw(CellRef::parse("D1").unwrap()), Some("Category"));

        // Shrink source to 1 category and verify obsolete D4 row is cleared.
        sheet.set_str("A3", "Rent");
        refresh_pivot_in_sheet(&sheet, &mut target, &mut def).expect("shrink refresh");
        assert_eq!(target.raw(CellRef::parse("D4").unwrap()), None);

        // Out-of-range field column is rejected.
        let mut bad_def = def.clone();
        bad_def.source_range = CellRange::parse("C1:D3").unwrap();
        bad_def.row_field = 0;
        assert!(bad_def.try_to_field_config().is_err());

        // Cross-sheet target uses qualified formulas.
        let mut other = Sheet::new("Summary");
        refresh_pivot_in_sheet(&sheet, &mut other, &mut def).expect("cross-sheet refresh");
        let formula = other.raw(CellRef::parse("E2").unwrap()).unwrap_or("");
        assert!(
            formula.contains("Data!"),
            "expected qualified Data! ref, got {formula}"
        );
    }

    #[test]
    fn refresh_on_different_target_sheet_does_not_clear_prior_target_range() {
        let mut source = Sheet::new("Data");
        source.set_str("A1", "Category");
        source.set_str("B1", "Amount");
        source.set_str("A2", "Rent");
        source.set_str("B2", "1000");
        source.set_str("A3", "Food");
        source.set_str("B3", "250");

        let mut def = PivotDefinition {
            id: "pivot-2".to_string(),
            title: "By Category".to_string(),
            source_range: CellRange::parse("A1:B3").unwrap(),
            row_field: 0,
            col_field: None,
            value_field: 1,
            aggregation: PivotAggregation::Sum,
            destination_cell: CellRef::parse("D1").unwrap(),
            auto_refresh: true,
            last_output_range: None,
            last_output_sheet: None,
        };
        let mut target_a = Sheet::new("TargetA");
        refresh_pivot_in_sheet(&source, &mut target_a, &mut def).expect("refresh A");

        source.set_str("A3", "Rent");
        let mut target_b = Sheet::new("TargetB");
        let d4 = CellRef::parse("D4").unwrap();
        target_b.set_str("D4", "KeepMe");
        let mut bold_style = target_b.cell_style(d4);
        bold_style.bold = true;
        target_b.set_cell_style(d4, bold_style);

        refresh_pivot_in_sheet(&source, &mut target_b, &mut def).expect("refresh B");
        assert_eq!(target_b.raw(d4), Some("KeepMe"));
        assert!(target_b.cell_style(d4).bold);
    }
}
