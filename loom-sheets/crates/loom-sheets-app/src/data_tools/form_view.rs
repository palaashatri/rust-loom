//! Form view: the used range read as a table, its first row naming the fields
//! and each later row one record.

use std::rc::Rc;
use std::sync::Arc;

use loom_desktop::NativeMenuBar;
use loom_sheets_core::{CellRef, Sheet};
use slint::{ComponentHandle, Model, ModelRc, VecModel};

use super::commit_sheet_metadata_edit;
use crate::{evaluate_current, FormField, FormViewState, GuiState, SheetsApp};

/// shortcut: wider tables show their first 50 columns, raise if someone needs more.
const MAX_FIELDS: u32 = 50;

/// The header row, the columns, and how many records sit below the header.
fn table(sheet: &Sheet) -> Option<(u32, std::ops::RangeInclusive<u32>, u32)> {
    let (min_col, min_row, max_col, max_row) = sheet.used_range()?;
    let max_col = max_col.min(min_col.saturating_add(MAX_FIELDS - 1));
    Some((min_row, min_col..=max_col, max_row - min_row))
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
    form.set_message(Default::default());
    form.set_recovery_paused(false);
    form.set_fields(ModelRc::new(VecModel::from(fields)));
}

/// Writes the shown drafts as one undo step. False leaves the form where it is.
fn save(app: &SheetsApp, state: &Rc<GuiState>, menu_service: &Arc<NativeMenuBar>) -> bool {
    let form = app.global::<FormViewState>();
    if crate::close_operations::reject_admission(app, state)
        || crate::mutation_guard::refused(app, state)
    {
        form.set_recovery_paused(app.get_recovery_paused());
        return false;
    }
    // An untouched field keeps the cell as it is now: a Save made while the
    // form is open may have changed it.
    let drafts: Vec<Option<String>> = form
        .get_fields()
        .iter()
        .map(|field| (field.value != field.shown).then(|| field.value.to_string()))
        .collect();
    let changes = changed_cells(&state.current.borrow(), form.get_record() as u32, &drafts);
    let values = evaluate_current(state);
    let invalid = changes.iter().find_map(|(cell, draft)| {
        let problem = state
            .current
            .borrow()
            .validate_cell_input(*cell, draft, &values)
            .err()?;
        Some(format!("{}: {problem}", cell.to_a1()))
    });
    // A rule may read cells this same record changes, such as a list's source.
    let invalid = invalid.or_else(|| broken_after(&state.current.borrow(), &changes));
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
    true
}

/// The first rule the record would break once all of it is written.
fn broken_after(sheet: &Sheet, changes: &[(CellRef, String)]) -> Option<String> {
    let mut after = sheet.clone();
    let (mut undo, mut redo) = (Vec::new(), Vec::new());
    for (cell, draft) in changes {
        crate::commit_formula_edit(&mut after, &mut undo, &mut redo, *cell, draft);
    }
    let values = loom_sheets_core::evaluate(&after);
    changes.iter().find_map(|(cell, draft)| {
        let problem = after.validate_cell_input(*cell, draft, &values).err()?;
        Some(format!("{}: {problem}", cell.to_a1()))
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
        show_record(&app, &shared, 0);
        app.global::<FormViewState>().set_open(true);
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
