//! Memory accounting for undo and redo entries.
//!
//! An entry is charged for the bytes it keeps alive. Cell bands that several
//! entries share are charged once, so a whole-sheet snapshot that changed only
//! its column widths costs almost nothing.

use std::collections::HashSet;

use loom_sheets_core::{CellAlignment, CellRef, CellStyle, RangeEdit, Sheet};

use crate::{SheetTransaction, WorkbookUndoState};

/// Bytes a stack keeps alive, counting each cell band once across all entries.
pub(crate) fn history_bytes(stack: &[SheetTransaction]) -> usize {
    let mut counted = HashSet::new();
    stack
        .iter()
        .map(|tx| transaction_bytes(tx, &mut counted))
        .sum()
}

fn transaction_bytes(tx: &SheetTransaction, counted: &mut HashSet<usize>) -> usize {
    match tx {
        SheetTransaction::Range(edit) => edit.memory_bytes(),
        SheetTransaction::Batch(edits) => edits.iter().map(RangeEdit::memory_bytes).sum(),
        SheetTransaction::Alignment { before, .. } => {
            std::mem::size_of_val(tx)
                + before.capacity() * std::mem::size_of::<(CellRef, CellAlignment)>()
        }
        SheetTransaction::Style { before, after } => {
            let family_bytes: usize = before
                .iter()
                .chain(after.iter())
                .filter_map(|(_, s)| s.font_family.as_ref().map(String::capacity))
                .sum();
            std::mem::size_of_val(tx)
                + (before.capacity() + after.capacity())
                    * std::mem::size_of::<(CellRef, CellStyle)>()
                + family_bytes
        }
        SheetTransaction::ValueAndStyle {
            edit,
            before,
            after,
            ..
        } => {
            let family_bytes: usize = [before, after]
                .into_iter()
                .filter_map(|s| s.font_family.as_ref().map(String::capacity))
                .sum();
            edit.memory_bytes() + std::mem::size_of_val(tx) + family_bytes
        }
        SheetTransaction::Snapshot { before, after } => {
            std::mem::size_of_val(tx)
                + sheet_history_bytes(before, counted)
                + sheet_history_bytes(after, counted)
        }
        SheetTransaction::Rows(order) => order.memory_bytes(),
        SheetTransaction::Deletion(edit) => {
            std::mem::size_of_val(tx)
                + sheet_history_bytes(&edit.before, counted)
                + sheet_history_bytes(&edit.after, counted)
                + edit
                    .others
                    .iter()
                    .flat_map(|other| other.cells.iter())
                    .map(|(_, before, after)| {
                        std::mem::size_of::<CellRef>() + cell_bytes(before) + cell_bytes(after)
                    })
                    .sum::<usize>()
        }
        SheetTransaction::Workbook { before, after } => {
            std::mem::size_of_val(tx)
                + workbook_state_bytes(before, counted)
                + workbook_state_bytes(after, counted)
        }
    }
}

/// Heap and inline bytes one optional cell keeps alive.
fn cell_bytes(cell: &Option<loom_sheets_core::Cell>) -> usize {
    cell.as_ref()
        .map_or(0, |cell| std::mem::size_of_val(cell) + cell.raw.capacity())
}

fn workbook_state_bytes(state: &WorkbookUndoState, counted: &mut HashSet<usize>) -> usize {
    std::mem::size_of_val(state)
        + state
            .sheets
            .iter()
            .map(|sheet| sheet_history_bytes(sheet, counted))
            .sum::<usize>()
}

/// Bytes one sheet keeps alive. Its cell bands are counted through `counted`,
/// so a band that another entry in the same history already holds is not
/// counted again.
fn sheet_history_bytes(sheet: &Sheet, counted: &mut HashSet<usize>) -> usize {
    let maps = unique_band_bytes(sheet.cells.band_costs(), counted)
        + unique_band_bytes(sheet.styles.band_costs(), counted)
        + unique_band_bytes(sheet.alignments.band_costs(), counted);
    let objects = sheet
        .objects
        .iter()
        .map(|object| {
            object.label.capacity()
                + object.path.capacity()
                + object.asset.as_ref().map_or(0, String::capacity)
        })
        .sum::<usize>();
    // Embedded payloads are shared immutable buffers: clones of a sheet keep
    // the same buffer, so charge each live buffer once rather than copying its
    // cost into every undo entry.
    let embedded = sheet
        .objects
        .iter()
        .filter_map(|object| object.embedded.as_deref())
        .filter(|bytes| counted.insert(bytes.as_ptr() as usize))
        .map(<[u8]>::len)
        .sum::<usize>();
    std::mem::size_of_val(sheet)
        + sheet.name.capacity()
        + maps
        + objects
        + embedded
        + sheet.col_widths.len() * std::mem::size_of::<(u32, f32)>()
        + sheet.row_heights.len() * std::mem::size_of::<(u32, f32)>()
}

/// The bytes of the bands not yet counted, recording each band as counted.
fn unique_band_bytes(
    bands: impl Iterator<Item = (usize, usize)>,
    counted: &mut HashSet<usize>,
) -> usize {
    bands
        .filter(|(identity, _)| counted.insert(*identity))
        .map(|(_, bytes)| bytes)
        .sum()
}
