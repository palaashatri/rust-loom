//! Undo and redo for a row or column deletion that rewrote formulas on other
//! tabs.
//!
//! Each tab keeps its own history, so an undo cannot restore a whole workbook
//! without discarding edits made on other tabs. A deletion therefore moves
//! only the cells it changed elsewhere, and only while the tabs it touched
//! are still in the state the deletion left them in.

use crate::{DeletionEdit, GuiState};

/// Which way a deletion is moving.
#[derive(Clone, Copy)]
pub(crate) enum Step {
    Undo,
    Redo,
}

impl Step {
    fn verb(self) -> &'static str {
        match self {
            Step::Undo => "undo",
            Step::Redo => "redo",
        }
    }
}

/// Why `edit` cannot be undone or redone now, when it cannot.
///
/// A deletion moves only when every tab other than the active one has no
/// history of its own, and each cell the deletion rewrote still holds what the
/// step expects. Any later edit elsewhere must be undone or redone first,
/// because it may depend on the position of the deleted line.
pub(crate) fn conflict(state: &GuiState, edit: &DeletionEdit, step: Step) -> Option<String> {
    let verb = step.verb();
    let active = *state.active_sheet_index.borrow();
    let sheets = state.sheets.borrow();
    let histories = state.sheet_histories.borrow();
    for (index, (undo, redo)) in histories.iter().enumerate() {
        if index != active && (!undo.is_empty() || !redo.is_empty()) {
            let name = sheets
                .get(index)
                .map_or("another tab", |sheet| sheet.name.as_str());
            return Some(format!(
                "Cannot {verb} this deletion: \"{name}\" changed after it. Undo or redo those changes first."
            ));
        }
    }
    for other in &edit.others {
        let Some(sheet) = sheets
            .get(other.index)
            .filter(|sheet| sheet.name == other.name)
        else {
            return Some(format!(
                "Cannot {verb} this deletion: the tab \"{}\" was moved or renamed since then.",
                other.name
            ));
        };
        for (at, before, after) in &other.cells {
            let expected = match step {
                Step::Undo => after,
                Step::Redo => before,
            };
            if sheet.cells.get(at).cloned() != *expected {
                return Some(format!(
                    "Cannot {verb} this deletion: {} on \"{}\" changed after it.",
                    at.to_a1(),
                    other.name
                ));
            }
        }
    }
    None
}

/// Write the other tabs' cells to the state `step` moves to. Call only after
/// [`conflict`] has returned `None` for the same edit.
pub(crate) fn apply_others(state: &GuiState, edit: &DeletionEdit, step: Step) {
    let mut sheets = state.sheets.borrow_mut();
    for other in &edit.others {
        let Some(sheet) = sheets.get_mut(other.index) else {
            continue;
        };
        for (at, before, after) in &other.cells {
            let target = match step {
                Step::Undo => before,
                Step::Redo => after,
            };
            match target {
                Some(cell) => {
                    sheet.cells.insert(*at, cell.clone());
                }
                None => {
                    sheet.cells.remove(at);
                }
            }
        }
    }
}
