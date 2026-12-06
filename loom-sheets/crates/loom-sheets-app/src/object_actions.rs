//! Direct manipulation of worksheet objects.

use std::rc::Rc;
use std::sync::Arc;

use loom_desktop::NativeMenuBar;
use loom_sheets_core::style::FillColor;
use loom_sheets_core::{CellRef, Sheet, SheetObject};
use slint::{ComponentHandle, SharedString};

use crate::{
    apply_sheet, project_current, project_current_without_reveal, push_history, sync_menu_state,
    GuiState, SheetTransaction, SheetsApp,
};

const MIN_OBJECT_WIDTH: u32 = 80;
const MIN_OBJECT_HEIGHT: u32 = 48;
const MAX_OBJECT_SIZE: u32 = 4096;
const DRAG_DIMENSION_HEADROOM: u32 = 1024;

/// Add a deterministic object-rich fixture to the starter workbook for the
/// native Linux screenshot and visual smoke probe.
pub(crate) fn seed_demo_objects(sheet: &mut Sheet) {
    let mut callout = SheetObject::shape(CellRef { row: 2, col: 3 }, "Drag or resize me");
    callout.width = 300;
    callout.height = 120;
    callout.fill = FillColor::Purple;
    sheet.objects.push(callout);

    let mut note = SheetObject::shape(CellRef { row: 8, col: 1 }, "Anchored worksheet object");
    note.width = 260;
    note.height = 88;
    note.fill = FillColor::Green;
    sheet.objects.push(note);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ObjectGestureMode {
    Move,
    Resize,
    Bounds,
    Rotate,
}

#[derive(Debug, Clone)]
pub(crate) struct ObjectGesture {
    pub(crate) index: usize,
    pub(crate) before_anchor: CellRef,
    pub(crate) before_width: u32,
    pub(crate) before_height: u32,
    pub(crate) before_rotation: i16,
    pub(crate) preview_anchor: CellRef,
    pub(crate) preview_width: u32,
    pub(crate) preview_height: u32,
    pub(crate) preview_rotation: i16,
    pub(crate) mode: ObjectGestureMode,
    pub(crate) sheet_index: usize,
    pub(crate) document_generation: u64,
    pub(crate) context_generation: u64,
}

fn finite_delta(value: f32) -> f32 {
    if value.is_finite() {
        value
    } else {
        0.0
    }
}

/// Map a rendered pointer delta to the worksheet anchor under the pointer.
/// The sparse custom row/column dimensions are included so a drag crossing a
/// resized band lands on the same cell boundary the grid displays.
pub(crate) fn anchor_after_drag(
    sheet: &Sheet,
    start: CellRef,
    delta_x: f32,
    delta_y: f32,
    zoom: f32,
) -> CellRef {
    let zoom = if zoom.is_finite() && zoom > 0.0 {
        zoom.clamp(0.5, 3.0)
    } else {
        1.0
    };
    let default_col_width = crate::GRID_COL_WIDTH * zoom;
    let default_row_height = crate::GRID_ROW_HEIGHT * zoom;
    let scaled_cols: std::collections::BTreeMap<u32, f32> = sheet
        .col_widths
        .iter()
        .map(|(&col, &width)| (col, width * zoom))
        .collect();
    let scaled_rows: std::collections::BTreeMap<u32, f32> = sheet
        .row_heights
        .iter()
        .map(|(&row, &height)| (row, height * zoom))
        .collect();
    let dimensions = sheet.dimensions();
    let col_count = dimensions
        .cols
        .max(start.col.saturating_add(DRAG_DIMENSION_HEADROOM));
    let row_count = dimensions
        .rows
        .max(start.row.saturating_add(DRAG_DIMENSION_HEADROOM));
    let start_x = crate::dimension_offset(start.col, default_col_width, &scaled_cols);
    let start_y = crate::dimension_offset(start.row, default_row_height, &scaled_rows);
    let target_x = (start_x + finite_delta(delta_x)).max(0.0);
    let target_y = (start_y + finite_delta(delta_y)).max(0.0);
    CellRef {
        col: crate::dimension_index_at_offset(target_x, col_count, default_col_width, &scaled_cols),
        row: crate::dimension_index_at_offset(
            target_y,
            row_count,
            default_row_height,
            &scaled_rows,
        ),
    }
}

fn resized_dimensions_from_size(
    width: u32,
    height: u32,
    delta_x: f32,
    delta_y: f32,
    zoom: f32,
) -> (u32, u32) {
    let zoom = if zoom.is_finite() && zoom > 0.0 {
        zoom.clamp(0.5, 3.0)
    } else {
        1.0
    };
    let width = (width as f32 + finite_delta(delta_x) / zoom)
        .round()
        .clamp(MIN_OBJECT_WIDTH as f32, MAX_OBJECT_SIZE as f32) as u32;
    let height = (height as f32 + finite_delta(delta_y) / zoom)
        .round()
        .clamp(MIN_OBJECT_HEIGHT as f32, MAX_OBJECT_SIZE as f32) as u32;
    (width, height)
}

fn keyboard_step_object(
    anchor: &mut CellRef,
    width: &mut u32,
    height: &mut u32,
    mode: ObjectGestureMode,
    delta_col: i32,
    delta_row: i32,
) -> bool {
    match mode {
        ObjectGestureMode::Move => {
            let col = anchor.col.saturating_add_signed(delta_col);
            let row = anchor.row.saturating_add_signed(delta_row);
            if (anchor.col, anchor.row) == (col, row) {
                return false;
            }
            anchor.col = col;
            anchor.row = row;
        }
        ObjectGestureMode::Resize => {
            let new_width = (*width as i64 + i64::from(delta_col) * 10)
                .clamp(MIN_OBJECT_WIDTH as i64, MAX_OBJECT_SIZE as i64)
                as u32;
            let new_height = (*height as i64 + i64::from(delta_row) * 10)
                .clamp(MIN_OBJECT_HEIGHT as i64, MAX_OBJECT_SIZE as i64)
                as u32;
            if (*width, *height) == (new_width, new_height) {
                return false;
            }
            *width = new_width;
            *height = new_height;
        }
        ObjectGestureMode::Bounds | ObjectGestureMode::Rotate => return false,
    }
    true
}

/// One parsed, validated object-geometry edit. X/Y are the anchor's column and
/// row; width and height are document pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ObjectGeometryField {
    Column(u32),
    Row(u32),
    Width(u32),
    Height(u32),
}

fn parse_object_column(raw: &str) -> Result<u32, String> {
    let text = raw.trim();
    if text.is_empty() || !text.chars().all(|c| c.is_ascii_alphabetic()) {
        return Err("Object X must be a column letter such as D.".to_string());
    }
    CellRef::parse(&format!("{text}1"))
        .map(|cell| cell.col)
        .ok_or_else(|| "Object X must be a column between A and XFD.".to_string())
}

fn parse_object_row(raw: &str) -> Result<u32, String> {
    let text = raw.trim();
    if text.is_empty() || !text.chars().all(|c| c.is_ascii_digit()) {
        return Err("Object Y must be a whole row number from 1 to 1048576.".to_string());
    }
    CellRef::parse(&format!("A{text}"))
        .map(|cell| cell.row)
        .ok_or_else(|| "Object Y must be a row between 1 and 1048576.".to_string())
}

fn parse_object_pixels(raw: &str, field: &str, minimum: u32) -> Result<u32, String> {
    let text = raw.trim();
    let unit = text.len().saturating_sub(2);
    let number = if text.is_char_boundary(unit) && text[unit..].eq_ignore_ascii_case("px") {
        text[..unit].trim()
    } else {
        text
    };
    let value: f32 = number
        .parse()
        .map_err(|_| format!("{field} must be a whole number of pixels, for example 240 px."))?;
    if !value.is_finite() || value.fract() != 0.0 {
        return Err(format!("{field} must be a whole number of pixels."));
    }
    let value = value as u32;
    if !(minimum..=MAX_OBJECT_SIZE).contains(&value) {
        return Err(format!(
            "{field} must be between {minimum} and {MAX_OBJECT_SIZE} px."
        ));
    }
    Ok(value)
}

fn parse_object_geometry_field(field: i32, raw: &str) -> Result<ObjectGeometryField, String> {
    match field {
        0 => parse_object_column(raw).map(ObjectGeometryField::Column),
        1 => parse_object_row(raw).map(ObjectGeometryField::Row),
        2 => parse_object_pixels(raw, "Object width", MIN_OBJECT_WIDTH)
            .map(ObjectGeometryField::Width),
        3 => parse_object_pixels(raw, "Object height", MIN_OBJECT_HEIGHT)
            .map(ObjectGeometryField::Height),
        _ => Err("Unknown object geometry field.".to_string()),
    }
}

fn update_selected_object_style<F>(
    app: &SheetsApp,
    state: &Rc<GuiState>,
    menu_service: &Arc<NativeMenuBar>,
    status_label: &str,
    mutate: F,
) -> bool
where
    F: FnOnce(&mut SheetObject) -> bool,
{
    let index = app.get_selected_object();
    let Ok(index) = usize::try_from(index) else {
        app.set_status_left("Select an anchored object first.".into());
        return false;
    };
    cancel_active_gesture(app, state);
    let before = state.current.borrow().clone();
    let mut after = before.clone();
    let Some(object) = after.objects.get_mut(index) else {
        app.set_status_left("Select an anchored object first.".into());
        return false;
    };
    if !mutate(object) {
        return true;
    }
    let name = object_display_name_for(index, object);
    *state.current.borrow_mut() = after.clone();
    push_history(
        &mut state.undo_stack.borrow_mut(),
        SheetTransaction::Snapshot {
            before: Box::new(before),
            after: Box::new(after),
        },
    );
    state.redo_stack.borrow_mut().clear();
    apply_sheet(app, state);
    sync_menu_state(menu_service, app, state);
    app.set_status_left(SharedString::from(format!("{name} {status_label}.")));
    true
}

fn set_object_field(
    app: &SheetsApp,
    state: &Rc<GuiState>,
    menu_service: &Arc<NativeMenuBar>,
    field: i32,
    raw: &str,
) -> bool {
    let index = app.get_selected_object();
    let Ok(index) = usize::try_from(index) else {
        app.set_status_left("Select an anchored object first.".into());
        return false;
    };
    let edit = match parse_object_geometry_field(field, raw) {
        Ok(edit) => edit,
        Err(message) => {
            app.set_status_left(SharedString::from(message));
            return false;
        }
    };
    cancel_active_gesture(app, state);
    let before = state.current.borrow().clone();
    let mut after = before.clone();
    let Some(object) = after.objects.get_mut(index) else {
        app.set_status_left("Select an anchored object first.".into());
        return false;
    };
    let changed = match edit {
        ObjectGeometryField::Column(column) => {
            let changed = object.anchor.col != column;
            object.anchor.col = column;
            changed
        }
        ObjectGeometryField::Row(row) => {
            let changed = object.anchor.row != row;
            object.anchor.row = row;
            changed
        }
        ObjectGeometryField::Width(width) => {
            let changed = object.width != width;
            object.width = width;
            changed
        }
        ObjectGeometryField::Height(height) => {
            let changed = object.height != height;
            object.height = height;
            changed
        }
    };
    let name = object_display_name_for(index, object);
    if !changed {
        app.set_status_left(SharedString::from(format!("{name} unchanged.")));
        return true;
    }
    *state.current.borrow_mut() = after.clone();
    push_history(
        &mut state.undo_stack.borrow_mut(),
        SheetTransaction::Snapshot {
            before: Box::new(before),
            after: Box::new(after.clone()),
        },
    );
    state.redo_stack.borrow_mut().clear();
    apply_sheet(app, state);
    sync_menu_state(menu_service, app, state);
    let message = match edit {
        ObjectGeometryField::Column(_) | ObjectGeometryField::Row(_) => {
            format!(
                "{name} anchor set to {}.",
                after.objects[index].anchor.to_a1()
            )
        }
        ObjectGeometryField::Width(_) => {
            format!("{name} width set to {} px.", after.objects[index].width)
        }
        ObjectGeometryField::Height(_) => {
            format!("{name} height set to {} px.", after.objects[index].height)
        }
    };
    app.set_status_left(SharedString::from(message));
    true
}

pub(crate) fn arrange_selected_object(
    app: &SheetsApp,
    state: &Rc<GuiState>,
    menu_service: &Arc<NativeMenuBar>,
    action_idx: i32,
) -> bool {
    let action = match action_idx {
        0 => loom_sheets_core::ZOrderAction::BringForward,
        1 => loom_sheets_core::ZOrderAction::SendBackward,
        2 => loom_sheets_core::ZOrderAction::BringToFront,
        3 => loom_sheets_core::ZOrderAction::SendToBack,
        _ => return false,
    };
    let index = app.get_selected_object();
    let Ok(index) = usize::try_from(index) else {
        let msg = if state.current.borrow().objects.is_empty() {
            "No worksheet objects to arrange."
        } else {
            "Select a worksheet object to arrange."
        };
        app.set_status_left(msg.into());
        return false;
    };
    cancel_active_gesture(app, state);
    let before = state.current.borrow().clone();
    let mut after = before.clone();
    let Some(new_index) = loom_sheets_core::reorder_objects(&mut after.objects, index, action)
    else {
        let name = object_display_name(state, index);
        let msg = match action {
            loom_sheets_core::ZOrderAction::BringForward
            | loom_sheets_core::ZOrderAction::BringToFront => {
                format!("{name} is already at the front.")
            }
            loom_sheets_core::ZOrderAction::SendBackward
            | loom_sheets_core::ZOrderAction::SendToBack => {
                format!("{name} is already at the back.")
            }
        };
        app.set_status_left(SharedString::from(msg));
        return false;
    };
    let name = object_display_name_for(new_index, &after.objects[new_index]);
    *state.current.borrow_mut() = after.clone();
    push_history(
        &mut state.undo_stack.borrow_mut(),
        SheetTransaction::Snapshot {
            before: Box::new(before),
            after: Box::new(after),
        },
    );
    state.redo_stack.borrow_mut().clear();
    app.set_selected_object(new_index as i32);
    apply_sheet(app, state);
    sync_menu_state(menu_service, app, state);
    let verb = match action {
        loom_sheets_core::ZOrderAction::BringForward
        | loom_sheets_core::ZOrderAction::BringToFront => "Brought",
        loom_sheets_core::ZOrderAction::SendBackward
        | loom_sheets_core::ZOrderAction::SendToBack => "Sent",
    };
    let target = match action {
        loom_sheets_core::ZOrderAction::BringForward => "forward",
        loom_sheets_core::ZOrderAction::SendBackward => "backward",
        loom_sheets_core::ZOrderAction::BringToFront => "to front",
        loom_sheets_core::ZOrderAction::SendToBack => "to back",
    };
    app.set_status_left(SharedString::from(format!("{verb} {name} {target}.")));
    true
}

fn reveal_object(app: &SheetsApp, state: &Rc<GuiState>, index: usize) {
    let sheet = state.current.borrow();
    let Some(object) = sheet.objects.get(index) else {
        return;
    };
    let anchor = preview_geometry(state)
        .filter(|(preview_index, _, _, _, _)| *preview_index == index)
        .map(|(_, anchor, _, _, _)| anchor)
        .unwrap_or(object.anchor);
    let zoom = crate::grid_zoom(app);
    let columns: std::collections::BTreeMap<u32, f32> = sheet
        .col_widths
        .iter()
        .map(|(&column, &width)| (column, width * zoom))
        .collect();
    let rows: std::collections::BTreeMap<u32, f32> = sheet
        .row_heights
        .iter()
        .map(|(&row, &height)| (row, height * zoom))
        .collect();
    let x = crate::dimension_offset(anchor.col, crate::GRID_COL_WIDTH * zoom, &columns);
    let y = crate::dimension_offset(anchor.row, crate::GRID_ROW_HEIGHT * zoom, &rows);
    app.set_grid_scroll_x(-x);
    app.set_grid_scroll_y(-y);
    drop(sheet);
    project_current_without_reveal(app, state);
}

fn gesture_context_matches(state: &GuiState, gesture: &ObjectGesture) -> bool {
    *state.active_sheet_index.borrow() == gesture.sheet_index
        && state.open_operations.borrow().document_generation() == gesture.document_generation
        && state.object_context_generation.get() == gesture.context_generation
}

fn apply_gesture_geometry(object: &mut SheetObject, gesture: &ObjectGesture) {
    match gesture.mode {
        ObjectGestureMode::Move => object.anchor = gesture.preview_anchor,
        ObjectGestureMode::Resize => {
            object.width = gesture.preview_width;
            object.height = gesture.preview_height;
        }
        ObjectGestureMode::Bounds => {
            object.anchor = gesture.preview_anchor;
            object.width = gesture.preview_width;
            object.height = gesture.preview_height;
        }
        ObjectGestureMode::Rotate => {
            object.rotation_deg = gesture.preview_rotation;
        }
    }
}

fn gesture_changed(gesture: &ObjectGesture) -> bool {
    match gesture.mode {
        ObjectGestureMode::Move => gesture.preview_anchor != gesture.before_anchor,
        ObjectGestureMode::Resize => {
            (gesture.preview_width, gesture.preview_height)
                != (gesture.before_width, gesture.before_height)
        }
        ObjectGestureMode::Bounds => {
            gesture.preview_anchor != gesture.before_anchor
                || (gesture.preview_width, gesture.preview_height)
                    != (gesture.before_width, gesture.before_height)
        }
        ObjectGestureMode::Rotate => gesture.preview_rotation != gesture.before_rotation,
    }
}

pub(crate) fn preview_geometry(state: &GuiState) -> Option<(usize, CellRef, u32, u32, i16)> {
    let gesture = state.object_gesture.borrow();
    let gesture = gesture.as_ref()?;
    gesture_context_matches(state, gesture).then_some((
        gesture.index,
        gesture.preview_anchor,
        gesture.preview_width,
        gesture.preview_height,
        gesture.preview_rotation,
    ))
}

/// What the grid should do with its scroll position when a gesture preview
/// ends. Two positional booleans at the call site were unreadable, and the
/// pairing is what distinguishes a committed move from a cancelled one.
#[derive(Clone, Copy, PartialEq, Eq)]
struct GestureScroll {
    reveal_selection_on_cancel: bool,
    preserve_scroll_after_commit: bool,
}

impl GestureScroll {
    /// Keep the user's current scroll position through the commit.
    const KEEP_ON_COMMIT: Self = Self {
        reveal_selection_on_cancel: false,
        preserve_scroll_after_commit: true,
    };

    /// Put the selected cell back on screen when a preview is cancelled.
    const REVEAL_ON_CANCEL: Self = Self {
        reveal_selection_on_cancel: true,
        preserve_scroll_after_commit: false,
    };

    /// Neither: leave projection to the caller.
    const UNCHANGED: Self = Self {
        reveal_selection_on_cancel: false,
        preserve_scroll_after_commit: false,
    };
}

fn finish_gesture_state(
    app: &SheetsApp,
    state: &Rc<GuiState>,
    menu_service: &Arc<NativeMenuBar>,
    index: usize,
    mode: ObjectGestureMode,
    cancelled: bool,
    scroll: GestureScroll,
) {
    let gesture = state.object_gesture.borrow_mut().take();
    let Some(gesture) = gesture else { return };
    if gesture.index != index || gesture.mode != mode {
        *state.object_gesture.borrow_mut() = Some(gesture);
        return;
    }
    if !gesture_context_matches(state, &gesture) {
        app.set_object_state(0);
        project_current_without_reveal(app, state);
        return;
    }
    if cancelled {
        if scroll.reveal_selection_on_cancel {
            project_current(app, state);
        } else {
            project_current_without_reveal(app, state);
        }
        return;
    }

    if !gesture_changed(&gesture) {
        return;
    }
    let before = state.current.borrow().clone();
    let mut after = before.clone();
    let Some(object) = after.objects.get_mut(index) else {
        return;
    };
    apply_gesture_geometry(object, &gesture);
    *state.current.borrow_mut() = after.clone();
    push_history(
        &mut state.undo_stack.borrow_mut(),
        SheetTransaction::Snapshot {
            before: Box::new(before),
            after: Box::new(after),
        },
    );
    state.redo_stack.borrow_mut().clear();
    let scroll_x = app.get_grid_scroll_x();
    let scroll_y = app.get_grid_scroll_y();
    apply_sheet(app, state);
    if scroll.preserve_scroll_after_commit {
        app.set_grid_scroll_x(scroll_x);
        app.set_grid_scroll_y(scroll_y);
        project_current_without_reveal(app, state);
    }
    sync_menu_state(menu_service, app, state);
}

/// Cancel the current object preview before a context-changing action.
pub(crate) fn cancel_active_gesture(app: &SheetsApp, state: &GuiState) {
    let gesture = state.object_gesture.borrow_mut().take();
    if gesture.is_none() {
        return;
    }
    app.set_object_state(0);
    project_current_without_reveal(app, state);
}

fn handle_keyboard_action(
    app: &SheetsApp,
    state: &Rc<GuiState>,
    index: i32,
    action: i32,
    delta_col: i32,
    delta_row: i32,
    menu_service: &Arc<NativeMenuBar>,
) {
    let Ok(index) = usize::try_from(index) else {
        return;
    };
    match action {
        0 => {
            reveal_object(app, state, index);
            announce(app, state, object_selected_message(state, index));
        }
        1 | 2 => {
            let mode = if action == 1 {
                ObjectGestureMode::Move
            } else {
                ObjectGestureMode::Resize
            };
            let context_matches = state
                .object_gesture
                .borrow()
                .as_ref()
                .is_some_and(|gesture| gesture_context_matches(state, gesture));
            if !context_matches {
                cancel_active_gesture(app, state);
                return;
            }
            let changed = {
                let mut active = state.object_gesture.borrow_mut();
                let Some(gesture) = active.as_mut() else {
                    return;
                };
                if gesture.index != index || gesture.mode != mode {
                    return;
                }
                keyboard_step_object(
                    &mut gesture.preview_anchor,
                    &mut gesture.preview_width,
                    &mut gesture.preview_height,
                    mode,
                    delta_col,
                    delta_row,
                )
            };
            if changed {
                if mode == ObjectGestureMode::Move {
                    reveal_object(app, state, index);
                } else {
                    project_current_without_reveal(app, state);
                }
                let verb = if mode == ObjectGestureMode::Move {
                    "Moving"
                } else {
                    "Resizing"
                };
                let preview = state
                    .object_gesture
                    .borrow()
                    .as_ref()
                    .map(|gesture| {
                        format!(
                            "{}, {} by {} pixels",
                            gesture.preview_anchor.to_a1(),
                            gesture.preview_width,
                            gesture.preview_height
                        )
                    })
                    .unwrap_or_default();
                announce(
                    app,
                    state,
                    format!(
                        "{verb} {} to {preview}. Enter commits, Escape cancels.",
                        object_display_name(state, index)
                    ),
                );
            }
        }
        -4..=-1 => {
            let (mode, cancelled) = match action {
                -1 => (ObjectGestureMode::Move, false),
                -2 => (ObjectGestureMode::Resize, false),
                -3 => (ObjectGestureMode::Move, true),
                -4 => (ObjectGestureMode::Resize, true),
                _ => unreachable!(),
            };
            let name = object_display_name(state, index);
            finish_gesture_state(
                app,
                state,
                menu_service,
                index,
                mode,
                cancelled,
                GestureScroll::KEEP_ON_COMMIT,
            );
            // Report the geometry that was actually committed. Reading it before
            // `finish_gesture_state` announces the pre-move position, which told
            // the user "moved to D3" for an object that had moved to E3.
            let outcome = if cancelled {
                format!("{name} preview cancelled.")
            } else {
                let geometry = state
                    .current
                    .borrow()
                    .objects
                    .get(index)
                    .map(|object| {
                        (
                            object.anchor.to_a1(),
                            format!("{} by {} pixels", object.width, object.height),
                        )
                    })
                    .unwrap_or_default();
                match mode {
                    ObjectGestureMode::Move => {
                        format!("{name} moved to {}, {}.", geometry.0, geometry.1)
                    }
                    ObjectGestureMode::Resize => {
                        format!("{name} resized to {}.", geometry.1)
                    }
                    ObjectGestureMode::Bounds => {
                        format!("{name} bounds updated to {}, {}.", geometry.0, geometry.1)
                    }
                    ObjectGestureMode::Rotate => {
                        format!("{name} rotation updated.")
                    }
                }
            };
            announce(app, state, outcome);
        }
        _ => {}
    }
}

/// Name an object the way the accessibility tree does, so the status line,
/// announcement and inspector heading agree.
pub(crate) fn object_display_name_for(index: usize, object: &SheetObject) -> String {
    let kind = match object.kind {
        loom_sheets_core::SheetObjectKind::Image => "Image",
        loom_sheets_core::SheetObjectKind::Shape => "Shape",
    };
    let label = object.label.trim();
    if label.is_empty() {
        format!("{kind} {}", index + 1)
    } else {
        format!("{kind} {} \u{2014} {label}", index + 1)
    }
}

fn object_display_name(state: &GuiState, index: usize) -> String {
    state
        .current
        .borrow()
        .objects
        .get(index)
        .map(|object| object_display_name_for(index, object))
        .unwrap_or_else(|| format!("Object {}", index + 1))
}

/// Object actions have no visible chrome of their own, so every keyboard
/// transition reports its outcome in the status bar. A keyboard user must be
/// able to see what a move or resize did without a screen reader.
fn announce(app: &SheetsApp, state: &GuiState, message: String) {
    let _ = state;
    app.set_status_left(SharedString::from(message));
}

fn object_selected_message(state: &GuiState, index: usize) -> String {
    let name = object_display_name(state, index);
    let geometry = state
        .current
        .borrow()
        .objects
        .get(index)
        .map(|object| {
            format!(
                "Anchor {}, {} by {} pixels",
                object.anchor.to_a1(),
                object.width,
                object.height
            )
        })
        .unwrap_or_default();
    if geometry.is_empty() {
        format!("{name} selected.")
    } else {
        format!("{name} selected. {geometry}. M moves, R resizes, Escape returns to the grid.")
    }
}

fn begin_gesture(app: &SheetsApp, state: &Rc<GuiState>, index: i32, mode: ObjectGestureMode) {
    let Ok(index) = usize::try_from(index) else {
        return;
    };
    if state.object_gesture.borrow().is_some() {
        cancel_active_gesture(app, state);
    }
    let (before_anchor, before_width, before_height, before_rotation) = {
        let current = state.current.borrow();
        let Some(object) = current.objects.get(index) else {
            return;
        };
        (
            object.anchor,
            object.width,
            object.height,
            object.rotation_deg,
        )
    };
    app.set_selected_object(index as i32);
    app.global::<crate::SheetChartConfig>()
        .set_chart_selected(false);
    *state.object_gesture.borrow_mut() = Some(ObjectGesture {
        index,
        before_anchor,
        before_width,
        before_height,
        before_rotation,
        preview_anchor: before_anchor,
        preview_width: before_width,
        preview_height: before_height,
        preview_rotation: before_rotation,
        mode,
        sheet_index: *state.active_sheet_index.borrow(),
        document_generation: state.open_operations.borrow().document_generation(),
        context_generation: state.object_context_generation.get(),
    });
    project_current_without_reveal(app, state);
}

fn update_gesture(
    app: &SheetsApp,
    state: &Rc<GuiState>,
    index: i32,
    delta_x: f32,
    delta_y: f32,
    mode: ObjectGestureMode,
) {
    let Ok(index) = usize::try_from(index) else {
        return;
    };
    let context_matches = state
        .object_gesture
        .borrow()
        .as_ref()
        .is_some_and(|gesture| gesture_context_matches(state, gesture));
    if !context_matches {
        cancel_active_gesture(app, state);
        return;
    }
    let changed = {
        let current = state.current.borrow();
        let mut active = state.object_gesture.borrow_mut();
        let Some(gesture) = active.as_mut() else {
            return;
        };
        if gesture.index != index || gesture.mode != mode {
            return;
        }
        match mode {
            ObjectGestureMode::Move => {
                let anchor = anchor_after_drag(
                    &current,
                    gesture.before_anchor,
                    delta_x,
                    delta_y,
                    crate::grid_zoom(app),
                );
                if gesture.preview_anchor == anchor {
                    false
                } else {
                    gesture.preview_anchor = anchor;
                    true
                }
            }
            ObjectGestureMode::Resize | ObjectGestureMode::Bounds => {
                let dimensions = resized_dimensions_from_size(
                    gesture.before_width,
                    gesture.before_height,
                    delta_x,
                    delta_y,
                    crate::grid_zoom(app),
                );
                if (gesture.preview_width, gesture.preview_height) == dimensions {
                    false
                } else {
                    (gesture.preview_width, gesture.preview_height) = dimensions;
                    true
                }
            }
            ObjectGestureMode::Rotate => false,
        }
    };
    if changed {
        project_current_without_reveal(app, state);
    }
}

fn update_bounds_gesture(
    app: &SheetsApp,
    state: &Rc<GuiState>,
    index: i32,
    move_dx: f32,
    move_dy: f32,
    resize_dw: f32,
    resize_dh: f32,
) {
    let Ok(index) = usize::try_from(index) else {
        return;
    };
    let context_matches = state
        .object_gesture
        .borrow()
        .as_ref()
        .is_some_and(|gesture| gesture_context_matches(state, gesture));
    if !context_matches {
        cancel_active_gesture(app, state);
        return;
    }
    let changed = {
        let current = state.current.borrow();
        let mut active = state.object_gesture.borrow_mut();
        let Some(gesture) = active.as_mut() else {
            return;
        };
        if gesture.index != index || gesture.mode != ObjectGestureMode::Bounds {
            return;
        }
        let zoom = crate::grid_zoom(app);
        let anchor = anchor_after_drag(&current, gesture.before_anchor, move_dx, move_dy, zoom);
        let eff_dw = if move_dx != 0.0 {
            let start_x = crate::dimension_offset(
                gesture.before_anchor.col,
                crate::GRID_COL_WIDTH * zoom,
                &current
                    .col_widths
                    .iter()
                    .map(|(&c, &w)| (c, w * zoom))
                    .collect(),
            );
            let anchor_x = crate::dimension_offset(
                anchor.col,
                crate::GRID_COL_WIDTH * zoom,
                &current
                    .col_widths
                    .iter()
                    .map(|(&c, &w)| (c, w * zoom))
                    .collect(),
            );
            -(anchor_x - start_x)
        } else {
            resize_dw
        };
        let eff_dh = if move_dy != 0.0 {
            let start_y = crate::dimension_offset(
                gesture.before_anchor.row,
                crate::GRID_ROW_HEIGHT * zoom,
                &current
                    .row_heights
                    .iter()
                    .map(|(&r, &h)| (r, h * zoom))
                    .collect(),
            );
            let anchor_y = crate::dimension_offset(
                anchor.row,
                crate::GRID_ROW_HEIGHT * zoom,
                &current
                    .row_heights
                    .iter()
                    .map(|(&r, &h)| (r, h * zoom))
                    .collect(),
            );
            -(anchor_y - start_y)
        } else {
            resize_dh
        };
        let dims = resized_dimensions_from_size(
            gesture.before_width,
            gesture.before_height,
            eff_dw,
            eff_dh,
            zoom,
        );
        if gesture.preview_anchor == anchor
            && (gesture.preview_width, gesture.preview_height) == dims
        {
            false
        } else {
            gesture.preview_anchor = anchor;
            (gesture.preview_width, gesture.preview_height) = dims;
            true
        }
    };
    if changed {
        project_current_without_reveal(app, state);
    }
}

fn finish_gesture(
    app: &SheetsApp,
    state: &Rc<GuiState>,
    menu_service: &Arc<NativeMenuBar>,
    index: i32,
    mode: ObjectGestureMode,
    cancelled: bool,
) {
    let Ok(index) = usize::try_from(index) else {
        return;
    };
    finish_gesture_state(
        app,
        state,
        menu_service,
        index,
        mode,
        cancelled,
        if cancelled {
            GestureScroll::REVEAL_ON_CANCEL
        } else {
            GestureScroll::UNCHANGED
        },
    );
}

/// Connect object selection, move, and resize gestures to the undoable sheet
/// model. Live pointer motion is previewed without creating history entries;
/// the completed gesture becomes one snapshot transaction.
pub(crate) fn register_object_actions(
    app: &SheetsApp,
    state: &Rc<GuiState>,
    menu_service: &Arc<NativeMenuBar>,
) {
    {
        let state = state.clone();
        let app_ref = app.as_weak();
        let menu_service = menu_service.clone();
        app.global::<crate::SheetInspectorActions>()
            .on_set_object_field(move |field, value| {
                if let Some(app) = app_ref.upgrade() {
                    if crate::mutation_guard::refused(&app, &state) {
                        return false;
                    }
                    set_object_field(&app, &state, &menu_service, field, value.as_str())
                } else {
                    false
                }
            });
    }
    {
        let state = state.clone();
        let app_ref = app.as_weak();
        let menu_service = menu_service.clone();
        app.global::<crate::SheetInspectorActions>()
            .on_arrange_object(move |action_idx| {
                if let Some(app) = app_ref.upgrade() {
                    if crate::mutation_guard::refused(&app, &state) {
                        return;
                    }
                    arrange_selected_object(&app, &state, &menu_service, action_idx);
                }
            });
    }
    {
        let state = state.clone();
        let app_ref = app.as_weak();
        let menu_service = menu_service.clone();
        app.global::<crate::SheetInspectorActions>()
            .on_set_object_shape(move |idx| {
                let Some(app) = app_ref.upgrade() else {
                    return;
                };
                if crate::mutation_guard::refused(&app, &state) {
                    return;
                }
                let variant = loom_sheets_core::ShapeVariant::from_index(idx);
                update_selected_object_style(
                    &app,
                    &state,
                    &menu_service,
                    &format!("shape set to {}", variant.label()),
                    |obj| {
                        if obj.shape_variant == variant {
                            return false;
                        }
                        obj.shape_variant = variant;
                        true
                    },
                );
            });
    }
    {
        let state = state.clone();
        let app_ref = app.as_weak();
        let menu_service = menu_service.clone();
        app.global::<crate::SheetInspectorActions>()
            .on_set_object_rotation(move |raw| {
                let Some(app) = app_ref.upgrade() else {
                    return false;
                };
                if crate::mutation_guard::refused(&app, &state) {
                    return false;
                }
                let Ok(deg) = raw.trim().trim_end_matches('°').trim().parse::<i16>() else {
                    app.set_status_left("Rotation must be between -360 and 360 degrees.".into());
                    return false;
                };
                if !(-360..=360).contains(&deg) {
                    app.set_status_left("Rotation must be between -360 and 360 degrees.".into());
                    return false;
                }
                let clamped = deg;
                update_selected_object_style(
                    &app,
                    &state,
                    &menu_service,
                    &format!("rotated to {clamped}°"),
                    |obj| {
                        if obj.rotation_deg == clamped {
                            return false;
                        }
                        obj.rotation_deg = clamped;
                        true
                    },
                )
            });
    }
    {
        let state = state.clone();
        let app_ref = app.as_weak();
        let menu_service = menu_service.clone();
        app.global::<crate::SheetInspectorActions>()
            .on_set_object_stroke(move |raw| {
                let Some(app) = app_ref.upgrade() else {
                    return false;
                };
                if crate::mutation_guard::refused(&app, &state) {
                    return false;
                }
                let Ok(px) = raw.trim().trim_end_matches("px").trim().parse::<u8>() else {
                    app.set_status_left("Stroke width must be between 0 and 12 px.".into());
                    return false;
                };
                if px > 12 {
                    app.set_status_left("Stroke width must be between 0 and 12 px.".into());
                    return false;
                }
                let clamped = px;
                update_selected_object_style(
                    &app,
                    &state,
                    &menu_service,
                    &format!("stroke set to {clamped} px"),
                    |obj| {
                        if obj.stroke_width == clamped {
                            return false;
                        }
                        obj.stroke_width = clamped;
                        true
                    },
                )
            });
    }
    {
        let state = state.clone();
        let app_ref = app.as_weak();
        let menu_service = menu_service.clone();
        app.global::<crate::SheetInspectorActions>()
            .on_set_object_opacity(move |raw| {
                let Some(app) = app_ref.upgrade() else {
                    return false;
                };
                if crate::mutation_guard::refused(&app, &state) {
                    return false;
                }
                let Ok(pct) = raw.trim().trim_end_matches('%').trim().parse::<u8>() else {
                    app.set_status_left("Opacity must be between 0 and 100%.".into());
                    return false;
                };
                if pct > 100 {
                    app.set_status_left("Opacity must be between 0 and 100%.".into());
                    return false;
                }
                let clamped = pct;
                update_selected_object_style(
                    &app,
                    &state,
                    &menu_service,
                    &format!("opacity set to {clamped}%"),
                    |obj| {
                        if obj.opacity == clamped {
                            return false;
                        }
                        obj.opacity = clamped;
                        true
                    },
                )
            });
    }
    {
        // Leaving object navigation: show the selected cell the address box names.
        let state = state.clone();
        let app_ref = app.as_weak();
        app.on_reveal_selected_requested(move || {
            if let Some(app) = app_ref.upgrade() {
                project_current(&app, &state);
            }
        });
    }
    {
        let state = state.clone();
        let app_ref = app.as_weak();
        let menu_service = menu_service.clone();
        app.on_object_keyboard_action(move |index, action, delta_col, delta_row| {
            if let Some(app) = app_ref.upgrade() {
                // -1 and -2 commit a move or resize; the other actions only select or preview.
                if matches!(action, -1 | -2)
                    && crate::mutation_guard::refused_ending_gesture(&app, &state)
                {
                    return;
                }
                handle_keyboard_action(
                    &app,
                    &state,
                    index,
                    action,
                    delta_col,
                    delta_row,
                    &menu_service,
                );
            }
        });
    }
    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.on_object_move_started(move |index| {
            if let Some(app) = app_ref.upgrade() {
                if crate::mutation_guard::refused(&app, &state) {
                    return;
                }
                begin_gesture(&app, &state, index, ObjectGestureMode::Move);
            }
        });
    }
    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.on_object_moved(move |index, delta_x, delta_y| {
            if let Some(app) = app_ref.upgrade() {
                update_gesture(
                    &app,
                    &state,
                    index,
                    delta_x,
                    delta_y,
                    ObjectGestureMode::Move,
                );
            }
        });
    }
    {
        let state = state.clone();
        let app_ref = app.as_weak();
        let menu_service = menu_service.clone();
        app.on_object_move_ended(move |index| {
            if let Some(app) = app_ref.upgrade() {
                if crate::mutation_guard::refused_ending_gesture(&app, &state) {
                    return;
                }
                finish_gesture(
                    &app,
                    &state,
                    &menu_service,
                    index,
                    ObjectGestureMode::Move,
                    false,
                );
            }
        });
    }
    {
        let state = state.clone();
        let app_ref = app.as_weak();
        let menu_service = menu_service.clone();
        app.on_object_move_cancelled(move |index| {
            if let Some(app) = app_ref.upgrade() {
                finish_gesture(
                    &app,
                    &state,
                    &menu_service,
                    index,
                    ObjectGestureMode::Move,
                    true,
                );
            }
        });
    }
    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.on_object_resize_started(move |index| {
            if let Some(app) = app_ref.upgrade() {
                if crate::mutation_guard::refused(&app, &state) {
                    return;
                }
                begin_gesture(&app, &state, index, ObjectGestureMode::Resize);
            }
        });
    }
    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.on_object_resized(move |index, delta_x, delta_y| {
            if let Some(app) = app_ref.upgrade() {
                update_gesture(
                    &app,
                    &state,
                    index,
                    delta_x,
                    delta_y,
                    ObjectGestureMode::Resize,
                );
            }
        });
    }
    {
        let state = state.clone();
        let app_ref = app.as_weak();
        let menu_service = menu_service.clone();
        app.on_object_resize_ended(move |index| {
            if let Some(app) = app_ref.upgrade() {
                if crate::mutation_guard::refused_ending_gesture(&app, &state) {
                    return;
                }
                finish_gesture(
                    &app,
                    &state,
                    &menu_service,
                    index,
                    ObjectGestureMode::Resize,
                    false,
                );
            }
        });
    }
    {
        let state = state.clone();
        let app_ref = app.as_weak();
        let menu_service = menu_service.clone();
        app.on_object_resize_cancelled(move |index| {
            if let Some(app) = app_ref.upgrade() {
                finish_gesture(
                    &app,
                    &state,
                    &menu_service,
                    index,
                    ObjectGestureMode::Resize,
                    true,
                );
            }
        });
    }
    {
        let bridge = app.global::<crate::SheetObjectHandleBridge>();
        {
            let state = state.clone();
            let app_ref = app.as_weak();
            bridge.on_bounds_drag_started(move |index| {
                if let Some(app) = app_ref.upgrade() {
                    if !crate::mutation_guard::refused(&app, &state) {
                        begin_gesture(&app, &state, index, ObjectGestureMode::Bounds);
                    }
                }
            });
        }
        {
            let state = state.clone();
            let app_ref = app.as_weak();
            bridge.on_bounds_drag_moved(move |index, dx, dy, dw, dh| {
                if let Some(app) = app_ref.upgrade() {
                    update_bounds_gesture(&app, &state, index, dx, dy, dw, dh);
                }
            });
        }
        {
            let state = state.clone();
            let app_ref = app.as_weak();
            let menu_service = menu_service.clone();
            bridge.on_bounds_drag_ended(move |index| {
                if let Some(app) = app_ref.upgrade() {
                    if !crate::mutation_guard::refused_ending_gesture(&app, &state) {
                        finish_gesture(
                            &app,
                            &state,
                            &menu_service,
                            index,
                            ObjectGestureMode::Bounds,
                            false,
                        );
                    }
                }
            });
        }
        {
            let state = state.clone();
            let app_ref = app.as_weak();
            let menu_service = menu_service.clone();
            bridge.on_bounds_drag_cancelled(move |index| {
                if let Some(app) = app_ref.upgrade() {
                    finish_gesture(
                        &app,
                        &state,
                        &menu_service,
                        index,
                        ObjectGestureMode::Bounds,
                        true,
                    );
                }
            });
        }
        {
            let state = state.clone();
            let app_ref = app.as_weak();
            bridge.on_rotation_started(move |index| {
                if let Some(app) = app_ref.upgrade() {
                    if !crate::mutation_guard::refused(&app, &state) {
                        begin_gesture(&app, &state, index, ObjectGestureMode::Rotate);
                    }
                }
            });
        }
        {
            let state = state.clone();
            let app_ref = app.as_weak();
            bridge.on_rotation_moved(move |index, dx| {
                let Some(app) = app_ref.upgrade() else {
                    return;
                };
                if crate::mutation_guard::refused(&app, &state) {
                    return;
                }
                let Ok(index) = usize::try_from(index) else {
                    return;
                };
                let context_matches = state
                    .object_gesture
                    .borrow()
                    .as_ref()
                    .is_some_and(|gesture| gesture_context_matches(&state, gesture));
                if !context_matches {
                    cancel_active_gesture(&app, &state);
                    return;
                }
                let changed = {
                    let mut active = state.object_gesture.borrow_mut();
                    let Some(gesture) = active.as_mut() else {
                        return;
                    };
                    if gesture.index != index || gesture.mode != ObjectGestureMode::Rotate {
                        return;
                    }
                    let next = (i32::from(gesture.before_rotation) + dx.round() as i32)
                        .clamp(-360, 360) as i16;
                    if gesture.preview_rotation == next {
                        false
                    } else {
                        gesture.preview_rotation = next;
                        true
                    }
                };
                if changed {
                    project_current_without_reveal(&app, &state);
                }
            });
        }
        {
            let state = state.clone();
            let app_ref = app.as_weak();
            let menu_service = menu_service.clone();
            bridge.on_rotation_ended(move |index| {
                if let Some(app) = app_ref.upgrade() {
                    let cancelled = crate::mutation_guard::refused_ending_gesture(&app, &state);
                    finish_gesture(
                        &app,
                        &state,
                        &menu_service,
                        index,
                        ObjectGestureMode::Rotate,
                        cancelled,
                    );
                }
            });
        }
        {
            let state = state.clone();
            let app_ref = app.as_weak();
            let menu_service = menu_service.clone();
            bridge.on_rotation_cancelled(move |index| {
                if let Some(app) = app_ref.upgrade() {
                    finish_gesture(
                        &app,
                        &state,
                        &menu_service,
                        index,
                        ObjectGestureMode::Rotate,
                        true,
                    );
                }
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::*;
    use super::{
        anchor_after_drag, keyboard_step_object, parse_object_column, parse_object_geometry_field,
        parse_object_pixels, parse_object_row, resized_dimensions_from_size, ObjectGeometryField,
        ObjectGestureMode,
    };
    use loom_sheets_core::SheetObject;

    #[test]
    fn object_drag_uses_custom_dimension_geometry_and_clamps() {
        let mut sheet = Sheet::new("Objects");
        sheet.set_str("H20", "extent");
        sheet.set_col_width(2, 120.0);
        sheet.set_row_height(1, 40.0);
        let start = CellRef { row: 1, col: 2 };

        let moved = anchor_after_drag(&sheet, start, 120.0, -100.0, 1.0);

        assert_eq!(moved, CellRef { row: 0, col: 3 });
    }

    #[test]
    fn object_resize_scales_pointer_delta_and_enforces_minimums() {
        assert_eq!(
            resized_dimensions_from_size(240, 100, 100.0, -200.0, 2.0),
            (290, 48)
        );
    }

    #[test]
    fn object_geometry_fields_accept_only_their_documented_units() {
        assert_eq!(parse_object_column("a"), Ok(0));
        assert_eq!(parse_object_column(" D "), Ok(3));
        assert_eq!(parse_object_column("AA"), Ok(26));
        for invalid in ["", "1", "A1", "D3", "XFE"] {
            assert!(
                parse_object_column(invalid).is_err(),
                "{invalid:?} is not a bare column"
            );
        }

        assert_eq!(parse_object_row("1"), Ok(0));
        assert_eq!(parse_object_row(" 1048576 "), Ok(1_048_575));
        for invalid in ["", "0", "abc", "A3", "1048577"] {
            assert!(
                parse_object_row(invalid).is_err(),
                "{invalid:?} is not a bare row"
            );
        }

        assert_eq!(parse_object_pixels("80", "Width", 80), Ok(80));
        assert_eq!(parse_object_pixels("240 px", "Width", 80), Ok(240));
        assert_eq!(parse_object_pixels("240PX", "Width", 80), Ok(240));
        assert_eq!(parse_object_pixels("4096", "Height", 48), Ok(4096));
        for invalid in ["79", "4097", "240.5", "12cm", "", "-1"] {
            assert!(
                parse_object_pixels(invalid, "Width", 80).is_err(),
                "{invalid:?} is not a supported pixel size"
            );
        }

        assert_eq!(
            parse_object_geometry_field(0, "E"),
            Ok(ObjectGeometryField::Column(4))
        );
        assert_eq!(
            parse_object_geometry_field(3, "121 px"),
            Ok(ObjectGeometryField::Height(121))
        );
        assert!(parse_object_geometry_field(9, "1").is_err());
    }

    #[test]
    fn keyboard_object_steps_move_by_cells_and_resize_in_document_pixels() {
        let mut object = SheetObject::shape(CellRef { row: 2, col: 3 }, "Callout");

        assert!(keyboard_step_object(
            &mut object.anchor,
            &mut object.width,
            &mut object.height,
            ObjectGestureMode::Move,
            1,
            -1
        ));
        assert_eq!(object.anchor, CellRef { row: 1, col: 4 });
        assert!(keyboard_step_object(
            &mut object.anchor,
            &mut object.width,
            &mut object.height,
            ObjectGestureMode::Resize,
            1,
            -1
        ));
        assert_eq!((object.width, object.height), (250, 102));
        assert!(keyboard_step_object(
            &mut object.anchor,
            &mut object.width,
            &mut object.height,
            ObjectGestureMode::Move,
            -1,
            1
        ));
        assert_eq!(object.anchor, CellRef { row: 2, col: 3 });
    }
}
