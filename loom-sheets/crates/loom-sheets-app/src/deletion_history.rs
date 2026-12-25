//! Undo and redo for a row or column deletion that rewrote formulas on other
//! tabs.
//!
//! Each tab keeps its own history, so an undo cannot restore a whole workbook
//! without discarding edits made on other tabs. A deletion therefore moves
//! only the cells it changed elsewhere, and only while the other tabs hold no
//! applied edit made since it. Moving a deletion also drops the other tabs'
//! redo entries, which were recorded against the coordinates it just changed.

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
/// A deletion moves only when no other tab has an applied edit made since it,
/// and each cell the deletion rewrote still holds what the step expects. An
/// edit that was undone on another tab does not count: it no longer applies.
pub(crate) fn conflict(state: &GuiState, edit: &DeletionEdit, step: Step) -> Option<String> {
    let verb = step.verb();
    let active = *state.active_sheet_index.borrow();
    let sheets = state.sheets.borrow();
    let histories = state.sheet_histories.borrow();
    for (index, (undo, _)) in histories.iter().enumerate() {
        if index != active && !undo.is_empty() {
            let name = sheets
                .get(index)
                .map_or("another tab", |sheet| sheet.name.as_str());
            return Some(format!(
                "Cannot {verb} this deletion: \"{name}\" changed after it. Undo those changes first."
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

/// Write the other tabs' cells to the state `step` moves to, then drop those
/// tabs' redo entries, which were recorded against the other coordinates. Call
/// only after [`conflict`] has returned `None` for the same edit.
pub(crate) fn apply_others(state: &GuiState, edit: &DeletionEdit, step: Step) {
    let active = *state.active_sheet_index.borrow();
    {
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
    let mut histories = state.sheet_histories.borrow_mut();
    for (index, slot) in histories.iter_mut().enumerate() {
        if index != active {
            *slot = (Vec::new(), Vec::new());
        }
    }
}
