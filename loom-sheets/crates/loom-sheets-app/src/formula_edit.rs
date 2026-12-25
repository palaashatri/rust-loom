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
    // Typed percentages/currency/dates/times keep the format the user typed,
    // but only onto a General cell. Currency symbols follow one rule: the
    // first typed format sticks. A later symbol on a cell that already has
    // a format (typed earlier or set in the menu) does not change it.
    let parsed = loom_sheets_core::input_parse::parse_user_input(draft);
    let desired_style = parsed.number_format.and_then(|format| {
        let current = sheet.cell_style(selected);
        if current.number_format != loom_sheets_core::NumberFormat::General {
            return None;
        }
        let mut style = current.clone();
        style.number_format = format;
        if let Some(decimals) = parsed.decimal_places {
            style.decimal_places = Some(decimals);
        }
        (style != current).then_some(style)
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
                    before: vec![(selected, sheet.cell_style(selected))],
                    after: vec![(selected, new_style)],
                },
            ),
            None => false,
        };
    }
    let committed =
        commit_transaction(sheet, undo_stack, redo_stack, SheetTransaction::Range(edit));
    if committed {
        // Styles are not part of the Range undo delta — see core docs.
        if let Some(style) = desired_style {
            sheet.set_cell_style(selected, style);
        }
    }
    committed
}
