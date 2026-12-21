//! Cell editing callbacks shared by the GUI bootstrap and callback tests.

use std::rc::Rc;
use std::sync::Arc;

use loom_desktop::NativeMenuBar;
use loom_sheets_core::{CalcError, CellRange, CellRef, Value};
use slint::{ComponentHandle, SharedString};

use crate::workbook_worker::CellUpdate;
use crate::{
    apply_sheet, commit_formula_edit, evaluate, evaluate_current, fill_selection_down,
    fill_target_range, project_current, selection_from_app, sync_menu_state,
    update_selection_range, GridSelection, GuiState, SheetsApp,
};

pub(crate) struct CellFeedback {
    pub(crate) message: String,
    pub(crate) circular: bool,
}

fn displayed_top_left(value: &Value) -> Option<&Value> {
    match value {
        Value::Array(values, _, _) => values.first().and_then(displayed_top_left),
        value => Some(value),
    }
}

pub(crate) fn cell_feedback(cell: CellRef, value: Option<&Value>) -> CellFeedback {
    match value.and_then(displayed_top_left) {
        Some(Value::Error(CalcError::Circular)) => CellFeedback {
            message: format!("Circular reference in {}: #REF!", cell.to_a1()),
            circular: true,
        },
        Some(Value::Error(error)) => CellFeedback {
            message: format!("Formula error in {}: #{}", cell.to_a1(), error.code()),
            circular: false,
        },
        _ => CellFeedback {
            message: format!("Cell {} updated", cell.to_a1()),
            circular: false,
        },
    }
}

pub(crate) fn register_cell_edit_action(
    app: &SheetsApp,
    state: &Rc<GuiState>,
    menu_service: &Arc<NativeMenuBar>,
) {
    register_cell_control_actions(app, state, menu_service);
    let state = state.clone();
    let app_ref = app.as_weak();
    let menu_service = menu_service.clone();
    app.on_commit_selected_cell(move |draft| {
        if let Some(app) = app_ref.upgrade() {
            if crate::close_operations::reject_admission(&app, &state) {
                return;
            }
            if crate::mutation_guard::refused(&app, &state) {
                return;
            }
            crate::object_actions::cancel_active_gesture(&app, &state);
            if let Some(cell) = CellRef::parse(app.get_selected_cell().as_str()) {
                let validation_err = {
                    let current = state.current.borrow();
                    let vals = evaluate_current(&state);
                    current
                        .validate_cell_input(cell, draft.as_str(), &vals)
                        .err()
                };
                let dt = app.global::<crate::DataToolsState>();
                if let Some(msg) = validation_err {
                    let feedback = format!("Validation failed for {}: {msg}", cell.to_a1());
                    dt.set_val_feedback(SharedString::from(feedback.clone()));
                    dt.set_val_feedback_error(true);
                    app.set_formula_feedback(SharedString::from(feedback.clone()));
                    app.set_status_left(SharedString::from(feedback));
                    return;
                }
                dt.set_val_feedback_error(false);
                dt.set_val_feedback(SharedString::default());
                state.tab_run.note_commit(cell);
                let committed = {
                    let mut current = state.current.borrow_mut();
                    let mut undo = state.undo_stack.borrow_mut();
                    let mut redo = state.redo_stack.borrow_mut();
                    commit_formula_edit(&mut current, &mut undo, &mut redo, cell, draft.as_str())
                };
                if committed {
                    let worker_update = {
                        let worker = state.workbook_worker.borrow();
                        worker.as_ref().map(|worker| {
                            let active_sheet = *state.active_sheet_index.borrow();
                            let raw = state.current.borrow().raw(cell).map(str::to_owned);
                            let revision = state.next_worker_revision();
                            let submitted = worker.submit_cell(CellUpdate {
                                revision,
                                active_sheet,
                                sheet: active_sheet,
                                cell,
                                raw,
                            });
                            (revision, submitted)
                        })
                    };
                    if let Some((revision, submitted)) = worker_update {
                        state.mark_content_dirty();
                        project_current(&app, &state);
                        sync_menu_state(&menu_service, &app, &state);
                        match submitted {
                            Ok(_durability) => {
                                state.last_queued_worker_revision.set(revision);
                                state.pending_cell_commit.set(Some((revision, cell)));
                                app.set_formula_feedback("Calculating…".into());
                                app.set_status_left("Calculating…".into());
                            }
                            Err(error) => {
                                state.mark_worker_submission_failure(revision, error.clone());
                                state.pending_cell_commit.set(None);
                                let feedback = format!("Calculation unavailable: {error}");
                                app.set_formula_feedback(SharedString::from(feedback.clone()));
                                app.set_status_left(SharedString::from(feedback));
                            }
                        }
                    } else {
                        apply_sheet(&app, &state);
                        sync_menu_state(&menu_service, &app, &state);
                        let values = evaluate_current(&state);
                        let feedback = cell_feedback(cell, values.get(&cell));
                        app.set_formula_feedback(SharedString::from(feedback.message.clone()));
                        app.set_status_left(SharedString::from(feedback.message));
                    }
                }
            }
        }
    });
}

fn commit_cell_control_value(
    app: &SheetsApp,
    state: &Rc<GuiState>,
    menu_service: &Arc<NativeMenuBar>,
    cell: CellRef,
    next_value: &str,
) {
    if crate::close_operations::reject_admission(app, state)
        || crate::mutation_guard::refused(app, state)
    {
        return;
    }
    let validation_err = {
        let current = state.current.borrow();
        let vals = evaluate_current(state);
        current.validate_cell_input(cell, next_value, &vals).err()
    };
    let dt = app.global::<crate::DataToolsState>();
    if let Some(msg) = validation_err {
        let feedback = format!("Validation failed for {}: {msg}", cell.to_a1());
        dt.set_val_feedback(SharedString::from(feedback.clone()));
        dt.set_val_feedback_error(true);
        app.set_formula_feedback(SharedString::from(feedback.clone()));
        app.set_status_left(SharedString::from(feedback));
        return;
    }
    dt.set_val_feedback_error(false);
    dt.set_val_feedback(SharedString::default());
    crate::object_actions::cancel_active_gesture(app, state);
    let committed = {
        let mut current = state.current.borrow_mut();
        let mut undo = state.undo_stack.borrow_mut();
        let mut redo = state.redo_stack.borrow_mut();
        commit_formula_edit(&mut current, &mut undo, &mut redo, cell, next_value)
    };
    if committed {
        state.mark_content_dirty();
        apply_sheet(app, state);
        sync_menu_state(menu_service, app, state);
        let values = evaluate_current(state);
        let feedback = cell_feedback(cell, values.get(&cell));
        app.set_formula_feedback(SharedString::from(feedback.message.clone()));
        app.set_status_left(SharedString::from(feedback.message));
    }
}

fn register_cell_control_actions(
    app: &SheetsApp,
    state: &Rc<GuiState>,
    menu_service: &Arc<NativeMenuBar>,
) {
    let controls = app.global::<crate::CellControls>();
    let dropdown_sheet: Rc<std::cell::Cell<Option<usize>>> = Rc::new(std::cell::Cell::new(None));
    {
        let state = state.clone();
        let app_ref = app.as_weak();
        let menu_service = menu_service.clone();
        controls.on_toggle_bool(move |row, col| {
            if let Some(app) = app_ref.upgrade() {
                if crate::mutation_guard::refused(&app, &state) || row < 0 || col < 0 {
                    return;
                }
                let cell = CellRef {
                    row: row as u32,
                    col: col as u32,
                };
                let next = {
                    let current = state.current.borrow();
                    if current
                        .raw(cell)
                        .is_some_and(|r| r.trim_start().starts_with('='))
                    {
                        return;
                    }
                    let vals = evaluate_current(&state);
                    let is_true = matches!(vals.get(&cell), Some(Value::Bool(true)))
                        || current
                            .raw(cell)
                            .is_some_and(|r| r.eq_ignore_ascii_case("TRUE"));
                    if is_true {
                        "FALSE"
                    } else {
                        "TRUE"
                    }
                };
                commit_cell_control_value(&app, &state, &menu_service, cell, next);
            }
        });
    }
    {
        let state = state.clone();
        let app_ref = app.as_weak();
        let dropdown_sheet = dropdown_sheet.clone();
        controls.on_open_validation_dropdown(move |row, col| {
            if let Some(app) = app_ref.upgrade() {
                if row < 0 || col < 0 {
                    return;
                }
                let cell = CellRef {
                    row: row as u32,
                    col: col as u32,
                };
                let (items, current_val): (Vec<SharedString>, String) = {
                    let current = state.current.borrow();
                    let list = match current.validations.iter().rfind(|r| r.range.contains(cell)) {
                        Some(rule) => match &rule.rule.criteria {
                            loom_sheets_core::ValidationCriteria::List(list) => {
                                list.iter().map(SharedString::from).collect()
                            }
                            loom_sheets_core::ValidationCriteria::RangeList(range) => {
                                let vals = evaluate_current(&state);
                                let mut out = Vec::new();
                                for r in range.start.row..=range.end.row {
                                    for c in range.start.col..=range.end.col {
                                        let src = CellRef { row: r, col: c };
                                        let text = vals
                                            .get(&src)
                                            .filter(|v| !matches!(v, Value::Empty))
                                            .map(Value::display)
                                            .or_else(|| current.raw(src).map(str::to_string))
                                            .unwrap_or_default();
                                        let t = text.trim();
                                        if !t.is_empty() {
                                            out.push(SharedString::from(t));
                                        }
                                    }
                                }
                                out
                            }
                            _ => Vec::new(),
                        },
                        None => Vec::new(),
                    };
                    let cur = current.raw(cell).unwrap_or_default().to_owned();
                    (list, cur)
                };
                let ctrl = app.global::<crate::CellControls>();
                if items.is_empty() {
                    dropdown_sheet.set(None);
                    ctrl.set_dropdown_open(false);
                } else {
                    use slint::Model as _;
                    if let Some(anchor) = ctrl
                        .get_validations()
                        .iter()
                        .find(|v| v.row == row && v.col == col)
                    {
                        ctrl.set_dropdown_x(anchor.x);
                        ctrl.set_dropdown_y(anchor.y + anchor.height);
                        ctrl.set_dropdown_width(anchor.width.max(140.0));
                    }
                    let highlighted = items
                        .iter()
                        .position(|item| item.as_str() == current_val)
                        .unwrap_or(0) as i32;
                    ctrl.set_dropdown_row(row);
                    ctrl.set_dropdown_col(col);
                    ctrl.set_dropdown_highlighted(highlighted);
                    ctrl.set_dropdown_current(SharedString::from(current_val));
                    ctrl.set_dropdown_items(slint::ModelRc::new(slint::VecModel::from(items)));
                    dropdown_sheet.set(Some(*state.active_sheet_index.borrow()));
                    ctrl.set_dropdown_open(true);
                }
            }
        });
    }
    {
        let state = state.clone();
        let app_ref = app.as_weak();
        let menu_service = menu_service.clone();
        let dropdown_sheet = dropdown_sheet.clone();
        controls.on_select_validation_item(move |row, col, value| {
            if let Some(app) = app_ref.upgrade() {
                if crate::mutation_guard::refused(&app, &state) {
                    return;
                }
                let ctrl = app.global::<crate::CellControls>();
                ctrl.set_dropdown_open(false);
                let opened = dropdown_sheet.take();
                if opened != Some(*state.active_sheet_index.borrow()) || row < 0 || col < 0 {
                    app.invoke_focus_grid();
                    return;
                }
                let cell = CellRef {
                    row: row as u32,
                    col: col as u32,
                };
                commit_cell_control_value(&app, &state, &menu_service, cell, value.as_str());
                app.invoke_focus_grid();
            }
        });
    }
    {
        let app_ref = app.as_weak();
        controls.on_close_validation_dropdown(move || {
            dropdown_sheet.set(None);
            if let Some(app) = app_ref.upgrade() {
                let ctrl = app.global::<crate::CellControls>();
                let was_open = ctrl.get_dropdown_open();
                ctrl.set_dropdown_open(false);
                if was_open {
                    app.invoke_focus_grid();
                }
            }
        });
    }
}

/// Quick-formula (Sum, Average, ...) and Fill Down. Both change the workbook,
/// so both start with the shared admission guard.
pub(crate) fn register_quick_edit_actions(
    app: &SheetsApp,
    state: &Rc<GuiState>,
    menu_service: &Arc<NativeMenuBar>,
) {
    {
        let state = state.clone();
        let app_ref = app.as_weak();
        let menu_service = menu_service.clone();
        app.on_quick_formula(move |func| {
            if let Some(app) = app_ref.upgrade() {
                if crate::mutation_guard::refused(&app, &state) {
                    return;
                }
                if let Some(cell) = CellRef::parse(app.get_selected_cell().as_str()) {
                    let range_str = app.get_selection_range();
                    let formula_text = if range_str.contains(':') {
                        format!("={func}({range_str})")
                    } else {
                        let col = cell
                            .to_a1()
                            .trim_end_matches(|c: char| c.is_ascii_digit())
                            .to_string();
                        format!("={func}({col}1:{col}5)")
                    };
                    let committed = {
                        let mut current = state.current.borrow_mut();
                        let mut undo = state.undo_stack.borrow_mut();
                        let mut redo = state.redo_stack.borrow_mut();
                        commit_formula_edit(&mut current, &mut undo, &mut redo, cell, &formula_text)
                    };
                    if committed {
                        apply_sheet(&app, &state);
                        sync_menu_state(&menu_service, &app, &state);
                        app.set_formula_feedback(SharedString::from(format!(
                            "Inserted {func} formula"
                        )));
                    }
                }
            }
        });
    }

    {
        let state = state.clone();
        let app_ref = app.as_weak();
        let menu_service = menu_service.clone();
        app.on_fill_selection(move || {
            if let Some(app) = app_ref.upgrade() {
                if crate::mutation_guard::refused(&app, &state) {
                    return;
                }
                let changed = {
                    let selection = selection_from_app(&app);
                    let mut current = state.current.borrow_mut();
                    let mut undo = state.undo_stack.borrow_mut();
                    let mut redo = state.redo_stack.borrow_mut();
                    fill_selection_down(&mut current, &mut undo, &mut redo, selection)
                };
                if changed {
                    let source = selection_from_app(&app).range();
                    if let Some(target) = fill_target_range(source) {
                        let expanded = CellRange::new(source.start, target.end);
                        update_selection_range(
                            &app,
                            &state.current.borrow(),
                            &evaluate(&state.current.borrow()),
                            GridSelection::new(source.start, expanded.end),
                        );
                    }
                    apply_sheet(&app, &state);
                    sync_menu_state(&menu_service, &app, &state);
                    app.set_formula_feedback(SharedString::from(format!(
                        "Filled {} down",
                        app.get_selection_range()
                    )));
                }
            }
        });
    }
}
