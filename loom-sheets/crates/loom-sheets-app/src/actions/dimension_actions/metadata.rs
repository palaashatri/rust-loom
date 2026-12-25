//! Moves a sheet's range-anchored metadata when a row or column is deleted.

use loom_sheets_core::annotations::SheetAnnotations;
use loom_sheets_core::{CellRange, CellRef, Sheet, SheetChart, SheetTable, ValidationCriteria};

use super::{shift_index_on_delete, shift_range_on_col_delete, shift_range_on_row_delete};

#[derive(Clone, Copy)]
pub(super) enum Deleted {
    Row(u32),
    Col(u32),
}

impl Deleted {
    fn range(self, range: CellRange) -> Option<CellRange> {
        match self {
            Self::Row(row) => shift_range_on_row_delete(range, row),
            Self::Col(col) => shift_range_on_col_delete(range, col),
        }
    }

    fn cell(self, cell: CellRef) -> Option<CellRef> {
        Some(match self {
            Self::Row(row) => CellRef {
                row: shift_index_on_delete(cell.row, row)?,
                col: cell.col,
            },
            Self::Col(col) => CellRef {
                row: cell.row,
                col: shift_index_on_delete(cell.col, col)?,
            },
        })
    }
}

/// Carry the metadata the cell-by-cell rebuild does not handle.
pub(super) fn carry(old: &Sheet, new: &mut Sheet, deleted: Deleted) {
    // Every field is named so that a new one cannot be dropped silently: it
    // fails to compile here until someone decides how deletion moves it.
    let Sheet {
        chart,
        annotations,
        named_ranges,
        validations,
        merged_ranges,
        conditional_rules,
        tables,
        // Rebuilt by `delete_row` / `delete_col`.
        cells: _,
        alignments: _,
        styles: _,
        name: _,
        freeze_rows: _,
        freeze_cols: _,
        col_widths: _,
        row_heights: _,
        objects: _,
        auto_filter: _,
        hidden_rows: _,
        category_hidden_rows: _,
        hidden_cols: _,
        tab_color: _,
        cell_controls: _,
        categories: _,
        sort_rules: _,
        filter_conditions: _,
        pivots: _,
        slicers: _,
    } = old;

    new.chart = chart.as_ref().and_then(|chart| shift_chart(chart, deleted));
    new.annotations = shift_annotations(annotations, deleted);
    new.named_ranges = named_ranges
        .iter()
        .filter_map(|(name, &range)| Some((name.clone(), deleted.range(range)?)))
        .collect();
    new.validations = validations
        .iter()
        .filter_map(|item| {
            let mut next = item.clone();
            next.range = deleted.range(item.range)?;
            // A list read from cells moves with them; with no cells left
            // there is no list to check against.
            if let ValidationCriteria::RangeList(source) = &mut next.rule.criteria {
                *source = deleted.range(*source)?;
            }
            Some(next)
        })
        .collect();
    new.merged_ranges = merged_ranges
        .iter()
        .filter_map(|&range| deleted.range(range))
        .filter(|range| range.start != range.end)
        .collect();
    new.conditional_rules = conditional_rules
        .iter()
        .filter_map(|rule| {
            let mut next = rule.clone();
            next.range = deleted.range(rule.range)?;
            Some(next)
        })
        .collect();
    new.tables = tables
        .iter()
        .filter_map(|table| shift_table(table, deleted))
        .collect();
}

/// `None` when a plotted column, or every plotted row, was deleted.
fn shift_chart(chart: &SheetChart, deleted: Deleted) -> Option<SheetChart> {
    let mut next = chart.clone();
    match deleted {
        Deleted::Col(col) => {
            next.cat_col = shift_index_on_delete(chart.cat_col, col)?;
            next.val_col = shift_index_on_delete(chart.val_col, col)?;
            next.extra_val_cols = chart
                .extra_val_cols
                .iter()
                .filter_map(|&extra| shift_index_on_delete(extra, col))
                .collect();
        }
        Deleted::Row(row) => {
            if row < chart.start_row {
                next.start_row -= 1;
            }
            if let Some(end) = chart.end_row {
                if row == end && row == chart.start_row {
                    return None;
                }
                if row <= end {
                    next.end_row = Some(end.saturating_sub(1));
                }
            }
        }
    }
    Some(next)
}

fn shift_annotations(old: &SheetAnnotations, deleted: Deleted) -> SheetAnnotations {
    let SheetAnnotations {
        hyperlinks,
        notes,
        data_bars,
        color_scales,
        print_area,
        print_header,
        print_footer,
    } = old;
    let cells = |map: &std::collections::BTreeMap<CellRef, String>| {
        map.iter()
            .filter_map(|(&cell, text)| Some((deleted.cell(cell)?, text.clone())))
            .collect()
    };
    SheetAnnotations {
        hyperlinks: cells(hyperlinks),
        notes: cells(notes),
        data_bars: data_bars
            .iter()
            .filter_map(|rule| {
                let mut next = rule.clone();
                next.range = deleted.range(rule.range)?;
                Some(next)
            })
            .collect(),
        color_scales: color_scales
            .iter()
            .filter_map(|rule| {
                let mut next = rule.clone();
                next.range = deleted.range(rule.range)?;
                Some(next)
            })
            .collect(),
        print_area: print_area.and_then(|range| deleted.range(range)),
        print_header: print_header.clone(),
        print_footer: print_footer.clone(),
    }
}

/// `None` when the table has no rows or columns left.
fn shift_table(table: &SheetTable, deleted: Deleted) -> Option<SheetTable> {
    let mut next = table.clone();
    match deleted {
        Deleted::Row(row) => {
            if row < table.start_row {
                next.start_row -= 1;
            } else if row - table.start_row < table.rows {
                let offset = row - table.start_row;
                next.rows -= 1;
                if offset < table.header_rows {
                    next.header_rows -= 1;
                } else if offset >= table.rows.saturating_sub(table.footer_rows) {
                    next.footer_rows -= 1;
                }
            }
        }
        Deleted::Col(col) => {
            if col < table.start_col {
                next.start_col -= 1;
            } else if col - table.start_col < table.cols {
                next.cols -= 1;
                if col - table.start_col < table.header_cols {
                    next.header_cols -= 1;
                }
            }
        }
    }
    (next.rows > 0 && next.cols > 0).then_some(next)
}
