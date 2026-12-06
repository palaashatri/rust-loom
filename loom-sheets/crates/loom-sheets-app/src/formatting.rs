//! Cell and range formatting operations with full undo/redo transaction recording.

use loom_sheets_core::style::{BorderPreset, CellBorders, FillColor};
use loom_sheets_core::{CellRange, NumberFormat, Sheet};

use crate::{commit_transaction, SheetTransaction};

/// Default font size in px when stepping from theme-following text.
const DEFAULT_FONT_SIZE: u8 = 14;
/// Default font size in points (`pt`) matching `DEFAULT_FONT_SIZE`.
pub(crate) const DEFAULT_FONT_PT: u8 = 11;
/// Font size step and bounds in points (`pt`).
const FONT_STEP_PT: i32 = 1;
pub(crate) const FONT_MIN_PT: u8 = 8;
pub(crate) const FONT_MAX_PT: u8 = 72;

/// Convert typographic points (`pt`) to logical pixels (`px`) at 96 DPI.
pub(crate) fn pt_to_px(pt: u8) -> u8 {
    if pt == DEFAULT_FONT_PT {
        return DEFAULT_FONT_SIZE;
    }
    ((f32::from(pt) * 4.0 / 3.0).round().clamp(8.0, 96.0)) as u8
}

/// Convert logical pixels (`px`) to whole typographic points (`pt`).
pub(crate) fn px_to_pt(px: u8) -> u8 {
    if px == DEFAULT_FONT_SIZE {
        return DEFAULT_FONT_PT;
    }
    ((f32::from(px) * 0.75).round().clamp(6.0, 72.0)) as u8
}

/// Toggle bold on the given range. If all cells are bold, clears bold; otherwise sets bold.
pub(crate) fn toggle_selection_bold(
    sheet: &mut Sheet,
    undo_stack: &mut Vec<SheetTransaction>,
    redo_stack: &mut Vec<SheetTransaction>,
    range: CellRange,
) -> bool {
    let cells = range.cells();
    if cells.is_empty() {
        return false;
    }
    let all_bold = cells.iter().all(|&c| sheet.cell_style(c).bold);
    let target = !all_bold;

    let mut before = Vec::with_capacity(cells.len());
    let mut after = Vec::with_capacity(cells.len());
    for &cell in &cells {
        let prev = sheet.cell_style(cell);
        before.push((cell, prev.clone()));
        let mut next = prev;
        next.bold = target;
        after.push((cell, next));
    }
    let tx = SheetTransaction::Style { before, after };
    commit_transaction(sheet, undo_stack, redo_stack, tx)
}

/// Toggle italic on the given range. If all cells are italic, clears italic; otherwise sets italic.
pub(crate) fn toggle_selection_italic(
    sheet: &mut Sheet,
    undo_stack: &mut Vec<SheetTransaction>,
    redo_stack: &mut Vec<SheetTransaction>,
    range: CellRange,
) -> bool {
    let cells = range.cells();
    if cells.is_empty() {
        return false;
    }
    let all_italic = cells.iter().all(|&c| sheet.cell_style(c).italic);
    let target = !all_italic;

    let mut before = Vec::with_capacity(cells.len());
    let mut after = Vec::with_capacity(cells.len());
    for &cell in &cells {
        let prev = sheet.cell_style(cell);
        before.push((cell, prev.clone()));
        let mut next = prev;
        next.italic = target;
        after.push((cell, next));
    }
    let tx = SheetTransaction::Style { before, after };
    commit_transaction(sheet, undo_stack, redo_stack, tx)
}

/// Toggle underline on the given range. If all cells are underlined, clears underline; otherwise sets underline.
pub(crate) fn toggle_selection_underline(
    sheet: &mut Sheet,
    undo_stack: &mut Vec<SheetTransaction>,
    redo_stack: &mut Vec<SheetTransaction>,
    range: CellRange,
) -> bool {
    let cells = range.cells();
    if cells.is_empty() {
        return false;
    }
    let all_underline = cells.iter().all(|&c| sheet.cell_style(c).underline);
    let target = !all_underline;

    let mut before = Vec::with_capacity(cells.len());
    let mut after = Vec::with_capacity(cells.len());
    for &cell in &cells {
        let prev = sheet.cell_style(cell);
        before.push((cell, prev.clone()));
        let mut next = prev;
        next.underline = target;
        after.push((cell, next));
    }
    let tx = SheetTransaction::Style { before, after };
    commit_transaction(sheet, undo_stack, redo_stack, tx)
}

/// Set the number format (General, Currency, Percentage, Number) across the selection.
pub(crate) fn set_selection_number_format(
    sheet: &mut Sheet,
    undo_stack: &mut Vec<SheetTransaction>,
    redo_stack: &mut Vec<SheetTransaction>,
    range: CellRange,
    format: NumberFormat,
) -> bool {
    let cells = range.cells();
    if cells.is_empty() {
        return false;
    }
    let mut before = Vec::with_capacity(cells.len());
    let mut after = Vec::with_capacity(cells.len());
    let mut any_change = false;
    for &cell in &cells {
        let prev = sheet.cell_style(cell);
        if prev.number_format != format {
            any_change = true;
        }
        before.push((cell, prev.clone()));
        let mut next = prev;
        next.number_format = format;
        after.push((cell, next));
    }
    if !any_change {
        return false;
    }
    let tx = SheetTransaction::Style { before, after };
    commit_transaction(sheet, undo_stack, redo_stack, tx)
}

/// Adjust decimal places count across the selection by delta (+1 or -1).
fn set_selection_decimal_places_with(
    sheet: &mut Sheet,
    undo_stack: &mut Vec<SheetTransaction>,
    redo_stack: &mut Vec<SheetTransaction>,
    range: CellRange,
    target: impl Fn(u8) -> u8,
) -> bool {
    let cells = range.cells();
    if cells.is_empty() {
        return false;
    }
    let mut before = Vec::with_capacity(cells.len());
    let mut after = Vec::with_capacity(cells.len());
    let mut any_change = false;
    for &cell in &cells {
        let prev = sheet.cell_style(cell);
        let new_decimals = target(prev.decimal_places.unwrap_or(2)).min(10);
        if prev.decimal_places != Some(new_decimals) {
            any_change = true;
        }
        before.push((cell, prev.clone()));
        let mut next = prev;
        next.decimal_places = Some(new_decimals);
        after.push((cell, next));
    }
    if !any_change {
        return false;
    }
    let tx = SheetTransaction::Style { before, after };
    commit_transaction(sheet, undo_stack, redo_stack, tx)
}

pub(crate) fn set_selection_decimal_places(
    sheet: &mut Sheet,
    undo_stack: &mut Vec<SheetTransaction>,
    redo_stack: &mut Vec<SheetTransaction>,
    range: CellRange,
    delta: i32,
) -> bool {
    set_selection_decimal_places_with(sheet, undo_stack, redo_stack, range, |current| {
        (i32::from(current) + delta).clamp(0, 10) as u8
    })
}

/// Set every selected cell to the same exact decimal-place count. Used by the
/// typed inspector field; the +/- controls keep their per-cell stepping.
pub(crate) fn set_selection_decimal_places_exact(
    sheet: &mut Sheet,
    undo_stack: &mut Vec<SheetTransaction>,
    redo_stack: &mut Vec<SheetTransaction>,
    range: CellRange,
    decimals: u8,
) -> bool {
    set_selection_decimal_places_with(sheet, undo_stack, redo_stack, range, |_| decimals)
}

/// Toggle strikethrough on the given range.
pub(crate) fn toggle_selection_strikethrough(
    sheet: &mut Sheet,
    undo_stack: &mut Vec<SheetTransaction>,
    redo_stack: &mut Vec<SheetTransaction>,
    range: CellRange,
) -> bool {
    let cells = range.cells();
    if cells.is_empty() {
        return false;
    }
    let all_strike = cells.iter().all(|&c| sheet.cell_style(c).strikethrough);
    let target = !all_strike;

    let mut before = Vec::with_capacity(cells.len());
    let mut after = Vec::with_capacity(cells.len());
    for &cell in &cells {
        let prev = sheet.cell_style(cell);
        before.push((cell, prev.clone()));
        let mut next = prev;
        next.strikethrough = target;
        after.push((cell, next));
    }
    let tx = SheetTransaction::Style { before, after };
    commit_transaction(sheet, undo_stack, redo_stack, tx)
}

/// Toggle all-edges borders on the given range.
pub(crate) fn toggle_selection_borders(
    sheet: &mut Sheet,
    undo_stack: &mut Vec<SheetTransaction>,
    redo_stack: &mut Vec<SheetTransaction>,
    range: CellRange,
) -> bool {
    let cells = range.cells();
    if cells.is_empty() {
        return false;
    }
    let all_bordered = cells.iter().all(|&c| sheet.cell_style(c).borders.all());
    let target = if all_bordered {
        CellBorders::NONE
    } else {
        CellBorders::ALL
    };

    let mut before = Vec::with_capacity(cells.len());
    let mut after = Vec::with_capacity(cells.len());
    for &cell in &cells {
        let prev = sheet.cell_style(cell);
        before.push((cell, prev.clone()));
        let mut next = prev;
        next.borders = target;
        after.push((cell, next));
    }
    let tx = SheetTransaction::Style { before, after };
    commit_transaction(sheet, undo_stack, redo_stack, tx)
}

/// Apply a border preset (`all`, `outer`, `top`, `bottom`, `left`, `right`, `none`) with undo/redo.
pub(crate) fn apply_selection_border_preset(
    sheet: &mut Sheet,
    undo_stack: &mut Vec<SheetTransaction>,
    redo_stack: &mut Vec<SheetTransaction>,
    range: CellRange,
    preset: BorderPreset,
) -> bool {
    let cells = range.cells();
    if cells.is_empty() {
        return false;
    }
    let before: Vec<_> = cells.iter().map(|&c| (c, sheet.cell_style(c))).collect();
    if !sheet.apply_border_preset(range, preset) {
        return false;
    }
    let after: Vec<_> = cells.iter().map(|&c| (c, sheet.cell_style(c))).collect();
    let tx = SheetTransaction::Style { before, after };
    crate::push_history(undo_stack, tx);
    redo_stack.clear();
    true
}

/// Cycle the fill swatch on the given range through the palette to none.
pub(crate) fn cycle_selection_fill(
    sheet: &mut Sheet,
    undo_stack: &mut Vec<SheetTransaction>,
    redo_stack: &mut Vec<SheetTransaction>,
    range: CellRange,
) -> bool {
    let cells = range.cells();
    if cells.is_empty() {
        return false;
    }
    let first = sheet.cell_style(cells[0]).fill;
    let target = if cells.iter().all(|&c| sheet.cell_style(c).fill == first) {
        first.cycle()
    } else {
        first
    };

    let mut before = Vec::with_capacity(cells.len());
    let mut after = Vec::with_capacity(cells.len());
    for &cell in &cells {
        let prev = sheet.cell_style(cell);
        before.push((cell, prev.clone()));
        let mut next = prev;
        next.fill = target;
        after.push((cell, next));
    }
    let tx = SheetTransaction::Style { before, after };
    commit_transaction(sheet, undo_stack, redo_stack, tx)
}

/// Set the fill swatch on the given range (inspector swatches).
pub(crate) fn set_selection_fill(
    sheet: &mut Sheet,
    undo_stack: &mut Vec<SheetTransaction>,
    redo_stack: &mut Vec<SheetTransaction>,
    range: CellRange,
    fill: FillColor,
) -> bool {
    let cells = range.cells();
    if cells.is_empty() {
        return false;
    }
    let mut before = Vec::with_capacity(cells.len());
    let mut after = Vec::with_capacity(cells.len());
    let mut any_change = false;
    for &cell in &cells {
        let prev = sheet.cell_style(cell);
        if prev.fill != fill {
            any_change = true;
        }
        before.push((cell, prev.clone()));
        let mut next = prev;
        next.fill = fill;
        after.push((cell, next));
    }
    if !any_change {
        return false;
    }
    let tx = SheetTransaction::Style { before, after };
    commit_transaction(sheet, undo_stack, redo_stack, tx)
}

/// Step the font size across the selection by `delta` points (`pt`) from the theme size.
pub(crate) fn adjust_selection_font_size(
    sheet: &mut Sheet,
    undo_stack: &mut Vec<SheetTransaction>,
    redo_stack: &mut Vec<SheetTransaction>,
    range: CellRange,
    delta: i32,
) -> bool {
    let cells = range.cells();
    if cells.is_empty() {
        return false;
    }
    let mut before = Vec::with_capacity(cells.len());
    let mut after = Vec::with_capacity(cells.len());
    let mut any_change = false;
    for &cell in &cells {
        let prev = sheet.cell_style(cell);
        let current_pt = effective_font_pt(&prev) as i32;
        let stepped_pt = if delta == 0 {
            DEFAULT_FONT_PT
        } else if (delta < 0 && current_pt <= i32::from(FONT_MIN_PT))
            || (delta > 0 && current_pt >= i32::from(FONT_MAX_PT))
        {
            continue;
        } else {
            (current_pt + delta * FONT_STEP_PT)
                .clamp(i32::from(FONT_MIN_PT), i32::from(FONT_MAX_PT)) as u8
        };
        let new_size = if stepped_pt == DEFAULT_FONT_PT && prev.font_size.is_some() {
            // Stepping back onto the theme size clears the override so the
            // cell follows future theme changes again.
            None
        } else if stepped_pt == DEFAULT_FONT_PT && prev.font_size.is_none() {
            None
        } else {
            Some(pt_to_px(stepped_pt))
        };
        if prev.font_size != new_size {
            any_change = true;
        }
        before.push((cell, prev.clone()));
        let mut next = prev;
        next.font_size = new_size;
        after.push((cell, next));
    }
    if !any_change {
        return false;
    }
    let tx = SheetTransaction::Style { before, after };
    commit_transaction(sheet, undo_stack, redo_stack, tx)
}

/// Set an exact font size in points (`pt`) across the selection. The default 11 pt
/// size clears per-cell overrides so those cells keep following theme changes.
pub(crate) fn set_selection_font_size(
    sheet: &mut Sheet,
    undo_stack: &mut Vec<SheetTransaction>,
    redo_stack: &mut Vec<SheetTransaction>,
    range: CellRange,
    size_pt: u8,
) -> bool {
    let cells = range.cells();
    if cells.is_empty() {
        return false;
    }
    let target = if size_pt == DEFAULT_FONT_PT {
        None
    } else {
        Some(pt_to_px(size_pt.clamp(FONT_MIN_PT, FONT_MAX_PT)))
    };
    let mut before = Vec::with_capacity(cells.len());
    let mut after = Vec::with_capacity(cells.len());
    let mut any_change = false;
    for cell in cells {
        let previous = sheet.cell_style(cell);
        any_change |= previous.font_size != target;
        before.push((cell, previous.clone()));
        let mut next = previous;
        next.font_size = target;
        after.push((cell, next));
    }
    if !any_change {
        return false;
    }
    commit_transaction(
        sheet,
        undo_stack,
        redo_stack,
        SheetTransaction::Style { before, after },
    )
}

/// Set the font family across the selection (`"Inter"` or empty clears the override).
pub(crate) fn set_selection_font_family(
    sheet: &mut Sheet,
    undo_stack: &mut Vec<SheetTransaction>,
    redo_stack: &mut Vec<SheetTransaction>,
    range: CellRange,
    family: &str,
) -> bool {
    let cells = range.cells();
    if cells.is_empty() {
        return false;
    }
    let trimmed = family.trim();
    let target = if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("Inter") {
        None
    } else {
        Some(trimmed.to_string())
    };
    let mut before = Vec::with_capacity(cells.len());
    let mut after = Vec::with_capacity(cells.len());
    let mut any_change = false;
    for cell in cells {
        let previous = sheet.cell_style(cell);
        any_change |= previous.font_family != target;
        before.push((cell, previous.clone()));
        let mut next = previous;
        next.font_family = target.clone();
        after.push((cell, next));
    }
    if !any_change {
        return false;
    }
    commit_transaction(
        sheet,
        undo_stack,
        redo_stack,
        SheetTransaction::Style { before, after },
    )
}

/// Resolve the effective font size in px for display.
pub(crate) fn effective_font_size(style: &loom_sheets_core::style::CellStyle) -> u8 {
    style.font_size.unwrap_or(DEFAULT_FONT_SIZE)
}

/// Resolve the effective font size in typographic points (`pt`) for the inspector.
pub(crate) fn effective_font_pt(style: &loom_sheets_core::style::CellStyle) -> u8 {
    style.font_size.map(px_to_pt).unwrap_or(DEFAULT_FONT_PT)
}

/// Resolve the effective font family name for display and the Font Family picker.
pub(crate) fn effective_font_family(style: &loom_sheets_core::style::CellStyle) -> &str {
    style.font_family.as_deref().unwrap_or("Inter")
}
