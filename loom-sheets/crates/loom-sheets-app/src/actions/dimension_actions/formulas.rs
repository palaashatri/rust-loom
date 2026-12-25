//! Keeps formulas pointing at their data when a row or column is deleted.
use loom_sheets_core::ref_delete::{delete_in_formula, DeletedLine};
use loom_sheets_core::Sheet;

use crate::deletion_history::{fits_history_budget, CellChange, DeletionEdit, OtherTabEdit};
use crate::{push_history, sync_current_to_tabs, GuiState, SheetTransaction, MAX_HISTORY_BYTES};

/// Rewrite every formula on `sheet` for a line deleted from sheet `edited`.
/// Returns the cells that changed, with their content before and after.
pub(super) fn rewrite(sheet: &mut Sheet, line: DeletedLine, edited: &str) -> Vec<CellChange> {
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
    changes
        .into_iter()
        .map(|(at, next)| {
            let before = sheet.cells.get(&at).cloned();
            sheet.cells.insert(at, next.clone());
            (at, before, Some(next))
        })
        .collect()
}

/// Record a deletion as one undo step.
///
/// Formulas on the other tabs that named the edited tab are rewritten too,
/// and their changed cells travel with the step. Every other tab's history is
/// dropped, because its entries may hold formulas in the old coordinates. The
/// deletion is refused, changing nothing, when the step would not fit the
/// history budget: it could not be undone once committed. Returns whether
/// another tab had history to drop, so the caller can say so.
pub(super) fn commit(
    gui: &GuiState,
    before: Sheet,
    after: Sheet,
    line: DeletedLine,
) -> Result<bool, String> {
    sync_current_to_tabs(gui);
    let active = *gui.active_sheet_index.borrow();
    let mut sheets = gui.sheets.borrow().clone();
    let mut others = Vec::new();
    for (index, sheet) in sheets.iter_mut().enumerate() {
        if index == active {
            continue;
        }
        let cells = rewrite(sheet, line, &before.name);
        if !cells.is_empty() {
            others.push(OtherTabEdit {
                index,
                name: sheet.name.clone(),
                cells,
            });
        }
    }
    let tx = SheetTransaction::Deletion(Box::new(DeletionEdit {
        before: Box::new(before),
        after: Box::new(after.clone()),
        others,
    }));
    if !fits_history_budget(&tx, MAX_HISTORY_BYTES) {
        return Err(
            "This deletion is too large to keep an undo entry, so nothing was deleted.".into(),
        );
    }
    sheets[active] = after.clone();
    *gui.sheets.borrow_mut() = sheets;
    *gui.current.borrow_mut() = after;
    let mut cleared = false;
    {
        let mut histories = gui.sheet_histories.borrow_mut();
        for (index, slot) in histories.iter_mut().enumerate() {
            if index != active {
                cleared |= !slot.0.is_empty() || !slot.1.is_empty();
                *slot = (Vec::new(), Vec::new());
            }
        }
    }
    push_history(&mut gui.undo_stack.borrow_mut(), tx);
    gui.redo_stack.borrow_mut().clear();
    gui.mark_content_dirty();
    Ok(cleared)
}
