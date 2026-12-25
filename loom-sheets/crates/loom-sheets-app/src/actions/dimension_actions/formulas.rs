//! Keeps formulas pointing at their data when a row or column is deleted.
use loom_sheets_core::ref_delete::{delete_in_formula, DeletedLine};
use loom_sheets_core::Sheet;

use crate::{commit_transaction, commit_workbook_transaction, GuiState, SheetTransaction};

/// Rewrite every formula on `sheet` for a line deleted from sheet `edited`.
/// Returns whether any changed.
pub(super) fn rewrite(sheet: &mut Sheet, line: DeletedLine, edited: &str) -> bool {
    let host = sheet.name.clone();
    let changes: Vec<_> = sheet
        .cells
        .iter()
        .filter(|(_, cell)| !cell.text)
        .filter_map(|(&at, cell)| {
            let raw = delete_in_formula(&cell.raw, line, &host, edited);
            (raw != cell.raw).then(|| {
                let mut next = cell.clone();
                next.raw = raw;
                next.cached_value = None;
                (at, next)
            })
        })
        .collect();
    let changed = !changes.is_empty();
    for (at, cell) in changes {
        sheet.cells.insert(at, cell);
    }
    changed
}

/// Record a deletion as one undo step, together with the formulas on other
/// sheets that referred to the sheet it happened on.
pub(super) fn commit(gui: &GuiState, before: Sheet, after: Sheet, line: DeletedLine) {
    crate::sync_current_to_tabs(gui);
    let mut sheets = gui.sheets.borrow().clone();
    let active = *gui.active_sheet_index.borrow();
    let mut others_changed = false;
    for (index, sheet) in sheets.iter_mut().enumerate() {
        if index != active {
            others_changed |= rewrite(sheet, line, &before.name);
        }
    }
    if others_changed {
        sheets[active] = after;
        commit_workbook_transaction(gui, sheets, active, None);
        gui.mark_content_dirty();
    } else {
        commit_transaction(
            &mut gui.current.borrow_mut(),
            &mut gui.undo_stack.borrow_mut(),
            &mut gui.redo_stack.borrow_mut(),
            SheetTransaction::Snapshot {
                before: Box::new(before),
                after: Box::new(after),
            },
        );
    }
}
