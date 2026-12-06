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
type ThumbKey = (
    i32,
    i32,
    u32,
    bool,
    Vec<String>,
    Vec<Vec<(u32, u32, u32, u32, &'static str)>>,
);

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
    let page_w = page_style.width_pt.max(1.0);
    let page_h = page_style.height_pt.max(1.0);
    let page_gap_pt = app.get_page_gap_pt().max(0.0);
    let pitch = (page_h + page_gap_pt).max(1.0);
    let aspect_ratio = (page_h / page_w).clamp(0.4, 2.5);
    let zoom = app.get_page_zoom().max(0.25);
    let pages = doc.paginate(&page_style).ok();
    let page_count = pages
        .as_ref()
        .map(|p| p.len().max(1) as i32)
        .unwrap_or_else(|| app.get_page_count().max(1));
    // Scroll offsets are in zoomed px with a 24px top inset (`PAGE_TOP_INSET`).
    let scroll_pt = ((app.get_scroll_y() / zoom) - PAGE_TOP_INSET).max(0.0);
    let current_page = ((scroll_pt / pitch).floor() as i32 + 1).clamp(1, page_count);
    let dark_paper = app.get_page_appearance() == "black";

    let mut previews = Vec::with_capacity(page_count as usize);
    type PageBlockSpec = (u32, u32, u32, u32, &'static str);
    let mut page_blocks: Vec<Vec<PageBlockSpec>> = Vec::with_capacity(page_count as usize);
    let block_map: std::collections::HashMap<u64, &loom_writer_core::RichBlock> =
        doc.blocks.iter().map(|b| (b.id, b)).collect();
    if let Some(pages) = pages {
        for page in &pages {
            let mut text = String::new();
            let mut blocks = Vec::new();
            for (frag_idx, frag) in page.fragments.iter().enumerate() {
                let t = frag.text.trim();
                if !t.is_empty() && text.chars().count() < 120 {
                    if !text.is_empty() {
                        text.push(' ');
                    }
                    text.push_str(t);
                }
                if blocks.len() < 18 {
                    let block = block_map.get(&frag.block_id).copied();
                    let kind = if block.is_some_and(|b| b.kind.starts_with("heading")) {
                        "heading"
                    } else if block.is_some_and(|b| b.table.is_some()) {
                        "table"
                    } else if block.is_some_and(|b| b.image.is_some()) {
                        "image"
                    } else if block.is_some_and(|b| b.equation.is_some()) {
                        "equation"
                    } else {
                        "text"
                    };
                    let y_frac = (0.08 + (frag_idx as f32) * 0.055).clamp(0.04, 0.90);
                    let x_frac = 0.08f32;
                    let w_frac: f32 = if kind == "heading" { 0.62 } else { 0.84 };
                    let h_frac: f32 = match kind {
                        "heading" => 0.045,
                        "table" | "image" => 0.10,
                        _ => 0.03,
                    };
                    let _ = (page_w, page_h);
                    blocks.push((
                        x_frac.to_bits(),
                        y_frac.to_bits(),
                        w_frac.to_bits(),
                        h_frac.to_bits(),
                        kind,
                    ));
                }
            }
            previews.push(text.chars().take(120).collect());
            page_blocks.push(blocks);
        }
    } else {
        previews = vec![String::new(); page_count as usize];
        page_blocks = vec![Vec::new(); page_count as usize];
    }

    let key: ThumbKey = (
        page_count,
        current_page,
        aspect_ratio.to_bits(),
        dark_paper,
        previews.clone(),
        page_blocks.clone(),
    );
    if PUBLISHED_THUMBS.with(|cell| cell.borrow().as_ref() == Some(&key)) {
        return;
    }
    let model: Vec<crate::WriterPageThumbnail> = previews
        .iter()
        .zip(page_blocks.iter())
        .enumerate()
        .map(|(i, (preview, blocks))| {
            let page_number = i as i32 + 1;
            let thumb_blocks: Vec<crate::WriterThumbnailBlock> = blocks
                .iter()
                .map(|&(x, y, w, h, kind)| crate::WriterThumbnailBlock {
                    x_frac: f32::from_bits(x),
                    y_frac: f32::from_bits(y),
                    w_frac: f32::from_bits(w),
                    h_frac: f32::from_bits(h),
                    kind: kind.into(),
                })
                .collect();
            crate::WriterPageThumbnail {
                page_number,
                preview: preview.as_str().into(),
                active: page_number == current_page,
                dark_paper,
                blocks: Rc::new(VecModel::from(thumb_blocks)).into(),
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
    let page_gap_pt = app.get_page_gap_pt().max(0.0);
    let zoom = app.get_page_zoom().max(0.25);
    let mut viewport = *state.viewport.borrow();
    let two_up = app.global::<crate::WriterFormatState>().get_two_up_pages() && page_count > 1;
    let row_idx = if two_up { (target - 1) / 2 } else { target - 1 };
    let target_pt = row_idx as f32 * (page_h + page_gap_pt);
    let raw_y = if target == 1 {
        0.0
    } else {
        (PAGE_TOP_INSET + target_pt) * zoom
    };
    viewport.scroll_y = normalize_page_scroll(raw_y);
    *state.viewport.borrow_mut() = viewport;
    app.set_scroll_y(viewport.scroll_y);
    app.global::<crate::PageThumbnailsState>()
        .set_current_page(target as i32);
    apply_document_with_viewport(app, &snapshot, viewport);
    app.invoke_focus_page();
}

const TOC_HEADER: &str = "Table of Contents";

fn format_toc_text(doc: &WriterDocument) -> Option<(String, usize)> {
    let entries = doc.generate_toc();
    if entries.is_empty() {
        return None;
    }
    let page_style = doc.page.page_style();
    let pages = doc.paginate(&page_style).ok();
    let mut lines = vec![TOC_HEADER.to_string()];
    for entry in &entries {
        if entry.title.trim() == TOC_HEADER {
            continue;
        }
        let page_num = pages
            .as_ref()
            .and_then(|p| {
                p.iter()
                    .position(|page| page.fragments.iter().any(|f| f.block_id == entry.block_id))
                    .map(|idx| idx + 1)
            })
            .unwrap_or(1);
        let indent = "  ".repeat(entry.level.saturating_sub(1) as usize);
        let leader_count = 36usize
            .saturating_sub(indent.len() + entry.title.chars().count())
            .max(3);
        let dots = ".".repeat(leader_count);
        lines.push(format!("{indent}{} {dots} {page_num}", entry.title));
    }
    Some((lines.join("\n") + "\n", entries.len()))
}

/// Inserts a formatted Table of Contents with page numbers and leader dots.
pub(crate) fn insert_toc(app: &WriterApp, state: &Rc<GuiState>) {
    let mut next = state.current.borrow().clone();
    let Some((toc_text, count)) = format_toc_text(&next) else {
        app.set_status_left("No headings found for Table of Contents".into());
        return;
    };
    if next.replace_selection_text(&toc_text).is_ok() {
        // Tag the newly inserted TOC blocks so pass 2 and `update_toc` can find them.
        if let Some(start_idx) = next
            .blocks
            .iter()
            .rposition(|b| b.text.as_str() == TOC_HEADER)
        {
            let line_count = toc_text.lines().count();
            for offset in 0..line_count {
                if let Some(b) = next.blocks.get_mut(start_idx + offset) {
                    b.kind = if offset == 0 {
                        "toc_heading".to_string()
                    } else {
                        "toc_entry".to_string()
                    };
                }
            }
        }
        // 2nd pass: recompute page numbers after insertion shifted headings.
        if let Some((updated_toc, _)) = format_toc_text(&next) {
            if let Some(start_idx) = next.blocks.iter().position(|b| b.kind == "toc_heading") {
                let mut end_idx = start_idx + 1;
                while end_idx < next.blocks.len() && next.blocks[end_idx].kind == "toc_entry" {
                    end_idx += 1;
                }
                let base_id = next.blocks.iter().map(|x| x.id).max().unwrap_or(0);
                let mut new_blocks: Vec<loom_writer_core::RichBlock> = updated_toc
                    .lines()
                    .enumerate()
                    .map(|(i, line)| {
                        let kind = if i == 0 { "toc_heading" } else { "toc_entry" };
                        loom_writer_core::RichBlock::new(base_id + 1 + i as u64, kind, line)
                    })
                    .collect();
                let tail = next.blocks.split_off(end_idx);
                next.blocks.truncate(start_idx);
                next.blocks.append(&mut new_blocks);
                next.blocks.extend(tail);
            }
        }
        let _ = crate::apply_with_history(app, state, next, crate::HistoryKind::DocumentAction);
        app.set_status_left(format!("Inserted Table of Contents ({count} headings)").into());
    }
}

/// Rebuilds an existing Table of Contents block range in place, or inserts one.
pub(crate) fn update_toc(app: &WriterApp, state: &Rc<GuiState>) {
    let mut next = state.current.borrow().clone();
    let Some((toc_text, count)) = format_toc_text(&next) else {
        app.set_status_left("No headings found for Table of Contents".into());
        return;
    };
    if let Some(start_idx) = next.blocks.iter().position(|b| b.kind == "toc_heading") {
        let mut end_idx = start_idx + 1;
        while end_idx < next.blocks.len() && next.blocks[end_idx].kind == "toc_entry" {
            end_idx += 1;
        }
        let base_id = next.blocks.iter().map(|x| x.id).max().unwrap_or(0);
        let mut new_blocks: Vec<loom_writer_core::RichBlock> = toc_text
            .lines()
            .enumerate()
            .map(|(i, line)| {
                let kind = if i == 0 { "toc_heading" } else { "toc_entry" };
                loom_writer_core::RichBlock::new(base_id + 1 + i as u64, kind, line)
            })
            .collect();
        let tail = next.blocks.split_off(end_idx);
        next.blocks.truncate(start_idx);
        next.blocks.append(&mut new_blocks);
        next.blocks.extend(tail);
        let _ = crate::apply_with_history(app, state, next, crate::HistoryKind::DocumentAction);
        app.set_status_left(format!("Updated Table of Contents ({count} headings)").into());
    } else {
        insert_toc(app, state);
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

    #[test]
    fn insert_toc_tags_blocks_and_updates_in_place() {
        let mut doc = text_document("Intro");
        doc.blocks.push(loom_writer_core::RichBlock::new(
            2,
            "heading1",
            "Chapter One",
        ));
        doc.blocks
            .push(loom_writer_core::RichBlock::new(3, "heading2", "Section A"));
        let (app, state) = test_state(doc, Rc::new(ScriptedFileDialogs::new([], [])));
        insert_toc(&app, &state);
        let after_insert = state.current.borrow().clone();
        assert_eq!(
            after_insert
                .blocks
                .iter()
                .filter(|b| b.kind == "toc_heading")
                .count(),
            1
        );
        assert_eq!(
            after_insert
                .blocks
                .iter()
                .filter(|b| b.kind == "toc_entry")
                .count(),
            2
        );
        update_toc(&app, &state);
        let after_update = state.current.borrow().clone();
        assert_eq!(
            after_update
                .blocks
                .iter()
                .filter(|b| b.kind == "toc_heading")
                .count(),
            1
        );
    }
}
