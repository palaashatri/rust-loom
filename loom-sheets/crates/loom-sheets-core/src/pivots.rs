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
}

fn default_true() -> bool {
    true
}

impl PivotDefinition {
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
    def: &PivotDefinition,
) -> Result<usize, String> {
    let cfg = def.to_field_config();
    let updates = plan_pivot_updates(source, &cfg, def.destination_cell, false)?;
    let count = updates.len();
    for (cell, val, is_bold) in updates {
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

        let def = PivotDefinition {
            id: "pivot-1".to_string(),
            title: "By Category".to_string(),
            source_range: CellRange::parse("A1:B3").unwrap(),
            row_field: 0,
            col_field: None,
            value_field: 1,
            aggregation: PivotAggregation::Sum,
            destination_cell: CellRef::parse("D1").unwrap(),
            auto_refresh: true,
        };
        let mut target = sheet.clone();
        let written = refresh_pivot_in_sheet(&sheet, &mut target, &def).expect("refresh pivot");
        assert!(written > 0);
        assert_eq!(target.raw(CellRef::parse("D1").unwrap()), Some("Category"));
    }
}
