//! Applying and reverting one undo or redo transaction on a sheet.

use loom_sheets_core::Sheet;

use crate::SheetTransaction;

impl SheetTransaction {
    pub(crate) fn apply(&self, sheet: &mut Sheet) {
        match self {
            SheetTransaction::Range(edit) => edit.apply(sheet),
            SheetTransaction::Batch(edits) => {
                for edit in edits {
                    edit.apply(sheet);
                }
            }
            SheetTransaction::Alignment { range, after, .. } => {
                sheet.set_range_alignment(range.start, range.end, *after);
            }
            SheetTransaction::Style { after, .. } => {
                for (cell, style) in after {
                    sheet.set_cell_style(*cell, style.clone());
                }
            }
            SheetTransaction::ValueAndStyle {
                edit, cell, after, ..
            } => {
                edit.apply(sheet);
                sheet.set_cell_style(*cell, after.clone());
            }
            SheetTransaction::Snapshot { after, .. } => {
                *sheet = (**after).clone();
            }
            SheetTransaction::Rows(order) => order.apply(sheet),
            SheetTransaction::Deletion(edit) => edit.apply(sheet),
            // Workbook transactions span the whole tab strip and are applied
            // only via `restore_workbook_state` at the undo/redo sites below.
            SheetTransaction::Workbook { .. } => {}
        }
    }

    pub(crate) fn revert(&self, sheet: &mut Sheet) {
        match self {
            SheetTransaction::Range(edit) => edit.revert(sheet),
            SheetTransaction::Batch(edits) => {
                for edit in edits.iter().rev() {
                    edit.revert(sheet);
                }
            }
            SheetTransaction::Alignment { before, .. } => {
                for (cell, align) in before {
                    sheet.set_cell_alignment(*cell, *align);
                }
            }
            SheetTransaction::Style { before, .. } => {
                for (cell, style) in before {
                    sheet.set_cell_style(*cell, style.clone());
                }
            }
            SheetTransaction::ValueAndStyle {
                edit, cell, before, ..
            } => {
                edit.revert(sheet);
                sheet.set_cell_style(*cell, before.clone());
            }
            SheetTransaction::Snapshot { before, .. } => {
                *sheet = (**before).clone();
            }
            SheetTransaction::Rows(order) => order.revert(sheet),
            SheetTransaction::Deletion(edit) => edit.revert(sheet),
            // See `apply`: workbook transactions restore via `restore_workbook_state`.
            SheetTransaction::Workbook { .. } => {}
        }
    }
}
