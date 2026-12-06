//! Wiring for text highlight, paragraph spacing/pagination, named paragraph
//! styles, multi-column layout, page-layout mode, two-up spread view, watermark,
//! TOC update, and inline equation insertion.

use std::cell::RefCell;
use std::rc::Rc;

use loom_ui::color_palette::{color_from_rgb, format_hex_rgb, parse_hex_rgb, swatch_name_for_rgb};
use loom_writer_core::{
    selected_block_indices, ColumnCount, RichBlock, WriterDocument, TABLE_BLOCK_KIND,
};
use slint::{ComponentHandle, SharedString};

use crate::document_formatting::{
    block_at_offset, caret_style, mutate_character_range, selection_text_spans, style_at,
    DocumentSelection,
};
use crate::{
    apply_with_history, outline, table_actions, GuiState, HistoryKind, WriterApp, WriterFormatState,
};

#[derive(Clone, Copy)]
struct StylePreset {
    kind: u8, // 0 Paragraph, 1 H1, 2 H2, 3 H3
    font_size_pt: f32,
    bold: bool,
    italic: bool,
    space_before: f32,
    space_after: f32,
    line_spacing: f32,
}

impl StylePreset {
    fn block_kind(self) -> String {
        match self.kind {
            1 => "heading1".to_string(),
            2 => "heading2".to_string(),
            3 => "heading3".to_string(),
            _ => "paragraph".to_string(),
        }
    }
}

const DEFAULT_PRESETS: [StylePreset; 8] = [
    // 0: Title
    StylePreset {
        kind: 1,
        font_size_pt: 28.0,
        bold: true,
        italic: false,
        space_before: 0.0,
        space_after: 12.0,
        line_spacing: 1.15,
    },
    // 1: Subtitle
    StylePreset {
        kind: 2,
        font_size_pt: 18.0,
        bold: false,
        italic: false,
        space_before: 0.0,
        space_after: 10.0,
        line_spacing: 1.15,
    },
    // 2: Heading 1
    StylePreset {
        kind: 1,
        font_size_pt: 22.0,
        bold: true,
        italic: false,
        space_before: 16.0,
        space_after: 6.0,
        line_spacing: 1.15,
    },
    // 3: Heading 2
    StylePreset {
        kind: 2,
        font_size_pt: 17.0,
        bold: true,
        italic: false,
        space_before: 14.0,
        space_after: 5.0,
        line_spacing: 1.15,
    },
    // 4: Heading 3
    StylePreset {
        kind: 3,
        font_size_pt: 14.0,
        bold: true,
        italic: false,
        space_before: 12.0,
        space_after: 4.0,
        line_spacing: 1.15,
    },
    // 5: Body
    StylePreset {
        kind: 0,
        font_size_pt: 11.0,
        bold: false,
        italic: false,
        space_before: 0.0,
        space_after: 8.0,
        line_spacing: 1.15,
    },
    // 6: Caption
    StylePreset {
        kind: 0,
        font_size_pt: 9.5,
        bold: false,
        italic: true,
        space_before: 4.0,
        space_after: 8.0,
        line_spacing: 1.15,
    },
    // 7: Footnote
    StylePreset {
        kind: 0,
        font_size_pt: 9.0,
        bold: false,
        italic: false,
        space_before: 0.0,
        space_after: 4.0,
        line_spacing: 1.0,
    },
];

thread_local! {
    static ACTIVE_PRESETS: RefCell<[StylePreset; 8]> = const { RefCell::new(DEFAULT_PRESETS) };
}

fn is_text_para(block: &RichBlock) -> bool {
    block.kind != TABLE_BLOCK_KIND && !block.is_image() && !block.is_chart()
}

fn parse_hex(input: &str) -> Option<String> {
    let hex = input.trim().strip_prefix('#')?;
    if !matches!(hex.len(), 6 | 8) || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    Some(if hex.len() == 6 {
        format!("#{}FF", hex.to_ascii_uppercase())
    } else {
        format!("#{}", hex.to_ascii_uppercase())
    })
}

fn same_color(a: Option<&str>, b: Option<&str>) -> bool {
    match (a, b) {
        (Some(l), Some(r)) => l.eq_ignore_ascii_case(r),
        (None, None) => true,
        _ => false,
    }
}

fn highlight_state(doc: &WriterDocument) -> (Option<String>, bool) {
    let sel = doc.selection();
    let doc_sel = DocumentSelection::range(sel.anchor, sel.focus);
    let spans = selection_text_spans(doc, doc_sel.clone());
    if spans.is_empty() {
        let style = caret_style(doc, doc_sel);
        return (style.and_then(|s| s.background), false);
    }
    let mut colors: Vec<Option<String>> = Vec::new();
    for (idx, start, end) in spans {
        let block = &doc.blocks[idx];
        if !is_text_para(block) {
            continue;
        }
        let mut pts = vec![start, end];
        for run in &block.runs {
            if run.start < end && run.end > start {
                pts.push(run.start.clamp(start, end));
                pts.push(run.end.clamp(start, end));
            }
        }
        pts.sort_unstable();
        pts.dedup();
        for pair in pts.windows(2) {
            if pair[0] < pair[1] {
                colors.push(style_at(block, pair[0]).background);
            }
        }
    }
    let Some(first) = colors.first() else {
        return (None, false);
    };
    let mixed = colors
        .iter()
        .skip(1)
        .any(|c| !same_color(c.as_deref(), first.as_deref()));
    if mixed {
        (None, true)
    } else {
        (first.clone(), false)
    }
}

fn sync_highlight_display(global: &WriterFormatState<'_>, color: Option<&str>, mixed: bool) {
    global.set_highlight_color(SharedString::from(color.unwrap_or_default()));
    global.set_highlight_color_mixed(mixed);
    if mixed {
        global.set_highlight_color_value(SharedString::new());
        global.set_highlight_color_label(SharedString::from("Mixed"));
    } else if let Some(rgb) = color.and_then(parse_hex_rgb) {
        let hex = format_hex_rgb(rgb);
        let label = swatch_name_for_rgb(rgb)
            .map(str::to_owned)
            .unwrap_or_else(|| hex.clone());
        global.set_highlight_color_value(SharedString::from(hex));
        global.set_highlight_color_swatch(color_from_rgb(rgb));
        global.set_highlight_color_label(SharedString::from(label));
    } else {
        global.set_highlight_color_value(SharedString::new());
        global.set_highlight_color_label(SharedString::from("None"));
    }
}

fn apply_highlight(app: &WriterApp, state: &Rc<GuiState>, color: Option<&str>) {
    let global = app.global::<WriterFormatState>();
    let sel = state.current.borrow().selection();
    let doc_sel = DocumentSelection::range(sel.anchor, sel.focus);
    let mut next = state.current.borrow().clone();
    let spans = selection_text_spans(&next, doc_sel);
    if spans.is_empty() {
        if let Some(idx) = block_at_offset(&next, sel.focus) {
            if let Some(block) = next.blocks.get_mut(idx).filter(|b| is_text_para(b)) {
                let len = block.text.len_bytes();
                if len > 0 {
                    mutate_character_range(block, 0, len, |s| {
                        s.background = color.map(str::to_owned);
                    });
                }
            }
        }
    } else {
        for (idx, start, end) in spans {
            let block = &mut next.blocks[idx];
            if is_text_para(block) {
                mutate_character_range(block, start, end, |s| {
                    s.background = color.map(str::to_owned);
                });
            }
        }
    }
    next.set_selection(sel);
    if next != *state.current.borrow() {
        let _ = apply_with_history(app, state, next, HistoryKind::DocumentAction);
    }
    global.set_highlight_palette_open(false);
    global.set_highlight_error(SharedString::new());
    sync_highlight_display(&global, color, false);
    app.set_status_right(
        match color {
            Some(hex) => format!("Highlight {hex} applied"),
            None => "Text highlight cleared".to_string(),
        }
        .into(),
    );
}

fn first_selected_para(doc: &WriterDocument) -> Option<&RichBlock> {
    selected_block_indices(doc, doc.selection())
        .into_iter()
        .find_map(|idx| doc.blocks.get(idx).filter(|b| is_text_para(b)))
}

fn format_pt(val: f32) -> String {
    if (val - val.round()).abs() < 0.05 {
        format!("{}", val.round() as i32)
    } else {
        format!("{val:.1}")
    }
}

fn detect_style(block: &RichBlock) -> (i32, bool) {
    let font_pt = block
        .runs
        .first()
        .map(|r| r.style.font_size)
        .unwrap_or_else(|| match block.kind.as_str() {
            "heading1" => 22.0,
            "heading2" => 17.0,
            "heading3" => 14.0,
            _ => 11.0,
        });
    let bold = block
        .runs
        .first()
        .is_some_and(|r| r.style.weight == loom_text::FontWeight::Bold);
    let idx = match block.kind.as_str() {
        "heading1" => {
            if font_pt >= 25.0 {
                0
            } else {
                2
            }
        }
        "heading2" => {
            if !bold && font_pt <= 19.0 {
                1
            } else {
                3
            }
        }
        "heading3" => 4,
        _ => {
            if (font_pt - 9.0).abs() < 0.3 {
                7
            } else if (font_pt - 9.5).abs() < 0.3 {
                6
            } else {
                5
            }
        }
    };
    let preset = ACTIVE_PRESETS.with(|p| p.borrow()[idx as usize]);
    let modified = (font_pt - preset.font_size_pt).abs() > 0.3
        || (block.style.space_before - preset.space_before).abs() > 0.3
        || (block.style.space_after - preset.space_after).abs() > 0.3
        || (block.style.line_spacing - preset.line_spacing).abs() > 0.03
        || (!block.runs.is_empty() && bold != preset.bold);
    (idx, modified)
}

/// Sync all typography, spacing, pagination, column, and layout UI properties from `doc`.
pub(crate) fn sync_from_document(app: &WriterApp, doc: &WriterDocument) {
    let fmt = app.global::<WriterFormatState>();
    let (hl, hl_mixed) = highlight_state(doc);
    sync_highlight_display(&fmt, hl.as_deref(), hl_mixed);

    if let Some(block) = first_selected_para(doc) {
        fmt.set_space_before_value(format_pt(block.style.space_before).into());
        fmt.set_space_after_value(format_pt(block.style.space_after).into());
        fmt.set_line_spacing_custom_value(format!("{:.2}", block.style.line_spacing).into());
        fmt.set_keep_with_next(block.layout_flags.keep_with_next);
        fmt.set_page_break_before(block.layout_flags.page_break_before);
        let (style_idx, modified) = detect_style(block);
        fmt.set_paragraph_style_index(style_idx);
        fmt.set_paragraph_style_modified(modified);
    }

    fmt.set_column_count_index(doc.layout_settings.columns.index());
    fmt.set_page_layout_mode(doc.layout_settings.page_layout_mode);
    if fmt.get_watermark_text().as_str() != doc.header_footer.watermark_text {
        fmt.set_watermark_text(doc.header_footer.watermark_text.as_str().into());
    }
}

fn mutate_selected_paragraphs(
    app: &WriterApp,
    state: &Rc<GuiState>,
    mut f: impl FnMut(&mut RichBlock),
) {
    let mut next = state.current.borrow().clone();
    let indices = selected_block_indices(&next, next.selection());
    let mut changed = false;
    for idx in indices {
        if let Some(block) = next.blocks.get_mut(idx).filter(|b| is_text_para(b)) {
            f(block);
            changed = true;
        }
    }
    if changed {
        let _ = apply_with_history(app, state, next, HistoryKind::DocumentAction);
    }
}

/// Wire all typography, spacing, style, column, watermark, equation, and Two-Up callbacks.
pub(crate) fn wire(app: &WriterApp, state: &Rc<GuiState>) {
    let fmt = app.global::<WriterFormatState>();

    // Highlight palette callbacks
    {
        let weak = app.as_weak();
        let state = Rc::clone(state);
        fmt.on_select_highlight_color(move |hex| {
            if let Some(app) = weak.upgrade() {
                if let Some(norm) = parse_hex(hex.as_str()) {
                    apply_highlight(&app, &state, Some(&norm));
                }
            }
        });
    }
    {
        let weak = app.as_weak();
        let state = Rc::clone(state);
        fmt.on_reset_highlight_color(move || {
            if let Some(app) = weak.upgrade() {
                apply_highlight(&app, &state, None);
            }
        });
    }
    {
        let weak = app.as_weak();
        let state = Rc::clone(state);
        fmt.on_apply_highlight_color(move || {
            let Some(app) = weak.upgrade() else { return };
            let g = app.global::<WriterFormatState>();
            let input = g.get_highlight_input().to_string();
            if input.trim().is_empty() {
                apply_highlight(&app, &state, None);
            } else if let Some(norm) = parse_hex(&input) {
                apply_highlight(&app, &state, Some(&norm));
            } else {
                g.set_highlight_error("Enter #RRGGBB hex color".into());
            }
        });
    }
    {
        let weak = app.as_weak();
        fmt.on_cancel_highlight_color(move || {
            if let Some(app) = weak.upgrade() {
                let g = app.global::<WriterFormatState>();
                g.set_highlight_palette_open(false);
                g.set_highlight_error(SharedString::new());
            }
        });
    }
    {
        let weak = app.as_weak();
        fmt.on_clear_highlight_color_error(move || {
            if let Some(app) = weak.upgrade() {
                app.global::<WriterFormatState>()
                    .set_highlight_error(SharedString::new());
            }
        });
    }

    // Paragraph spacing & pagination callbacks
    {
        let weak = app.as_weak();
        let state = Rc::clone(state);
        fmt.on_apply_space_before(move |val| {
            let Some(app) = weak.upgrade() else {
                return false;
            };
            let Ok(pt) = val.trim().parse::<f32>() else {
                return false;
            };
            if !pt.is_finite() || !(0.0..=144.0).contains(&pt) {
                return false;
            }
            mutate_selected_paragraphs(&app, &state, |b| b.style.space_before = pt);
            true
        });
    }
    {
        let weak = app.as_weak();
        let state = Rc::clone(state);
        fmt.on_apply_space_after(move |val| {
            let Some(app) = weak.upgrade() else {
                return false;
            };
            let Ok(pt) = val.trim().parse::<f32>() else {
                return false;
            };
            if !pt.is_finite() || !(0.0..=144.0).contains(&pt) {
                return false;
            }
            mutate_selected_paragraphs(&app, &state, |b| b.style.space_after = pt);
            true
        });
    }
    {
        let weak = app.as_weak();
        let state = Rc::clone(state);
        fmt.on_apply_custom_line_spacing(move |val| {
            let Some(app) = weak.upgrade() else {
                return false;
            };
            let Ok(mult) = val.trim().parse::<f32>() else {
                return false;
            };
            if !mult.is_finite() || !(0.7..=4.0).contains(&mult) {
                return false;
            }
            mutate_selected_paragraphs(&app, &state, |b| b.style.line_spacing = mult);
            true
        });
    }
    {
        let weak = app.as_weak();
        let state = Rc::clone(state);
        fmt.on_toggle_keep_with_next(move || {
            let Some(app) = weak.upgrade() else { return };
            let next_val = !app.global::<WriterFormatState>().get_keep_with_next();
            mutate_selected_paragraphs(&app, &state, |b| {
                b.layout_flags.keep_with_next = next_val;
            });
        });
    }
    {
        let weak = app.as_weak();
        let state = Rc::clone(state);
        fmt.on_toggle_page_break_before(move || {
            let Some(app) = weak.upgrade() else { return };
            let next_val = !app.global::<WriterFormatState>().get_page_break_before();
            mutate_selected_paragraphs(&app, &state, |b| {
                b.layout_flags.page_break_before = next_val;
            });
        });
    }

    // Named Paragraph Styles
    {
        let weak = app.as_weak();
        let state = Rc::clone(state);
        fmt.on_select_paragraph_style(move |idx| {
            let Some(app) = weak.upgrade() else { return };
            let preset = ACTIVE_PRESETS.with(|p| {
                p.borrow()
                    .get(idx.clamp(0, 7) as usize)
                    .copied()
                    .unwrap_or(DEFAULT_PRESETS[5])
            });
            mutate_selected_paragraphs(&app, &state, |block| {
                block.kind = preset.block_kind();
                block.style.space_before = preset.space_before;
                block.style.space_after = preset.space_after;
                block.style.line_spacing = preset.line_spacing;
                let len = block.text.len_bytes();
                if len > 0 {
                    mutate_character_range(block, 0, len, |s| {
                        s.weight = if preset.bold {
                            loom_text::FontWeight::Bold
                        } else {
                            loom_text::FontWeight::Regular
                        };
                        s.italic = preset.italic;
                        s.font_size = preset.font_size_pt;
                    });
                }
            });
            let g = app.global::<WriterFormatState>();
            g.set_paragraph_style_index(idx.clamp(0, 7));
            g.set_paragraph_style_modified(false);
            let _ = table_actions::get_table_cell_selection_range();
        });
    }
    {
        let weak = app.as_weak();
        let state = Rc::clone(state);
        fmt.on_update_paragraph_style(move |idx| {
            let Some(app) = weak.upgrade() else { return };
            let doc = state.current.borrow();
            let Some(block) = first_selected_para(&doc) else {
                return;
            };
            let slot = idx.clamp(0, 7) as usize;
            let font_size_pt = block
                .runs
                .first()
                .map(|r| r.style.font_size)
                .unwrap_or(11.0);
            let bold = block
                .runs
                .first()
                .is_some_and(|r| r.style.weight == loom_text::FontWeight::Bold);
            let italic = block.runs.first().is_some_and(|r| r.style.italic);
            let updated = StylePreset {
                kind: match block.kind.as_str() {
                    "heading1" => 1,
                    "heading2" => 2,
                    "heading3" => 3,
                    _ => 0,
                },
                font_size_pt,
                bold,
                italic,
                space_before: block.style.space_before,
                space_after: block.style.space_after,
                line_spacing: block.style.line_spacing,
            };
            ACTIVE_PRESETS.with(|p| p.borrow_mut()[slot] = updated);
            let g = app.global::<WriterFormatState>();
            g.set_paragraph_style_modified(false);
            app.set_status_right("Paragraph style updated from selection".into());
        });
    }

    // Multi-column, Page-Layout mode, Watermark, Two-Up, TOC update, Equations
    {
        let weak = app.as_weak();
        let state = Rc::clone(state);
        fmt.on_select_column_count(move |idx| {
            let Some(app) = weak.upgrade() else { return };
            let mut next = state.current.borrow().clone();
            next.layout_settings.columns = ColumnCount::from_index(idx);
            let _ = apply_with_history(&app, &state, next, HistoryKind::DocumentAction);
        });
    }
    {
        let weak = app.as_weak();
        let state = Rc::clone(state);
        fmt.on_set_page_layout_mode(move |enabled| {
            let Some(app) = weak.upgrade() else { return };
            let mut next = state.current.borrow().clone();
            next.layout_settings.page_layout_mode = enabled;
            let _ = apply_with_history(&app, &state, next, HistoryKind::DocumentAction);
            app.set_status_right(
                if enabled {
                    "Page Layout mode enabled"
                } else {
                    "Document mode enabled"
                }
                .into(),
            );
        });
    }
    {
        let weak = app.as_weak();
        let state = Rc::clone(state);
        fmt.on_set_watermark_text(move |text| {
            let Some(app) = weak.upgrade() else { return };
            let trimmed = text.to_string();
            let mut next = state.current.borrow().clone();
            if next.header_footer.watermark_text != trimmed {
                next.header_footer.watermark_text = trimmed;
                let _ = apply_with_history(&app, &state, next, HistoryKind::DocumentAction);
            }
        });
    }
    {
        let weak = app.as_weak();
        let state = Rc::clone(state);
        fmt.on_toggle_two_up_pages(move || {
            let Some(app) = weak.upgrade() else { return };
            let g = app.global::<WriterFormatState>();
            let next_val = !g.get_two_up_pages();
            g.set_two_up_pages(next_val);
            let doc = state.current.borrow().clone();
            let viewport = *state.viewport.borrow();
            crate::apply_document_with_viewport(&app, &doc, viewport);
            app.set_status_right(
                if next_val {
                    "Two-Up facing pages enabled"
                } else {
                    "Single page view enabled"
                }
                .into(),
            );
        });
    }
    {
        let weak = app.as_weak();
        let state = Rc::clone(state);
        fmt.on_update_toc(move || {
            if let Some(app) = weak.upgrade() {
                outline::update_toc(&app, &state);
            }
        });
    }
    {
        let weak = app.as_weak();
        let state = Rc::clone(state);
        fmt.on_insert_equation(move |latex| {
            let Some(app) = weak.upgrade() else { return };
            let expr = if latex.trim().is_empty() {
                "E = mc^2"
            } else {
                latex.as_str()
            };
            let mut next = state.current.borrow().clone();
            let offset = next.selection().focus;
            if next.insert_equation_block(offset, expr).is_ok() {
                let _ = apply_with_history(&app, &state, next, HistoryKind::DocumentAction);
                app.set_status_right("Inserted equation".into());
            }
        });
    }
    // Keep render_text module import clean via equation block helper check.
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::actions_tests::{test_state, text_document};
    use loom_desktop::ScriptedFileDialogs;

    #[test]
    fn highlight_and_spacing_and_equation_mutate_document() {
        let (app, state) = test_state(
            text_document("Hello world"),
            Rc::new(ScriptedFileDialogs::new([], [])),
        );
        wire(&app, &state);

        let fmt = app.global::<WriterFormatState>();
        fmt.invoke_select_highlight_color("#FEF08A".into());
        assert_eq!(
            state.current.borrow().blocks[0].runs[0]
                .style
                .background
                .as_deref(),
            Some("#FEF08AFF")
        );

        assert!(fmt.invoke_apply_space_before("18".into()));
        assert_eq!(state.current.borrow().blocks[0].style.space_before, 18.0);
        fmt.invoke_toggle_keep_with_next();
        assert!(state.current.borrow().blocks[0].layout_flags.keep_with_next);

        fmt.invoke_select_column_count(1);
        assert_eq!(
            state.current.borrow().layout_settings.columns,
            ColumnCount::TwoColumns
        );

        fmt.invoke_insert_equation("\\alpha + \\beta^2".into());
        assert!(state
            .current
            .borrow()
            .blocks
            .iter()
            .any(|b| b.equation.is_some()));
    }
}
