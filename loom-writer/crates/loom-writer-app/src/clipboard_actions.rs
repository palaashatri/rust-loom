//! Multi-format clipboard actions for Writer (W2 interop).

use loom_clipboard::{
    html_to_table_with_report, read_clipboard, tsv_to_table, write_clipboard, ClipboardData,
};
use loom_objects::Table;
use slint::ComponentHandle;
use std::rc::Rc;

use crate::{apply_with_history, GuiState, HistoryKind, WriterApp};

mod hyperlink_html;
mod paste_policy;

pub(crate) fn wire(app: &WriterApp, state: &Rc<GuiState>) {
    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.on_copy(move || {
            if let Some(app) = app_ref.upgrade() {
                copy_action(&app, &state);
            }
        });
    }
    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.on_cut(move || {
            if let Some(app) = app_ref.upgrade() {
                cut_action(&app, &state);
            }
        });
    }
    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.on_paste(move || {
            if let Some(app) = app_ref.upgrade() {
                paste_action(&app, &state);
            }
        });
    }
}

pub(crate) fn copy_action(app: &WriterApp, state: &GuiState) {
    copy_action_with(app, state, write_clipboard);
}

fn copy_action_with<E>(
    app: &WriterApp,
    state: &GuiState,
    mut write: impl FnMut(&ClipboardData) -> Result<(), E>,
) where
    E: std::fmt::Display,
{
    let doc = state.current.borrow();
    let selection = doc.selection();

    // A noncollapsed editor selection is explicit text intent, even when its
    // focus is still inside the table that previously held a cell range.
    if selection.anchor != selection.focus {
        let text = doc.selected_text();
        if !text.is_empty() {
            let clip = text_clipboard_data(text, hyperlink_html::selection_html(&doc));
            write_copy_clipboard(app, &clip, "Copied text".into(), &mut write);
            return;
        }
    }

    // 0. If a table cell selection range is active:
    if let Some(range) = crate::table_actions::get_table_cell_selection_range() {
        if let Some((clip, num_rows, num_cols, _)) = table_range_clipboard_data(&doc, range) {
            write_copy_clipboard(
                app,
                &clip,
                with_rich_note(format!("Copied table cells ({num_rows}x{num_cols})")).into(),
                &mut write,
            );
            return;
        }
    }

    // A caret inside a table copies nothing: the whole table is copied only
    // when a cell range or the table is selected (handled above).

    // Regular text copy
    let text = doc.selected_text();
    if !text.is_empty() {
        let clip = text_clipboard_data(text, hyperlink_html::selection_html(&doc));
        write_copy_clipboard(app, &clip, "Copied text".into(), &mut write);
    } else {
        app.set_status_left("Nothing selected".into());
    }
}

fn write_copy_clipboard<E>(
    app: &WriterApp,
    data: &ClipboardData,
    success: slint::SharedString,
    mut write: impl FnMut(&ClipboardData) -> Result<(), E>,
) where
    E: std::fmt::Display,
{
    match write(data) {
        Ok(()) => app.set_status_left(success),
        Err(error) => app.set_status_left(format!("Copy failed: {error}").into()),
    }
}

fn text_clipboard_data(text: String, html: Option<String>) -> ClipboardData {
    ClipboardData {
        plain_text: Some(text.clone()),
        html,
        tsv: if text.contains('\t') {
            Some(text)
        } else {
            None
        },
        ..Default::default()
    }
}

/// Appends the plain-text-only warning on systems without rich clipboard formats.
fn with_rich_note(status: String) -> String {
    match loom_clipboard::rich_format_note() {
        Some(note) => format!("{status} - {note}"),
        None => status,
    }
}

fn table_range_clipboard_data(
    document: &loom_writer_core::WriterDocument,
    range: crate::table_actions::TableCellRange,
) -> Option<(ClipboardData, usize, usize, usize)> {
    let source = document.loom_table_from_block(range.block_id)?;
    let min_row = range.start_row.min(range.end_row);
    let max_row = range.start_row.max(range.end_row);
    let min_col = range.start_col.min(range.end_col);
    let max_col = range.start_col.max(range.end_col);
    if max_row >= source.row_count() || max_col >= source.col_count() {
        return None;
    }
    let row_count = max_row.checked_sub(min_row)?.checked_add(1)?;
    let col_count = max_col.checked_sub(min_col)?.checked_add(1)?;
    let mut sub_table = Table::new(row_count, col_count);
    for row in 0..row_count {
        for col in 0..col_count {
            // The copied cells keep their own bold and italic runs.
            let runs = source
                .cell(min_row + row, min_col + col)?
                .content
                .runs
                .clone();
            sub_table.set_cell_rich_text(row, col, runs);
        }
    }

    let block_index = document
        .blocks
        .iter()
        .position(|block| block.id == range.block_id)?;
    let cell_start = document
        .table_cell_ranges(range.block_id)?
        .get(min_row)?
        .get(min_col)?
        .0;
    let block_start = document
        .blocks
        .iter()
        .take(block_index)
        .map(|block| block.text.len_bytes() + 1)
        .sum::<usize>();

    Some((
        ClipboardData::from_table(&sub_table),
        row_count,
        col_count,
        block_start + cell_start,
    ))
}

pub(crate) fn cut_action(app: &WriterApp, state: &GuiState) {
    let current = state.current.borrow();
    let selection = current.selection();
    if selection.is_collapsed() {
        if let Some(range) = crate::table_actions::get_table_cell_selection_range() {
            if !current
                .table_cell_at_offset(selection.anchor)
                .is_some_and(|cell| cell.block_id == range.block_id)
            {
                drop(current);
                app.set_status_left("Cut failed: selected table range is unavailable".into());
                return;
            }
            let Some((clipboard_data, num_rows, num_cols, top_left_offset)) =
                table_range_clipboard_data(&current, range)
            else {
                drop(current);
                app.set_status_left("Cut failed: selected table range is unavailable".into());
                return;
            };

            let before = current.clone();
            let mut next = before.clone();
            let min_row = range.start_row.min(range.end_row);
            let max_row = range.start_row.max(range.end_row);
            let min_col = range.start_col.min(range.end_col);
            let max_col = range.start_col.max(range.end_col);
            let Some(mut table) = next.loom_table_from_block(range.block_id) else {
                drop(current);
                app.set_status_left("Cut failed: selected table range is unavailable".into());
                return;
            };
            // Clearing a cell keeps every other cell's runs, alignment and fills.
            let mut valid_range = true;
            for row in min_row..=max_row {
                for col in min_col..=max_col {
                    valid_range &= table.cell(row, col).is_some();
                    table.set_cell_text(row, col, "");
                }
            }
            if !valid_range {
                drop(current);
                app.set_status_left("Cut failed: selected table range is unavailable".into());
                return;
            }
            let Some(block) = next
                .blocks
                .iter_mut()
                .find(|block| block.id == range.block_id)
            else {
                drop(current);
                app.set_status_left("Cut failed: selected table range is unavailable".into());
                return;
            };
            let table_changed = block.typed_table() != Some(&table);
            block.set_table(table);
            next.set_selection(loom_writer_core::TextSelection::caret(top_left_offset));
            drop(current);

            if let Err(error) = write_clipboard(&clipboard_data) {
                app.set_status_left(format!("Cut failed: {error}").into());
                return;
            }
            if *state.current.borrow() != before
                || crate::table_actions::get_table_cell_selection_range() != Some(range)
            {
                app.set_status_left(
                    "Copied table cells; cut cancelled because the document changed".into(),
                );
                return;
            }

            if table_changed {
                if !apply_with_history(app, state, next, HistoryKind::DocumentAction) {
                    return;
                }
                crate::table_actions::clear_table_cell_selection_range();
            } else {
                crate::table_actions::clear_table_cell_selection_range();
                state
                    .current
                    .borrow_mut()
                    .set_selection(loom_writer_core::TextSelection::caret(top_left_offset));
                crate::apply_state(app, state);
            }
            app.set_status_left(slint::SharedString::from(with_rich_note(format!(
                "Cut table cells ({num_rows}x{num_cols})"
            ))));
            return;
        }
        drop(current);
        copy_action(app, state);
        return;
    }
    if selection_contains_unsupported_object(&current) {
        drop(current);
        app.set_status_left("Cut failed: selected object format is unsupported".into());
        return;
    }

    let text = current.selected_text();
    if text.is_empty() {
        return;
    }
    let clipboard_data = text_clipboard_data(text, hyperlink_html::selection_html(&current));
    drop(current);
    if let Err(error) = write_clipboard(&clipboard_data) {
        app.set_status_left(format!("Cut failed: {error}").into());
        return;
    }

    let mut next = state.current.borrow().clone();
    if replace_selection(&mut next, "") {
        if !apply_with_history(app, state, next, HistoryKind::DocumentAction) {
            return;
        }
        app.set_status_left("Cut".into());
    }
}

fn selection_contains_unsupported_object(document: &loom_writer_core::WriterDocument) -> bool {
    let selection = document.selection();
    let (start, end) = selection.normalized_range();
    let mut block_start = 0;
    document.blocks.iter().any(|block| {
        let block_end = block_start + block.text.as_str().len();
        let selected = start < block_end && end > block_start;
        let unsupported = block.kind == loom_writer_core::IMAGE_BLOCK_KIND
            || block.kind == loom_writer_core::CHART_BLOCK_KIND;
        block_start = block_end.saturating_add(1);
        selected && unsupported
    })
}

/// Replaces the selected range (or inserts at the caret) with `insert` and puts
/// the caret after it, leaving the rest of the document alone. `false` when the
/// edit did not apply.
pub(crate) fn replace_selection(doc: &mut loom_writer_core::WriterDocument, insert: &str) -> bool {
    let selection = doc.selection();
    let old = doc.editor_text();
    let start = selection.anchor.min(selection.focus).min(old.len());
    let end = selection.anchor.max(selection.focus).min(old.len());
    if !old.is_char_boundary(start) || !old.is_char_boundary(end) {
        return false;
    }
    // Line endings become paragraph breaks and tabs become spaces, so the
    // caret offset below is the one the document will have.
    let insert = insert
        .replace("\r\n", "\n")
        .replace('\r', "\n")
        .replace('\t', "    ");
    let mut new_text = String::with_capacity(old.len() - (end - start) + insert.len());
    new_text.push_str(&old[..start]);
    new_text.push_str(&insert);
    new_text.push_str(&old[end..]);
    let caret = start + insert.len();
    if doc.replace_editor_text_at(&new_text, Some(caret)).is_err() {
        return false;
    }
    doc.set_selection(loom_writer_core::TextSelection::caret(caret));
    true
}

pub(crate) fn paste_action(app: &WriterApp, state: &GuiState) {
    let clip = match read_clipboard() {
        Ok(clip) => clip,
        Err(error) => {
            app.set_status_left(slint::SharedString::from(format!("Paste failed: {error}")));
            return;
        }
    };

    let mut next = state.current.borrow().clone();

    // Check if clipboard contains a table
    let table_opt = resolve_table_with_note(&clip);

    if let Some((table, note)) = table_opt {
        // A table replaces the selected text, as pasted text does.
        if !next.selection().is_collapsed() && !replace_selection(&mut next, "") {
            app.set_status_left("Paste failed: the selection cannot be replaced here".into());
            return;
        }
        let caret = next.selection().focus;
        // Insert table block
        match next.insert_table_object(caret, &table) {
            Ok(_) => {
                if !apply_with_history(app, state, next, HistoryKind::DocumentAction) {
                    return;
                }
                let mut status =
                    format!("Pasted table ({}x{})", table.row_count(), table.col_count());
                if let Some(note) = note {
                    status.push_str(&format!(" - {note}"));
                }
                app.set_status_left(slint::SharedString::from(status));
            }
            Err(e) => {
                app.set_status_left(slint::SharedString::from(format!("Paste failed: {e}")));
            }
        }
        return;
    }

    // HTML carrying links pastes as its visible text with the hyperlink
    // spans recreated. Table cells keep the plain-text path below (their
    // one-line flattening has no span model here).
    if let Some(parsed) = clip
        .html
        .as_deref()
        .and_then(hyperlink_html::parse_html_links)
    {
        let selection = next.selection();
        let caret_offset = selection.anchor.min(selection.focus);
        if next.table_cell_at_offset(caret_offset).is_none() {
            let editor_len = next.editor_text().len();
            let insert_start = caret_offset.min(editor_len);
            if replace_selection(&mut next, &hyperlink_html::insertion_text(&parsed.text)) {
                hyperlink_html::attach_links(&mut next, insert_start, &parsed);
                if !apply_with_history(app, state, next, HistoryKind::DocumentAction) {
                    return;
                }
                app.set_status_left("Pasted text".into());
            } else {
                app.set_status_left("Paste failed: the text cannot be placed here".into());
            }
            return;
        }
    }

    // Otherwise paste as plain text (HTML's readable text when there is no plain text)
    let text = clip
        .plain_text
        .or(clip.tsv)
        .or_else(|| clip.html.as_deref().map(paste_policy::visible_text))
        .filter(|text| !text.is_empty());
    if let Some(text) = text {
        // A table cell holds one line: pasted line breaks become spaces, as typed
        // ones do, and Markdown structure is not pasted into a cell.
        let caret_offset = {
            let selection = next.selection();
            selection.anchor.min(selection.focus)
        };
        if next.table_cell_at_offset(caret_offset).is_some() {
            let flat = text.replace("\r\n", " ").replace(['\r', '\n', '\t'], " ");
            if replace_selection(&mut next, &flat) {
                if !apply_with_history(app, state, next, HistoryKind::DocumentAction) {
                    return;
                }
                app.set_status_left("Pasted text".into());
            } else {
                app.set_status_left("Paste failed: the text cannot be placed here".into());
            }
            return;
        }
        // Markdown becomes headings, lists, emphasis and tables, never raw markup.
        if crate::markdown_paste::looks_like_markdown(&text) {
            let blocks = crate::markdown_paste::parse(&text);
            let insert_at = {
                let selection = next.selection();
                selection.anchor.min(selection.focus)
            };
            if replace_selection(&mut next, &crate::markdown_paste::plain_lines(&blocks)) {
                let summary = crate::markdown_paste::format_inserted(&mut next, &blocks, insert_at);
                if !apply_with_history(app, state, next, HistoryKind::DocumentAction) {
                    return;
                }
                app.set_status_left(slint::SharedString::from(format!(
                    "Pasted Markdown: {} headings, {} list items, {} tables",
                    summary.headings, summary.list_items, summary.tables
                )));
            } else {
                app.set_status_left("Paste failed: the text cannot be placed here".into());
            }
            return;
        }
        if replace_selection(&mut next, &text) {
            if !apply_with_history(app, state, next, HistoryKind::DocumentAction) {
                return;
            }
            app.set_status_left("Pasted text".into());
        } else {
            app.set_status_left("Paste failed: the text cannot be placed here".into());
        }
        return;
    }

    // A copy with no text may hold a picture (a screenshot or an image copied
    // from a paint program or browser): it pastes as a picture block.
    crate::picture_paste::paste_picture(app, state);
}

/// Resolves a table from clipboard data:
/// - the private `loom_objects_json` holding a table;
/// - HTML, but only when a table is the whole payload (a table inside running
///   text pastes as text, so the text around it is not lost);
/// - tab-separated text, but only when it has the shape of a grid (see
///   `paste_policy::tsv_is_table`). Plain text alone is never a table.
///
/// Also returns a sentence for the status line when the safety limits dropped
/// part of an HTML table.
pub(crate) fn resolve_table_with_note(clip: &ClipboardData) -> Option<(Table, Option<String>)> {
    // 1. Private loom objects JSON
    if let Some(json) = &clip.loom_objects_json {
        if let Ok(table) = Table::from_json(json) {
            return Some((table, None));
        }
    }

    // 2. HTML: a table inside running text is not a table paste.
    if let Some(html) = &clip.html {
        if paste_policy::html_has_table(html) {
            if !paste_policy::html_is_only_table(html) {
                return None;
            }
            return html_to_table_with_report(html)
                .map(|(table, report)| (table, report.message()));
        }
    }

    // 3. Tab-separated text with the shape of a grid.
    let tsv = clip.tsv.as_deref()?;
    paste_policy::tsv_is_table(tsv).then(|| (tsv_to_table(tsv), None))
}

#[cfg(test)]
#[path = "clipboard_actions_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "clipboard_paste_policy_tests.rs"]
mod paste_policy_tests;
