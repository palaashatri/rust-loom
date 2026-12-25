//! Exact numeric entry for cell style and sheet geometry, alongside steppers.

use std::rc::Rc;
use std::sync::Arc;

use loom_desktop::NativeMenuBar;
use loom_sheets_core::CellRef;
use slint::{ComponentHandle, SharedString};

use crate::formatting::{
    adjust_selection_font_size, set_selection_decimal_places_exact, set_selection_font_size,
};
use crate::{
    apply_sheet, commit_transaction, selection_from_app, sync_menu_state, GuiState,
    SheetTransaction, SheetsApp,
};

const FONT_MIN: u8 = crate::formatting::FONT_MIN_PT;
const FONT_MAX: u8 = crate::formatting::FONT_MAX_PT;
const ROW_MIN: f32 = 16.0;
const ROW_MAX: f32 = 160.0;
const COLUMN_MIN: f32 = 32.0;
const COLUMN_MAX: f32 = 400.0;

mod formulas;
mod metadata;

pub(super) fn register(app: &SheetsApp, state: &Rc<GuiState>, menu_service: &Arc<NativeMenuBar>) {
    register_font_actions(app, state, menu_service);
    register_geometry_actions(app, state, menu_service);
    register_decimal_action(app, state, menu_service);
}

fn register_decimal_action(
    app: &SheetsApp,
    state: &Rc<GuiState>,
    menu_service: &Arc<NativeMenuBar>,
) {
    let state = state.clone();
    let app_ref = app.as_weak();
    let menu_service = menu_service.clone();
    app.global::<crate::SheetInspectorActions>()
        .on_set_decimals(move |input| {
            let Some(app) = app_ref.upgrade() else {
                return false;
            };
            if crate::mutation_guard::refused(&app, &state) {
                return false;
            }
            let Some(decimals) = parse_decimal_places(input.as_str()) else {
                app.set_status_left("Enter a whole number of decimal places from 0 to 10.".into());
                return false;
            };
            let selection = selection_from_app(&app);
            if set_selection_decimal_places_exact(
                &mut state.current.borrow_mut(),
                &mut state.undo_stack.borrow_mut(),
                &mut state.redo_stack.borrow_mut(),
                selection.range(),
                decimals,
            ) {
                apply_sheet(&app, &state);
                sync_menu_state(&menu_service, &app, &state);
            }
            app.set_status_left(SharedString::from(format!("Decimals {decimals}")));
            true
        });
}

fn register_font_actions(app: &SheetsApp, state: &Rc<GuiState>, menu_service: &Arc<NativeMenuBar>) {
    {
        let state = state.clone();
        let app_ref = app.as_weak();
        let menu_service = menu_service.clone();
        app.on_adjust_font(move |delta| {
            let Some(app) = app_ref.upgrade() else {
                return;
            };
            if crate::mutation_guard::refused(&app, &state) {
                return;
            }
            let selection = selection_from_app(&app);
            if adjust_selection_font_size(
                &mut state.current.borrow_mut(),
                &mut state.undo_stack.borrow_mut(),
                &mut state.redo_stack.borrow_mut(),
                selection.range(),
                delta,
            ) {
                let size = crate::formatting::effective_font_pt(
                    &state.current.borrow().cell_style(selection.anchor),
                );
                apply_sheet(&app, &state);
                sync_menu_state(&menu_service, &app, &state);
                app.set_status_left(SharedString::from(format!("Font size {size} pt")));
            }
        });
    }

    {
        let state = state.clone();
        let app_ref = app.as_weak();
        let menu_service = menu_service.clone();
        app.on_set_font_size(move |input| {
            let Some(app) = app_ref.upgrade() else {
                return false;
            };
            if crate::mutation_guard::refused(&app, &state) {
                return false;
            }
            let Some(size) = parse_font_size(input.as_str()) else {
                app.set_status_left("Enter a whole font size from 8 to 72 pt".into());
                return false;
            };
            let selection = selection_from_app(&app);
            if set_selection_font_size(
                &mut state.current.borrow_mut(),
                &mut state.undo_stack.borrow_mut(),
                &mut state.redo_stack.borrow_mut(),
                selection.range(),
                size,
            ) {
                apply_sheet(&app, &state);
                sync_menu_state(&menu_service, &app, &state);
            }
            app.set_status_left(SharedString::from(format!("Font size {size} pt")));
            true
        });
    }
}

fn register_geometry_actions(
    app: &SheetsApp,
    state: &Rc<GuiState>,
    menu_service: &Arc<NativeMenuBar>,
) {
    {
        let state = state.clone();
        let app_ref = app.as_weak();
        let menu_service = menu_service.clone();
        app.on_adjust_row_height(move |delta| {
            let Some(app) = app_ref.upgrade() else {
                return;
            };
            if crate::mutation_guard::refused(&app, &state) {
                return;
            }
            let Some(cell) = selected_cell(&app) else {
                return;
            };
            let before = state.current.borrow().clone();
            let previous = before.row_height(cell.row);
            let height = (previous + delta as f32).clamp(ROW_MIN, ROW_MAX);
            if height == previous {
                app.set_status_left(SharedString::from(format!(
                    "Row {} height: {height} px",
                    cell.row + 1
                )));
                return;
            }
            let mut after = before.clone();
            after.set_row_height(cell.row, height);
            commit_transaction(
                &mut state.current.borrow_mut(),
                &mut state.undo_stack.borrow_mut(),
                &mut state.redo_stack.borrow_mut(),
                SheetTransaction::Snapshot {
                    before: Box::new(before),
                    after: Box::new(after),
                },
            );
            apply_sheet(&app, &state);
            sync_menu_state(&menu_service, &app, &state);
            app.set_status_left(SharedString::from(format!(
                "Row {} height: {height} px",
                cell.row + 1
            )));
        });
    }

    {
        let state = state.clone();
        let app_ref = app.as_weak();
        let menu_service = menu_service.clone();
        app.on_adjust_col_width(move |delta| {
            let Some(app) = app_ref.upgrade() else {
                return;
            };
            if crate::mutation_guard::refused(&app, &state) {
                return;
            }
            let Some(cell) = selected_cell(&app) else {
                return;
            };
            let before = state.current.borrow().clone();
            let previous = before.col_width(cell.col);
            let width = (previous + delta as f32).clamp(COLUMN_MIN, COLUMN_MAX);
            if width == previous {
                app.set_status_left(SharedString::from(format!("Column width: {width} px")));
                return;
            }
            let mut after = before.clone();
            after.set_col_width(cell.col, width);
            commit_transaction(
                &mut state.current.borrow_mut(),
                &mut state.undo_stack.borrow_mut(),
                &mut state.redo_stack.borrow_mut(),
                SheetTransaction::Snapshot {
                    before: Box::new(before),
                    after: Box::new(after),
                },
            );
            apply_sheet(&app, &state);
            sync_menu_state(&menu_service, &app, &state);
            app.set_status_left(SharedString::from(format!("Column width: {width} px")));
        });
    }

    {
        let state = state.clone();
        let app_ref = app.as_weak();
        let menu_service = menu_service.clone();
        app.on_set_row_height(move |input| {
            let Some(app) = app_ref.upgrade() else {
                return false;
            };
            if crate::mutation_guard::refused(&app, &state) {
                return false;
            }
            let Some(height) = parse_dimension(input.as_str(), ROW_MIN, ROW_MAX) else {
                app.set_status_left("Enter a row height from 16 to 160 px".into());
                return false;
            };
            set_geometry(&app, &state, &menu_service, Geometry::Row, height)
        });
    }

    {
        let state = state.clone();
        let app_ref = app.as_weak();
        let menu_service = menu_service.clone();
        app.on_set_col_width(move |input| {
            let Some(app) = app_ref.upgrade() else {
                return false;
            };
            if crate::mutation_guard::refused(&app, &state) {
                return false;
            }
            let Some(width) = parse_dimension(input.as_str(), COLUMN_MIN, COLUMN_MAX) else {
                app.set_status_left("Enter a column width from 32 to 400 px".into());
                return false;
            };
            set_geometry(&app, &state, &menu_service, Geometry::Column, width)
        });
    }
}

#[derive(Clone, Copy)]
enum Geometry {
    Row,
    Column,
}

fn set_geometry(
    app: &SheetsApp,
    state: &Rc<GuiState>,
    menu_service: &Arc<NativeMenuBar>,
    geometry: Geometry,
    value: f32,
) -> bool {
    let Some(cell) = selected_cell(app) else {
        app.set_status_left("Select a cell before editing worksheet geometry".into());
        return false;
    };
    let before = state.current.borrow().clone();
    let old_value = match geometry {
        Geometry::Row => before.row_height(cell.row),
        Geometry::Column => before.col_width(cell.col),
    };
    if old_value != value {
        let mut after = before.clone();
        match geometry {
            Geometry::Row => after.set_row_height(cell.row, value),
            Geometry::Column => after.set_col_width(cell.col, value),
        }
        commit_transaction(
            &mut state.current.borrow_mut(),
            &mut state.undo_stack.borrow_mut(),
            &mut state.redo_stack.borrow_mut(),
            SheetTransaction::Snapshot {
                before: Box::new(before),
                after: Box::new(after),
            },
        );
        apply_sheet(app, state);
        sync_menu_state(menu_service, app, state);
    }
    let status = match geometry {
        Geometry::Row => format!("Row {} height: {value} px", cell.row + 1),
        Geometry::Column => format!("Column width: {value} px"),
    };
    app.set_status_left(SharedString::from(status));
    true
}

fn selected_cell(app: &SheetsApp) -> Option<CellRef> {
    let selected = app.get_selected_cell();
    CellRef::parse(selected.as_str())
}

fn parse_font_size(input: &str) -> Option<u8> {
    let size = input.trim().parse::<u8>().ok()?;
    (FONT_MIN..=FONT_MAX).contains(&size).then_some(size)
}

fn parse_decimal_places(input: &str) -> Option<u8> {
    let places = input.trim().parse::<u8>().ok()?;
    (places <= 10).then_some(places)
}

use loom_sheets_core::Sheet;

fn parse_dimension(input: &str, minimum: f32, maximum: f32) -> Option<f32> {
    let value = input.trim().parse::<f32>().ok()?;
    (value.is_finite() && (minimum..=maximum).contains(&value)).then_some(value)
}

fn shift_index_on_delete(index: u32, deleted: u32) -> Option<u32> {
    if index < deleted {
        Some(index)
    } else if index > deleted {
        Some(index - 1)
    } else {
        None
    }
}

fn shift_range_on_row_delete(
    range: loom_sheets_core::CellRange,
    target_row: u32,
) -> Option<loom_sheets_core::CellRange> {
    let r0 = range.start.row.min(range.end.row);
    let r1 = range.start.row.max(range.end.row);
    if r0 == r1 && r0 == target_row {
        return None;
    }
    let new_r0 = if r0 > target_row { r0 - 1 } else { r0 };
    let new_r1 = if r1 >= target_row {
        r1.saturating_sub(1)
    } else {
        r1
    };
    if new_r0 > new_r1 {
        return None;
    }
    Some(loom_sheets_core::CellRange::new(
        CellRef {
            row: new_r0,
            col: range.start.col,
        },
        CellRef {
            row: new_r1,
            col: range.end.col,
        },
    ))
}

fn shift_range_on_col_delete(
    range: loom_sheets_core::CellRange,
    target_col: u32,
) -> Option<loom_sheets_core::CellRange> {
    let c0 = range.start.col.min(range.end.col);
    let c1 = range.start.col.max(range.end.col);
    if c0 == c1 && c0 == target_col {
        return None;
    }
    let new_c0 = if c0 > target_col { c0 - 1 } else { c0 };
    let new_c1 = if c1 >= target_col {
        c1.saturating_sub(1)
    } else {
        c1
    };
    if new_c0 > new_c1 {
        return None;
    }
    Some(loom_sheets_core::CellRange::new(
        CellRef {
            row: range.start.row,
            col: new_c0,
        },
        CellRef {
            row: range.end.row,
            col: new_c1,
        },
    ))
}

/// Delete a row and shift following rows upwards, preserving worksheet metadata.
pub(crate) fn delete_row(sheet: &Sheet, target_row: u32) -> Option<Sheet> {
    let dims = sheet.dimensions();
    if dims.rows <= 1 {
        return None;
    }
    let mut new_sheet = Sheet::new(&sheet.name);
    new_sheet.freeze_rows = sheet.freeze_rows.min(dims.rows.saturating_sub(2));
    new_sheet.freeze_cols = sheet.freeze_cols;
    new_sheet.tab_color = sheet.tab_color.clone();
    new_sheet.hidden_cols = sheet.hidden_cols.clone();
    let mut base_hidden_rows = sheet.hidden_rows.clone();
    if sheet.auto_filter.enabled {
        if target_row == sheet.auto_filter.header_row {
            let mut af_probe = sheet.clone();
            loom_sheets_core::data_tools::recompute_hidden_rows(
                &mut af_probe,
                &loom_sheets_core::evaluate(sheet),
            );
            for r in &af_probe.hidden_rows {
                if !sheet.category_hidden_rows.contains(r) {
                    base_hidden_rows.remove(r);
                }
            }
        } else {
            new_sheet.auto_filter = sheet.auto_filter.clone();
            if target_row < new_sheet.auto_filter.header_row {
                new_sheet.auto_filter.header_row -= 1;
            }
        }
    }
    new_sheet.hidden_rows = base_hidden_rows
        .iter()
        .filter_map(|&r| shift_index_on_delete(r, target_row))
        .collect();
    new_sheet.category_hidden_rows = sheet
        .category_hidden_rows
        .iter()
        .filter_map(|&r| shift_index_on_delete(r, target_row))
        .collect();
    new_sheet.categories = sheet.categories.clone();
    new_sheet.sort_rules = sheet.sort_rules.clone();
    new_sheet.filter_conditions = sheet.filter_conditions.clone();
    for (&col, &w) in &sheet.col_widths {
        new_sheet.set_col_width(col, w);
    }
    for (&r, &h) in &sheet.row_heights {
        if let Some(nr) = shift_index_on_delete(r, target_row) {
            new_sheet.set_row_height(nr, h);
        }
    }
    for (cell, c) in &sheet.cells {
        if let Some(nr) = shift_index_on_delete(cell.row, target_row) {
            new_sheet.cells.insert(
                CellRef {
                    row: nr,
                    col: cell.col,
                },
                c.clone(),
            );
        }
    }
    for (cell, align) in &sheet.alignments {
        if let Some(nr) = shift_index_on_delete(cell.row, target_row) {
            new_sheet.alignments.insert(
                CellRef {
                    row: nr,
                    col: cell.col,
                },
                *align,
            );
        }
    }
    for (cell, style) in &sheet.styles {
        if let Some(nr) = shift_index_on_delete(cell.row, target_row) {
            new_sheet.styles.insert(
                CellRef {
                    row: nr,
                    col: cell.col,
                },
                style.clone(),
            );
        }
    }
    for (cell, ctrl) in &sheet.cell_controls {
        if let Some(nr) = shift_index_on_delete(cell.row, target_row) {
            new_sheet.cell_controls.insert(
                CellRef {
                    row: nr,
                    col: cell.col,
                },
                ctrl.clone(),
            );
        }
    }
    formulas::rewrite(
        &mut new_sheet,
        loom_sheets_core::ref_delete::DeletedLine::Row(target_row),
        &sheet.name,
    );
    new_sheet.pivots = sheet
        .pivots
        .iter()
        .filter_map(|p| {
            let source_range = shift_range_on_row_delete(p.source_range, target_row)?;
            let output_on_this_sheet = p
                .last_output_sheet
                .as_deref()
                .map_or(true, |s| s == sheet.name);
            let mut next = p.clone();
            next.source_range = source_range;
            if output_on_this_sheet {
                next.destination_cell.row =
                    shift_index_on_delete(p.destination_cell.row, target_row)?;
                next.last_output_range = p
                    .last_output_range
                    .and_then(|r| shift_range_on_row_delete(r, target_row));
                if next.last_output_range.is_none() {
                    next.last_output_sheet = None;
                }
            }
            Some(next)
        })
        .collect();
    new_sheet.slicers = sheet
        .slicers
        .iter()
        .filter_map(|s| {
            let source_range = shift_range_on_row_delete(s.source_range, target_row)?;
            let mut next = s.clone();
            next.source_range = source_range;
            Some(next)
        })
        .collect();
    new_sheet.objects = sheet
        .objects
        .iter()
        .filter_map(|object| object.after_deleted_row(target_row))
        .collect();
    metadata::carry(sheet, &mut new_sheet, metadata::Deleted::Row(target_row));
    Some(new_sheet)
}

/// Delete a column and shift following columns leftwards, preserving worksheet metadata.
pub(crate) fn delete_col(sheet: &Sheet, target_col: u32) -> Option<Sheet> {
    let dims = sheet.dimensions();
    if dims.cols <= 1 {
        return None;
    }
    let mut new_sheet = Sheet::new(&sheet.name);
    new_sheet.freeze_rows = sheet.freeze_rows;
    new_sheet.freeze_cols = sheet.freeze_cols.min(dims.cols.saturating_sub(2));
    new_sheet.tab_color = sheet.tab_color.clone();
    new_sheet.hidden_rows = sheet.hidden_rows.clone();
    new_sheet.category_hidden_rows = sheet.category_hidden_rows.clone();
    new_sheet.hidden_cols = sheet
        .hidden_cols
        .iter()
        .filter_map(|&c| shift_index_on_delete(c, target_col))
        .collect();
    if let Some(group_col) = shift_index_on_delete(sheet.categories.group_by_col, target_col) {
        let mut cats = sheet.categories.clone();
        cats.group_by_col = group_col;
        cats.summary_col = cats
            .summary_col
            .and_then(|c| shift_index_on_delete(c, target_col));
        new_sheet.categories = cats;
    } else {
        for r in &sheet.category_hidden_rows {
            new_sheet.hidden_rows.remove(r);
        }
        new_sheet.category_hidden_rows.clear();
    }
    if sheet.auto_filter.enabled {
        new_sheet.auto_filter.enabled = true;
        new_sheet.auto_filter.header_row = sheet.auto_filter.header_row;
        for (&col, vals) in &sheet.auto_filter.column_filters {
            if let Some(nc) = shift_index_on_delete(col, target_col) {
                new_sheet
                    .auto_filter
                    .column_filters
                    .insert(nc, vals.clone());
            }
        }
    }
    new_sheet.sort_rules = sheet
        .sort_rules
        .iter()
        .filter_map(|r| {
            let col = shift_index_on_delete(r.col, target_col)?;
            let mut next = r.clone();
            next.col = col;
            Some(next)
        })
        .collect();
    new_sheet.filter_conditions = sheet
        .filter_conditions
        .iter()
        .filter_map(|f| {
            let col = shift_index_on_delete(f.col, target_col)?;
            let mut next = f.clone();
            next.col = col;
            Some(next)
        })
        .collect();
    for (&r, &h) in &sheet.row_heights {
        new_sheet.set_row_height(r, h);
    }
    for (&c, &w) in &sheet.col_widths {
        if let Some(nc) = shift_index_on_delete(c, target_col) {
            new_sheet.set_col_width(nc, w);
        }
    }
    for (cell, c) in &sheet.cells {
        if let Some(nc) = shift_index_on_delete(cell.col, target_col) {
            new_sheet.cells.insert(
                CellRef {
                    row: cell.row,
                    col: nc,
                },
                c.clone(),
            );
        }
    }
    for (cell, align) in &sheet.alignments {
        if let Some(nc) = shift_index_on_delete(cell.col, target_col) {
            new_sheet.alignments.insert(
                CellRef {
                    row: cell.row,
                    col: nc,
                },
                *align,
            );
        }
    }
    for (cell, style) in &sheet.styles {
        if let Some(nc) = shift_index_on_delete(cell.col, target_col) {
            new_sheet.styles.insert(
                CellRef {
                    row: cell.row,
                    col: nc,
                },
                style.clone(),
            );
        }
    }
    for (cell, ctrl) in &sheet.cell_controls {
        if let Some(nc) = shift_index_on_delete(cell.col, target_col) {
            new_sheet.cell_controls.insert(
                CellRef {
                    row: cell.row,
                    col: nc,
                },
                ctrl.clone(),
            );
        }
    }
    formulas::rewrite(
        &mut new_sheet,
        loom_sheets_core::ref_delete::DeletedLine::Col(target_col),
        &sheet.name,
    );
    new_sheet.pivots = sheet
        .pivots
        .iter()
        .filter_map(|p| {
            let source_range = shift_range_on_col_delete(p.source_range, target_col)?;
            let row_field = shift_index_on_delete(p.row_field, target_col)?;
            let value_field = shift_index_on_delete(p.value_field, target_col)?;
            let output_on_this_sheet = p
                .last_output_sheet
                .as_deref()
                .map_or(true, |s| s == sheet.name);
            let mut next = p.clone();
            next.source_range = source_range;
            next.row_field = row_field;
            next.value_field = value_field;
            next.col_field = p
                .col_field
                .and_then(|c| shift_index_on_delete(c, target_col));
            if output_on_this_sheet {
                next.destination_cell.col =
                    shift_index_on_delete(p.destination_cell.col, target_col)?;
                next.last_output_range = p
                    .last_output_range
                    .and_then(|r| shift_range_on_col_delete(r, target_col));
                if next.last_output_range.is_none() {
                    next.last_output_sheet = None;
                }
            }
            Some(next)
        })
        .collect();
    if sheet.auto_filter.enabled && sheet.auto_filter.column_filters.contains_key(&target_col) {
        let mut old_af = sheet.clone();
        loom_sheets_core::data_tools::recompute_hidden_rows(
            &mut old_af,
            &loom_sheets_core::evaluate(sheet),
        );
        let mut new_af = new_sheet.clone();
        loom_sheets_core::data_tools::recompute_hidden_rows(
            &mut new_af,
            &loom_sheets_core::evaluate(&new_sheet),
        );
        for r in &old_af.hidden_rows {
            if !new_af.hidden_rows.contains(r) && !new_sheet.category_hidden_rows.contains(r) {
                new_sheet.hidden_rows.remove(r);
            }
        }
    }
    new_sheet.slicers = sheet
        .slicers
        .iter()
        .filter_map(|s| {
            let source_range = shift_range_on_col_delete(s.source_range, target_col)?;
            let field_col = shift_index_on_delete(s.field_col, target_col)?;
            let mut next = s.clone();
            next.source_range = source_range;
            next.field_col = field_col;
            Some(next)
        })
        .collect();
    new_sheet.objects = sheet
        .objects
        .iter()
        .filter_map(|object| object.after_deleted_col(target_col))
        .collect();
    metadata::carry(sheet, &mut new_sheet, metadata::Deleted::Col(target_col));
    Some(new_sheet)
}

/// Commit a row deletion made by [`delete_row`]. Refused, with nothing changed,
/// when the deletion cannot be kept in undo history.
pub(crate) fn commit_row_deletion(
    state: &GuiState,
    before: Sheet,
    after: Sheet,
    row: u32,
) -> Result<bool, String> {
    let line = loom_sheets_core::ref_delete::DeletedLine::Row(row);
    formulas::commit(state, before, after, line)
}

/// Commit a column deletion made by [`delete_col`]. Refused, with nothing
/// changed, when the deletion cannot be kept in undo history.
pub(crate) fn commit_column_deletion(
    state: &GuiState,
    before: Sheet,
    after: Sheet,
    col: u32,
) -> Result<bool, String> {
    let line = loom_sheets_core::ref_delete::DeletedLine::Col(col);
    formulas::commit(state, before, after, line)
}

/// What the status bar adds when a deletion dropped other tabs' undo history.
pub(crate) fn other_tabs_note(cleared: bool) -> &'static str {
    if cleared {
        ". Undo history on other tabs was cleared"
    } else {
        ""
    }
}
