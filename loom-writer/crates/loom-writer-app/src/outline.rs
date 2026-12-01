//! The outline navigator: the document's headings, listed in a narrow pane
//! beside the page. Activating a heading moves the caret to it and scrolls it
//! to the top of the view. The list is only built while the pane is showing.

use std::cell::RefCell;
use std::rc::Rc;

use loom_writer_core::{extract_outline, OutlineEntry, TextSelection, WriterDocument};
use slint::{ComponentHandle, VecModel};

use crate::caret_scroll::PAGE_TOP_INSET;
use crate::{
    apply_document_with_viewport, normalize_page_scroll, projection, refresh_writer_registry,
    GuiState, WriterApp, WriterOutlineEntry,
};

/// Distance kept between the top of the view and a heading we jumped to.
const TOP_MARGIN: f32 = 28.0;

type Row = (String, i32, bool);
type ThumbKey = (i32, i32, u32, Vec<String>);

std::thread_local! {
    /// What the pane currently shows, so unchanged text does not rebuild it.
    static PUBLISHED: RefCell<Vec<Row>> = const { RefCell::new(Vec::new()) };
    static PUBLISHED_THUMBS: RefCell<Option<ThumbKey>> = const { RefCell::new(None) };
}

/// Bytes before the first character of block `index`; the same offset space
/// as the document selection.
fn block_start(doc: &WriterDocument, index: usize) -> usize {
    doc.blocks[..index]
        .iter()
        .map(|block| block.text.as_str().len() + 1)
        .sum()
}

/// Index of the block holding byte offset `offset`.
fn block_at(doc: &WriterDocument, offset: usize) -> usize {
    let mut start = 0;
    for (index, block) in doc.blocks.iter().enumerate() {
        let end = start + block.text.as_str().len();
        if offset <= end {
            return index;
        }
        start = end + 1;
    }
    doc.blocks.len().saturating_sub(1)
}

/// The last heading at or before the caret, as an index into `entries`.
fn current_heading(entries: &[OutlineEntry], doc: &WriterDocument) -> Option<usize> {
    let caret_block = block_at(doc, doc.selection().focus);
    entries
        .iter()
        .rposition(|entry| entry.block_index <= caret_block)
}

fn publish_page_thumbnails(app: &WriterApp, doc: &WriterDocument) {
    let thumbs = app.global::<crate::PageThumbnailsState>();
    let page_style = doc.page.page_style();
    let page_h = page_style.height_pt.max(1.0);
    let aspect_ratio = (page_h / page_style.width_pt.max(1.0)).clamp(0.4, 2.5);
    let pages = doc.paginate(&page_style).ok();
    let page_count = pages
        .as_ref()
        .map(|p| p.len().max(1) as i32)
        .unwrap_or_else(|| app.get_page_count().max(1));
    let current_page = ((app.get_scroll_y() / page_h).floor() as i32 + 1).clamp(1, page_count);
    let previews: Vec<String> = if let Some(pages) = pages {
        pages
            .iter()
            .map(|page| {
                let mut text = String::new();
                for frag in &page.fragments {
                    let t = frag.text.trim();
                    if !t.is_empty() {
                        if !text.is_empty() {
                            text.push(' ');
                        }
                        text.push_str(t);
                        if text.chars().count() >= 120 {
                            break;
                        }
                    }
                }
                text.chars().take(120).collect()
            })
            .collect()
    } else {
        vec![String::new(); page_count as usize]
    };
    let key: ThumbKey = (
        page_count,
        current_page,
        aspect_ratio.to_bits(),
        previews.clone(),
    );
    if PUBLISHED_THUMBS.with(|cell| cell.borrow().as_ref() == Some(&key)) {
        return;
    }
    let model: Vec<crate::WriterPageThumbnail> = previews
        .iter()
        .enumerate()
        .map(|(i, preview)| {
            let page_number = i as i32 + 1;
            crate::WriterPageThumbnail {
                page_number,
                preview: preview.as_str().into(),
                active: page_number == current_page,
            }
        })
        .collect();
    thumbs.set_page_count(page_count);
    thumbs.set_current_page(current_page);
    thumbs.set_aspect_ratio(aspect_ratio);
    thumbs.set_thumbnails(Rc::new(VecModel::from(model)).into());
    PUBLISHED_THUMBS.with(|cell| *cell.borrow_mut() = Some(key));
}

/// Shows the document's headings in the pane. Does nothing while the pane is
/// hidden.
pub(crate) fn publish(app: &WriterApp, doc: &WriterDocument) {
    crate::picture_actions::image_wrap_ui::publish(app, doc);
    if !app.get_show_navigator() {
        return;
    }
    publish_page_thumbnails(app, doc);
    let entries = extract_outline(&doc.blocks);
    let current = current_heading(&entries, doc);
    let rows: Vec<Row> = entries
        .iter()
        .enumerate()
        .map(|(index, entry)| {
            (
                entry.title.clone(),
                i32::from(entry.level),
                current == Some(index),
            )
        })
        .collect();
    if PUBLISHED.with(|published| *published.borrow() == rows) {
        return;
    }
    let model: Vec<WriterOutlineEntry> = rows
        .iter()
        .map(|(title, level, current)| WriterOutlineEntry {
            title: title.as_str().into(),
            level: *level,
            current: *current,
        })
        .collect();
    app.set_outline_entries(Rc::new(VecModel::from(model)).into());
    PUBLISHED.with(|published| *published.borrow_mut() = rows);
}

/// Moves the caret to the `index`th heading and scrolls it to the top of the
/// page view.
pub(crate) fn jump(app: &WriterApp, state: &GuiState, index: usize) {
    let (start, snapshot) = {
        let mut current = state.current.borrow_mut();
        let entries = extract_outline(&current.blocks);
        let Some(entry) = entries.get(index) else {
            return;
        };
        let start = block_start(&current, entry.block_index);
        current.set_selection(TextSelection::caret(start));
        (start, current.clone())
    };
    let mut viewport = *state.viewport.borrow();
    let style = snapshot.page.page_style();
    if let Ok(flow) = snapshot.flow(&style, projection::layout_viewport(&style, viewport)) {
        if let Some(rect) = flow.caret_rect(&snapshot, &TextSelection::caret(start)) {
            viewport.scroll_y = normalize_page_scroll(rect.rect.y + PAGE_TOP_INSET - TOP_MARGIN);
        }
    }
    *state.viewport.borrow_mut() = viewport;
    app.set_scroll_y(viewport.scroll_y);
    apply_document_with_viewport(app, &snapshot, viewport);
    refresh_writer_registry(app, state);
    app.invoke_focus_page();
}

/// Connects the pane's rows to [`jump`].
pub(crate) fn wire(app: &WriterApp, state: &Rc<GuiState>) {
    let state_jump = Rc::clone(state);
    let app_ref = app.as_weak();
    app.on_jump_outline(move |index| {
        if let (Some(app), Ok(index)) = (app_ref.upgrade(), usize::try_from(index)) {
            jump(&app, &state_jump, index);
        }
    });
    let state_toc = state.clone();
    let app_toc = app.as_weak();
    app.global::<crate::WriterFormatState>()
        .on_insert_toc(move || {
            if let Some(app) = app_toc.upgrade() {
                insert_toc(&app, &state_toc);
            }
        });
    let state_page = Rc::clone(state);
    let app_page = app.as_weak();
    app.global::<crate::PageThumbnailsState>()
        .on_jump_to_page(move |page| {
            if let (Some(app), Ok(page)) = (app_page.upgrade(), usize::try_from(page)) {
                jump_to_page(&app, &state_page, page);
            }
        });
}

/// Scrolls the viewport to the 1-based `page` number.
pub(crate) fn jump_to_page(app: &WriterApp, state: &GuiState, page: usize) {
    let snapshot = state.current.borrow().clone();
    let page_count = app.get_page_count().max(1) as usize;
    let target = page.clamp(1, page_count);
    let page_h = snapshot.page.page_style().height_pt.max(1.0);
    let mut viewport = *state.viewport.borrow();
    viewport.scroll_y = normalize_page_scroll((target - 1) as f32 * page_h);
    *state.viewport.borrow_mut() = viewport;
    app.set_scroll_y(viewport.scroll_y);
    app.global::<crate::PageThumbnailsState>()
        .set_current_page(target as i32);
    apply_document_with_viewport(app, &snapshot, viewport);
    app.invoke_focus_page();
}

/// Inserts a formatted Table of Contents at the current selection with undo history.
pub(crate) fn insert_toc(app: &WriterApp, state: &Rc<GuiState>) {
    let mut next = state.current.borrow().clone();
    let entries = next.generate_toc();
    if entries.is_empty() {
        app.set_status_left("No headings found for Table of Contents".into());
        return;
    }
    let mut lines = vec!["Table of Contents".to_string()];
    for entry in &entries {
        let indent = "  ".repeat(entry.level.saturating_sub(1) as usize);
        lines.push(format!("{indent}{}", entry.title));
    }
    let toc_text = lines.join("\n") + "\n";
    if next.replace_selection_text(&toc_text).is_ok() {
        let _ = crate::apply_with_history(app, state, next, crate::HistoryKind::DocumentAction);
        app.set_status_left(
            format!("Inserted Table of Contents ({} headings)", entries.len()).into(),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::actions_tests::{test_state, text_document};
    use loom_desktop::ScriptedFileDialogs;

    #[test]
    fn jump_to_page_updates_scroll_and_current_page() {
        let doc = text_document("Page 1");
        let (app, state) = test_state(doc, Rc::new(ScriptedFileDialogs::new([], [])));
        app.set_page_count(3);
        wire(&app, &state);
        app.global::<crate::PageThumbnailsState>()
            .invoke_jump_to_page(2);
        assert_eq!(
            app.global::<crate::PageThumbnailsState>()
                .get_current_page(),
            2
        );
        assert!(app.get_scroll_y() > 0.0);
    }
}
