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
    // Typed percentages, currency, dates and times set the cell's format.
    // See `style_for_typed_format` for when a typed format replaces one the
    // cell already has. The value and the format are one undo step.
    let parsed = loom_sheets_core::input_parse::parse_user_input(draft);
    let current_style = sheet.cell_style(selected);
    let desired_style = parsed.number_format.and_then(|format| {
        loom_sheets_core::input_parse::style_for_typed_format(
            &current_style,
            format,
            parsed.decimal_places,
        )
    });

    let edit = RangeEdit::replace_user_input(sheet, selected, draft);
    if edit.is_noop() {
        // Format-only edit (e.g. typing $1200.00 over an existing 1200): the
        // value is unchanged but the typed format is the change, so commit
        // it as an undoable Style transaction instead of dropping it.
        return match desired_style {
            Some(new_style) => commit_transaction(
                sheet,
                undo_stack,
                redo_stack,
                SheetTransaction::Style {
                    before: vec![(selected, current_style)],
                    after: vec![(selected, new_style)],
                },
            ),
            None => false,
        };
    }
    let tx = match desired_style {
        Some(after) => SheetTransaction::ValueAndStyle {
            edit,
            cell: selected,
            before: current_style,
            after,
        },
        None => SheetTransaction::Range(edit),
    };
    commit_transaction(sheet, undo_stack, redo_stack, tx)
}
