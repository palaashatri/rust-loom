//! Form view: the used range read as a table, its first row naming the fields
//! and each later row one record.

use std::rc::Rc;
use std::sync::Arc;

use loom_desktop::NativeMenuBar;
use loom_sheets_core::{workbook::evaluate_workbook, CellRef, Sheet};
use slint::{ComponentHandle, Model, ModelRc, VecModel};

use super::commit_sheet_metadata_edit;
use crate::{FormField, FormViewState, GuiState, SheetsApp};

/// shortcut: wider tables show their first 50 columns, raise if someone needs more.
const MAX_FIELDS: u32 = 50;

/// The header row, the columns, and how many records sit below the header.
fn table(sheet: &Sheet) -> Option<(u32, std::ops::RangeInclusive<u32>, u32)> {
    let (min_col, min_row, max_col, max_row) = sheet.used_range()?;
    let max_col = max_col.min(min_col.saturating_add(MAX_FIELDS - 1));
    Some((min_row, min_col..=max_col, max_row - min_row))
}

/// Table columns past the ones the form shows.
fn hidden_columns(sheet: &Sheet) -> u32 {
    sheet.used_range().map_or(0, |(min_col, _, max_col, _)| {
        (max_col - min_col + 1).saturating_sub(MAX_FIELDS)
    })
}

fn record_fields(sheet: &Sheet, record: u32) -> Vec<(String, String)> {
    let Some((header, columns, _)) = table(sheet) else {
        return Vec::new();
    };
    columns
        .map(|col| {
            let top = CellRef { row: header, col };
            let label = match sheet.raw(top) {
                Some(text) if !text.is_empty() => text.to_string(),
                _ => top.to_a1().trim_end_matches(char::is_numeric).to_string(),
            };
            let cell = CellRef {
                row: header + 1 + record,
                col,
            };
            (label, sheet.raw(cell).unwrap_or_default().to_string())
        })
        .collect()
}

/// The cells of `record` whose typed draft differs from what the sheet holds.
fn changed_cells(sheet: &Sheet, record: u32, drafts: &[Option<String>]) -> Vec<(CellRef, String)> {
    let Some((header, columns, _)) = table(sheet) else {
        return Vec::new();
    };
    columns
        .zip(drafts)
        .filter_map(|(col, draft)| {
            let draft = draft.as_ref()?;
            let cell = CellRef {
                row: header + 1 + record,
                col,
            };
            (sheet.raw(cell).unwrap_or_default() != draft).then(|| (cell, draft.clone()))
        })
        .collect()
}

fn show_record(app: &SheetsApp, state: &GuiState, record: u32) {
    let form = app.global::<FormViewState>();
    let sheet = state.current.borrow();
    let fields: Vec<FormField> = record_fields(&sheet, record)
        .into_iter()
        .map(|(label, value)| FormField {
            label: label.into(),
            shown: value.clone().into(),
            value: value.into(),
        })
        .collect();
    form.set_total(table(&sheet).map_or(0, |(_, _, total)| total as i32));
    form.set_record(record as i32);
    form.set_hidden_columns(hidden_columns(&sheet) as i32);
    form.set_message(Default::default());
    // Recovery may already be paused when the form opens; Retry must show then.
    form.set_recovery_paused(app.get_recovery_paused());
    form.set_fields(ModelRc::new(VecModel::from(fields)));
}

/// Writes the shown drafts as one undo step. False leaves the form where it is.
fn save(app: &SheetsApp, state: &Rc<GuiState>, menu_service: &Arc<NativeMenuBar>) -> bool {
    let form = app.global::<FormViewState>();
    // An untouched field keeps the cell as it is now: a Save made while the
    // form is open may have changed it.
    let drafts: Vec<Option<String>> = form
        .get_fields()
        .iter()
        .map(|field| (field.value != field.shown).then(|| field.value.to_string()))
        .collect();
    // With nothing typed there is nothing to refuse, so the form can be left.
    // A refusal from an earlier Save no longer applies once the record passes.
    if drafts.iter().all(Option::is_none) {
        form.set_message(Default::default());
        return true;
    }
    if crate::close_operations::reject_admission(app, state)
        || crate::mutation_guard::refused(app, state)
    {
        form.set_recovery_paused(app.get_recovery_paused());
        return false;
    }
    let changes = changed_cells(&state.current.borrow(), form.get_record() as u32, &drafts);
    // Rules are judged on the record as it would be written, as a whole.
    let invalid = broken_after(state, form.get_record() as u32, &changes);
    if let Some(message) = invalid {
        form.set_message(message.into());
        return false;
    }
    commit_sheet_metadata_edit(app, state, menu_service, |sheet| {
        // Per cell through the formula bar's parser; the outer snapshot makes
        // the record one undo step, so the inner history is dropped.
        let (mut undo, mut redo) = (Vec::new(), Vec::new());
        changes.iter().fold(false, |changed, (cell, draft)| {
            crate::commit_formula_edit(sheet, &mut undo, &mut redo, *cell, draft) || changed
        })
    });
    // The sheet now holds what the fields show. Each baseline follows it, so an
    // edit back to an earlier value is a change again, and the record stays open.
    let fields = form.get_fields();
    for index in 0..fields.row_count() {
        if let Some(mut field) = fields.row_data(index) {
            field.shown = field.value.clone();
            fields.set_row_data(index, field);
        }
    }
    form.set_message(Default::default());
    true
}

/// The first rule writing the whole record would break: on a typed field, or on
/// an untouched one that was valid until now.
fn broken_after(state: &GuiState, record: u32, changes: &[(CellRef, String)]) -> Option<String> {
    let (mut sheets, active) = crate::workbook_sheets(state);
    // Across the workbook, as a list may read another sheet.
    let before = evaluate_workbook(&sheets).swap_remove(active);
    let current = state.current.borrow();
    let (header, columns, _) = table(&current)?;
    let (mut undo, mut redo) = (Vec::new(), Vec::new());
    for (cell, draft) in changes {
        crate::commit_formula_edit(&mut sheets[active], &mut undo, &mut redo, *cell, draft);
    }
    let values = evaluate_workbook(&sheets).swap_remove(active);
    let after = &sheets[active];
    columns.into_iter().find_map(|col| {
        let cell = CellRef {
            row: header + 1 + record,
            col,
        };
        let problem = match changes.iter().find(|(changed, _)| *changed == cell) {
            Some((_, draft)) => after.validate_cell_input(cell, draft, &values).err()?,
            None => {
                let raw = current.raw(cell).unwrap_or_default();
                current.validate_cell_input(cell, raw, &before).ok()?;
                after.validate_cell_input(cell, raw, &values).err()?
            }
        };
        Some(format!("{}: {problem}", cell.to_a1()))
    })
}

/// Commits the shown drafts ahead of a workbook Save. A draft that cannot be
/// committed stays in the form and is reported as unsaved, so the caller can
/// refuse the Save rather than write a file that silently lacks the record.
pub(crate) fn commit_before_save(
    app: &SheetsApp,
    state: &Rc<GuiState>,
    menu_service: &Arc<NativeMenuBar>,
) -> Result<(), String> {
    if !app.global::<FormViewState>().get_open() || save(app, state, menu_service) {
        return Ok(());
    }
    let reason = app.global::<FormViewState>().get_message();
    Err(if reason.is_empty() {
        "Form View record has changes that could not be committed and remain unsaved".into()
    } else {
        format!("Form View record remains unsaved: {reason}")
    })
}

pub(super) fn wire(app: &SheetsApp, state: &Rc<GuiState>, menu_service: &Arc<NativeMenuBar>) {
    let form = app.global::<FormViewState>();
    let (weak, shared) = (app.as_weak(), Rc::clone(state));
    form.on_show(move || {
        let Some(app) = weak.upgrade() else { return };
        if table(&shared.current.borrow()).is_none() {
            app.set_status_left("Form view needs a table: type column names first".into());
            return;
        }
        // Saving a record redraws the formula bar, and a formula draft could
        // move the table under the form.
        if crate::open_operations::has_formula_draft(&app) {
            app.set_status_left(
                "Finish the cell edit (Enter or Escape) before opening Form view".into(),
            );
            return;
        }
        show_record(&app, &shared, 0);
        app.global::<FormViewState>().set_open(true);
    });
    let (weak, shared, menu) = (app.as_weak(), Rc::clone(state), Arc::clone(menu_service));
    form.on_save(move |save_as| {
        let Some(app) = weak.upgrade() else { return };
        // The drafts are committed here as well, so a refused record is reported
        // in place and the workbook Save is not queued without it.
        if let Err(error) = commit_before_save(&app, &shared, &menu) {
            app.set_status_left(error.into());
        } else if save_as {
            app.invoke_save_as_sheet();
        } else {
            app.invoke_save_sheet();
        }
    });
    let weak = app.as_weak();
    form.on_retry_recovery(move || {
        let Some(app) = weak.upgrade() else { return };
        app.invoke_retry_recovery();
        app.global::<FormViewState>()
            .set_recovery_paused(app.get_recovery_paused());
    });
    let weak = app.as_weak();
    form.on_edit(move |index, value| {
        let Some(app) = weak.upgrade() else { return };
        let fields = app.global::<FormViewState>().get_fields();
        if let Some(mut field) = fields.row_data(index as usize) {
            field.value = value;
            fields.set_row_data(index as usize, field);
        }
    });
    // Every way off a record saves it first; `None` closes the form.
    let go = {
        let (weak, state, menu) = (app.as_weak(), Rc::clone(state), Arc::clone(menu_service));
        Rc::new(move |target: fn(i32, i32) -> Option<i32>| {
            let Some(app) = weak.upgrade() else { return };
            if !save(&app, &state, &menu) {
                return;
            }
            let form = app.global::<FormViewState>();
            let total = table(&state.current.borrow()).map_or(0, |(_, _, total)| total as i32);
            match target(form.get_record(), total) {
                Some(record) => show_record(&app, &state, record.clamp(0, total) as u32),
                None => form.set_open(false),
            }
        })
    };
    let step = Rc::clone(&go);
    form.on_previous(move || step(|record, _| Some(record - 1)));
    let step = Rc::clone(&go);
    form.on_next(move || step(|record, _| Some(record + 1)));
    let step = Rc::clone(&go);
    form.on_add(move || step(|_, total| Some(total)));
    form.on_done(move || go(|_, _| None));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn columns_past_the_field_limit_are_counted() {
        let mut sheet = Sheet::new("Wide");
        assert_eq!(hidden_columns(&sheet), 0);
        for col in [1, MAX_FIELDS + 3] {
            sheet.set_raw(CellRef { row: 0, col }, "h");
        }
        assert_eq!(hidden_columns(&sheet), 3);
        assert_eq!(record_fields(&sheet, 0).len(), MAX_FIELDS as usize);
    }

    #[test]
    fn records_read_below_the_header_and_only_edits_are_written() {
        let mut sheet = Sheet::new("People");
        for (row, col, raw) in [(1, 1, "Name"), (2, 1, "Ann"), (2, 2, "41")] {
            sheet.set_raw(CellRef { row, col }, raw);
        }
        assert_eq!(table(&sheet), Some((1, 1..=2, 1)));
        assert_eq!(
            record_fields(&sheet, 0),
            [("Name".into(), "Ann".into()), ("C".into(), "41".into())]
        );
        let drafts = [Some("Ann".to_string()), Some("42".to_string())];
        assert_eq!(
            changed_cells(&sheet, 0, &drafts),
            [(CellRef { row: 2, col: 2 }, "42".to_string())]
        );
        // A blank new record writes nothing.
        assert!(changed_cells(&sheet, 1, &[Some(String::new()), None]).is_empty());
        // An untouched field never overwrites the cell.
        assert!(changed_cells(&sheet, 0, &[None, None]).is_empty());
    }
}
