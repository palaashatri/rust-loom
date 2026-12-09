//! Committing one formula-bar edit as a single undoable transaction.

use loom_sheets_core::{CellRef, RangeEdit, Sheet};

use crate::{commit_transaction, SheetTransaction};

/// Apply one committed formula-bar edit and record one undo transaction.
pub(crate) fn commit_formula_edit(
    sheet: &mut Sheet,
    undo_stack: &mut Vec<SheetTransaction>,
    redo_stack: &mut Vec<SheetTransaction>,
    selected: CellRef,
    draft: &str,
) -> bool {
    let edit = RangeEdit::replace_user_input(sheet, selected, draft);
    if edit.is_noop() {
        return false;
    }
    let committed =
        commit_transaction(sheet, undo_stack, redo_stack, SheetTransaction::Range(edit));
    if committed {
        // Typed percentages/currency/dates/times keep the format the user
        // typed (only onto a General cell, never overwriting an explicit
        // format). Styles are not part of the undo delta — see core docs.
        let parsed = loom_sheets_core::input_parse::parse_user_input(draft);
        if let Some(format) = parsed.number_format {
            let mut style = sheet.cell_style(selected);
            if style.number_format == loom_sheets_core::NumberFormat::General {
                style.number_format = format;
                if let Some(decimals) = parsed.decimal_places {
                    style.decimal_places = Some(decimals);
                }
                sheet.set_cell_style(selected, style);
            }
        }
    }
    committed
}
