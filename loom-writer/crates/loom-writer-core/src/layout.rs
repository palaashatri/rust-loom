//! Deterministic pagination and page geometry.
//!
//! Wrapping a block into lines is the expensive part of laying out a
//! document, and a keystroke changes one block. Wrapped lines are therefore
//! cached per block and revalidated by comparing the block's text, runs, font
//! size and wrap width, so an edit re-wraps only the paragraph it touched while
//! pagination and geometry stay cheap arithmetic over the cached lines.
//!
//! [`DocumentFlow`] is the whole-document pagination in viewport coordinates.
//! It can answer for just the pages near the viewport, which is what the editor
//! projects, instead of materialising every page of a long document.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

use loom_text::StyleRun;

mod footnote_layout;
pub(crate) use footnote_layout::{inline_advances_for_block, inline_advances_for_table_cell};
mod metrics;
mod placement;
mod selection;
mod shaped_line;
mod wrap_exclusion;
pub use footnote_layout::{FootnoteLinePlacement, FootnoteReferencePlacement};
pub(crate) use metrics::{block_bidi_runs, block_positions};
use placement::{Placer, Segment};
use selection::{floor_in_blocks, merge_selection_rects, rects_for_lines};
pub use shaped_line::shape_wrapped_block_lines;
pub(crate) use shaped_line::shape_wrapped_block_lines_with_inline_advances;
pub(crate) use shaped_line::{parse_rgba, shape_block_line, shape_block_lines};
pub use shaped_line::{
    shape_text_line, WriterCaretStop, WriterPaintedRun, WriterSelectionSpan, WriterShapedVisualLine,
};

use crate::text_metrics::bidi::BidiRuns;
use crate::text_metrics::justification::{line_geometry_with_measure, measure_block};
use crate::text_metrics::LineMeasure;
use crate::{
    DocumentPage, LayoutFragment, PageFragment, PageLayout, PageRect, PageStyle, PageViewport,
    RichBlock, SelectionRect, TextSelection, VisibleRange, WriterDocument, PAGE_GAP_PT,
};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct InlineAdvance {
    pub(crate) offset: usize,
    pub(crate) width_pt: f32,
}

#[derive(Debug, Clone, PartialEq)]
struct WrappedLine {
    start: usize,
    end: usize,
    advance_pt: f32,
    x_offset_pt: f32,
    shaped_line: Option<Arc<WriterShapedVisualLine>>,
}

struct CachedBlock {
    graphemes: usize,
    /// The font catalogue the measurement was made against.
    epoch: u64,
    font_bits: u32,
    width_bits: u32,
    kind: String,
    text: String,
    runs: Vec<StyleRun>,
    direction: loom_text::ParagraphDirection,
    alignment: loom_text::Alignment,
    first_line_indent_bits: u32,
    /// Where every grapheme of the text sits, independent of the wrap width.
    measure: Rc<LineMeasure>,
    /// Paragraph bidi levels, shared by every wrapped line of this block.
    bidi_runs: Option<Rc<BidiRuns>>,
    lines: Rc<[WrappedLine]>,
    words: usize,
    chars: usize,
    line_height_pt: f32,
    seen: u64,
}

/// What the cache knows about one block.
#[derive(Clone)]
struct BlockInfo {
    lines: Rc<[WrappedLine]>,
    words: usize,
    chars: usize,
    graphemes: usize,
    line_height_pt: f32,
}

#[derive(Default)]
struct WrapCache {
    blocks: HashMap<u64, CachedBlock>,
    generation: u64,
}

thread_local! {
    static WRAP_CACHE: RefCell<WrapCache> = RefCell::new(WrapCache::default());
}

/// Wrapped lines and text counts for one block, from the cache when the block
/// has not changed since it was last wrapped at this size and width.
fn wrapped(block: &RichBlock, font_size: f32, width: f32) -> BlockInfo {
    wrapped_with_first_line_indent(block, font_size, width, 0.0)
}

fn wrapped_with_first_line_indent(
    block: &RichBlock,
    font_size: f32,
    width: f32,
    first_line_indent: f32,
) -> BlockInfo {
    WRAP_CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        let generation = cache.generation;
        let text = block.text.as_str();
        let (font_bits, width_bits) = (font_size.to_bits(), width.to_bits());
        let first_line_indent_bits = first_line_indent.to_bits();
        let epoch = crate::fonts::font_epoch();
        // The grapheme positions depend on the text, runs and size only, so a
        // block that is re-wrapped at a new width keeps them.
        let mut reusable: Option<Rc<LineMeasure>> = None;
        let mut reusable_bidi: Option<Option<Rc<BidiRuns>>> = None;
        if let Some(hit) = cache.blocks.get_mut(&block.id) {
            if hit.epoch == epoch
                && hit.font_bits == font_bits
                && hit.text == text
                && hit.runs == block.runs
                && hit.kind == block.kind
                && hit.direction == block.style.direction
                && hit.alignment == block.style.alignment
                && hit.first_line_indent_bits == first_line_indent_bits
            {
                if hit.width_bits == width_bits {
                    hit.seen = generation;
                    return BlockInfo {
                        lines: hit.lines.clone(),
                        words: hit.words,
                        chars: hit.chars,
                        graphemes: hit.graphemes,
                        line_height_pt: hit.line_height_pt,
                    };
                }
                reusable = Some(hit.measure.clone());
                reusable_bidi = Some(hit.bidi_runs.clone());
            }
        }
        #[cfg(test)]
        WRAP_MISSES.with(|misses| misses.set(misses.get() + 1));
        let measure = reusable.unwrap_or_else(|| Rc::new(measure_block(block, font_size)));
        let bidi_runs = reusable_bidi
            .unwrap_or_else(|| BidiRuns::with_direction(text, block.style.direction).map(Rc::new));
        // A table is one line per row: its cells are drawn in columns, not wrapped.
        let measured_lines: Vec<((usize, usize), Option<WriterShapedVisualLine>)> =
            if block.kind == crate::TABLE_BLOCK_KIND {
                crate::tables::table_row_spans(text)
                    .into_iter()
                    .map(|span| (span, None))
                    .collect()
            } else if first_line_indent.abs() > f32::EPSILON && !text.is_empty() {
                let first_width = (width - first_line_indent).max(1.0);
                let first_end = shape_wrapped_block_lines(block, font_size, first_width)
                    .and_then(|v| v.into_iter().next().map(|(r, _)| r.end))
                    .or_else(|| {
                        measure
                            .wrap(text, first_width)
                            .into_iter()
                            .next()
                            .map(|(_, e)| e)
                    })
                    .unwrap_or(text.len())
                    .clamp(text.chars().next().map_or(0, char::len_utf8), text.len());
                let mut ranges = Vec::with_capacity(2);
                ranges.push(0..first_end);
                if first_end < text.len() {
                    let rem = &text[first_end..];
                    let mut rem_block = RichBlock::new(block.id, block.kind.as_str(), rem);
                    rem_block.style = block.style.clone();
                    rem_block.runs = block
                        .runs
                        .iter()
                        .filter_map(|r| {
                            if r.end <= first_end {
                                return None;
                            }
                            let mut cloned = r.clone();
                            cloned.start = r.start.saturating_sub(first_end);
                            cloned.end = r.end.saturating_sub(first_end).min(rem.len());
                            (cloned.start < cloned.end).then_some(cloned)
                        })
                        .collect();
                    if let Some(rest) = shape_wrapped_block_lines(&rem_block, font_size, width) {
                        for (r, _) in rest {
                            ranges.push((first_end + r.start)..(first_end + r.end));
                        }
                    } else {
                        let rem_measure = measure_block(&rem_block, font_size);
                        for (s, e) in rem_measure.wrap(rem, width) {
                            ranges.push((first_end + s)..(first_end + e));
                        }
                    }
                }
                let mut out = Vec::with_capacity(ranges.len());
                let first_shaped = shape_block_lines(block, &ranges[..1], font_size, first_width);
                out.push((
                    (ranges[0].start, ranges[0].end),
                    first_shaped.into_iter().next().flatten(),
                ));
                if ranges.len() > 1 {
                    let rest_shaped = shape_block_lines(block, &ranges[1..], font_size, width);
                    for (r, s) in ranges[1..].iter().zip(rest_shaped) {
                        out.push(((r.start, r.end), s));
                    }
                }
                out
            } else if let Some(shaped) = shape_wrapped_block_lines(block, font_size, width) {
                shaped
                    .into_iter()
                    .map(|(range, line)| ((range.start, range.end), line))
                    .collect()
            } else {
                let spans: Vec<(usize, usize)> = measure.wrap(text, width).into_iter().collect();
                let line_ranges: Vec<_> = spans.iter().map(|(start, end)| *start..*end).collect();
                shape_block_lines(block, &line_ranges, font_size, width)
                    .into_iter()
                    .zip(spans)
                    .map(|(line, span)| (span, line))
                    .collect()
            };
        let lines: Vec<WrappedLine> = measured_lines
            .into_iter()
            .enumerate()
            .map(|(line_idx, ((start, end), shaped_line))| {
                let shaped_line = shaped_line.map(Arc::new);
                WrappedLine {
                    start,
                    end,
                    advance_pt: shaped_line
                        .as_ref()
                        .map_or_else(|| measure.advance(start, end), |line| line.width_pt()),
                    x_offset_pt: if line_idx == 0 && block.kind != crate::TABLE_BLOCK_KIND {
                        first_line_indent
                    } else {
                        0.0
                    },
                    shaped_line,
                }
            })
            .collect();
        let line_height_pt = lines
            .iter()
            .filter_map(|line| line.shaped_line.as_deref())
            .map(|line| line.ascent_pt() + line.descent_pt() + line.line_gap_pt())
            .fold(0.0, f32::max);
        let lines: Rc<[WrappedLine]> = lines.into();
        let (mut words, mut chars) = (0, 0);
        crate::tables::for_each_counted_text(block, |part| {
            words += part.split_whitespace().count();
            chars += part.chars().count();
        });
        let graphemes = crate::grapheme_count(text);
        cache.blocks.insert(
            block.id,
            CachedBlock {
                epoch,
                font_bits,
                width_bits,
                kind: block.kind.clone(),
                text: text.to_string(),
                runs: block.runs.clone(),
                direction: block.style.direction,
                alignment: block.style.alignment,
                first_line_indent_bits,
                measure,
                bidi_runs,
                lines: lines.clone(),
                words,
                chars,
                graphemes,
                line_height_pt,
                seen: generation,
            },
        );
        BlockInfo {
            lines,
            words,
            chars,
            graphemes,
            line_height_pt,
        }
    })
}

fn wrapped_with_inline_advances(
    block: &RichBlock,
    font_size: f32,
    width: f32,
    inline_advances: &[InlineAdvance],
) -> BlockInfo {
    if inline_advances.is_empty() {
        return wrapped(block, font_size, width);
    }
    let base = wrapped(block, font_size, width);
    let Some(shaped) =
        shape_wrapped_block_lines_with_inline_advances(block, font_size, width, inline_advances)
    else {
        let mut lines = base.lines.to_vec();
        for line in &mut lines {
            line.advance_pt += inline_advances
                .iter()
                .filter(|advance| advance.offset > line.start && advance.offset <= line.end)
                .map(|advance| advance.width_pt)
                .sum::<f32>();
        }
        return BlockInfo {
            lines: lines.into(),
            ..base
        };
    };
    let lines = shaped
        .into_iter()
        .map(|(range, shaped_line)| WrappedLine {
            start: range.start,
            end: range.end,
            advance_pt: shaped_line.as_ref().map_or(0.0, |line| line.width_pt()),
            x_offset_pt: 0.0,
            shaped_line: shaped_line.map(Arc::new),
        })
        .collect::<Vec<_>>();
    let line_height_pt = lines
        .iter()
        .filter_map(|line| line.shaped_line.as_deref())
        .map(|line| line.ascent_pt() + line.descent_pt() + line.line_gap_pt())
        .fold(base.line_height_pt, f32::max);
    BlockInfo {
        lines: lines.into(),
        line_height_pt,
        ..base
    }
}

fn wrapped_document_block(
    doc: &WriterDocument,
    block: &RichBlock,
    font_size: f32,
    width: f32,
    first_line_indent: f32,
) -> BlockInfo {
    if block.kind == crate::TABLE_BLOCK_KIND {
        return wrapped_with_first_line_indent(block, font_size, width, 0.0);
    }
    let advances = footnote_layout::inline_advances_for_block(doc, block.id, font_size);
    if advances.is_empty() {
        return wrapped_with_first_line_indent(block, font_size, width, first_line_indent);
    }
    let mut info = wrapped_with_inline_advances(block, font_size, width, &advances);
    if first_line_indent.abs() > f32::EPSILON {
        let mut lines: Vec<WrappedLine> = info.lines.iter().cloned().collect();
        if let Some(first) = lines.first_mut() {
            first.x_offset_pt = first_line_indent;
        }
        info.lines = lines.into();
    }
    info
}

fn wrap_block_with_exclusions(
    doc: &WriterDocument,
    block: &RichBlock,
    font_size: f32,
    col_width: f32,
    est_h: f32,
    start_y: f32,
    exclusions: &[wrap_exclusion::ExclusionRect],
) -> BlockInfo {
    let text = block.text.as_str();
    let any_active = !text.is_empty()
        && exclusions
            .iter()
            .any(|e| e.y_pt + e.height_pt + e.margins.bottom_pt > start_y);
    if !any_active {
        return wrapped_document_block(doc, block, font_size, col_width, 0.0);
    }

    let mut ranges: Vec<Range<usize>> = Vec::new();
    let mut cursor = 0usize;
    let mut cur_y = start_y;
    while cursor < text.len() {
        let (_, mut avail, push_below) =
            wrap_exclusion::compute_line_span(exclusions, cur_y, est_h, col_width);
        if let Some(pb) = push_below {
            if pb > cur_y {
                cur_y = pb;
                avail = wrap_exclusion::compute_line_span(exclusions, cur_y, est_h, col_width).1;
            }
        }
        let rem = &text[cursor..];
        let mut slice_block = RichBlock::new(block.id, block.kind.as_str(), rem);
        slice_block.style = block.style.clone();
        slice_block.runs = block
            .runs
            .iter()
            .filter_map(|r| {
                if r.end <= cursor {
                    return None;
                }
                let mut cloned = r.clone();
                cloned.start = r.start.saturating_sub(cursor);
                cloned.end = r.end.saturating_sub(cursor).min(rem.len());
                (cloned.start < cloned.end).then_some(cloned)
            })
            .collect();
        let slice_info = wrapped(&slice_block, font_size, avail);
        let mut step = slice_info.lines.first().map_or(rem.len(), |l| l.end);
        if step == 0 {
            step = rem.chars().next().map_or(0, char::len_utf8);
        }
        ranges.push(cursor..cursor + step);
        cursor += step;
        cur_y += est_h;
    }

    let base = wrapped(block, font_size, col_width);
    let shaped = shape_block_lines(block, &ranges, font_size, col_width);
    let lines: Vec<WrappedLine> = ranges
        .into_iter()
        .zip(shaped)
        .map(|(range, shaped_line)| {
            let shaped_line = shaped_line.map(Arc::new);
            let advance_pt = shaped_line.as_ref().map_or(0.0, |l| l.width_pt());
            WrappedLine {
                start: range.start,
                end: range.end,
                advance_pt,
                x_offset_pt: 0.0,
                shaped_line,
            }
        })
        .collect();
    let line_height_pt = lines
        .iter()
        .filter_map(|line| line.shaped_line.as_deref())
        .map(|line| line.ascent_pt() + line.descent_pt() + line.line_gap_pt())
        .fold(base.line_height_pt, f32::max);
    BlockInfo {
        lines: lines.into(),
        line_height_pt,
        ..base
    }
}

/// Start a pass over a document's blocks and, after a pass, drop entries for
/// blocks that no longer exist.
fn begin_pass() {
    WRAP_CACHE.with(|cache| cache.borrow_mut().generation += 1);
}

fn end_pass(block_count: usize) {
    WRAP_CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        if cache.blocks.len() > block_count * 2 + 256 {
            let generation = cache.generation;
            cache.blocks.retain(|_, block| block.seen == generation);
        }
    });
}

/// One wrapped line placed on a page.
#[derive(Debug, Clone, PartialEq)]
pub struct FlowLine {
    /// Index of the source block in the document.
    pub block_index: usize,
    /// First UTF-8 byte of the line in its block.
    pub start: usize,
    /// Exclusive last UTF-8 byte of the line in its block.
    pub end: usize,
    /// Offset of the line's first byte in the editor text stream.
    pub global_start: usize,
    /// Zero-based page the line sits on.
    pub page: usize,
    /// Line bounds in viewport coordinates.
    pub bounds: PageRect,
    /// Horizontal offset in points from the column left edge (for wrapped-image exclusion).
    pub x_offset_pt: f32,
    /// Shared shaped line geometry and paint runs, if all faces were resolved.
    pub shaped_line: Option<Arc<WriterShapedVisualLine>>,
}

impl FlowLine {
    fn global_end(&self) -> usize {
        self.global_start + (self.end - self.start)
    }
}

/// The height of one text line of `block`. A table's rows are drawn taller than
/// a line of body text (cell padding), so its lines reserve the row height the
/// page draws and whatever follows the table starts below it.
pub(crate) fn text_line_height(style: &PageStyle, block: &RichBlock) -> f32 {
    let base = if block.kind == crate::TABLE_BLOCK_KIND {
        crate::table_row_height(style, crate::table_line_count(block.text.as_str()))
    } else {
        crate::line_pitch(&block.runs, style.font_size_for_kind(block.kind.as_str()))
            * style.line_height
    };
    base * line_spacing_factor(block)
}

/// The block's line spacing relative to the default paragraph spacing, so a
/// paragraph at the default spacing keeps the page's own line height.
pub(crate) fn line_spacing_factor(block: &RichBlock) -> f32 {
    let factor = block.style.line_spacing / loom_text::ParagraphStyle::default().line_spacing;
    if factor.is_finite() && factor > 0.0 {
        factor
    } else {
        1.0
    }
}

/// Room a list item keeps to the left of its text for its marker, in ems of the
/// item's font. Three digits and the gap after them fit in it.
const LIST_MARKER_ROOM_EMS: f32 = 2.5;

impl RichBlock {
    /// Points the block's lines are indented from the left margin: its left
    /// indent plus its list level's indent, never negative and never so large
    /// that the column closes. The PDF export indents from this; the editor
    /// also reserves [`Self::list_marker_room_pt`] for a list item's marker.
    pub fn left_indent_pt(&self, style: &PageStyle) -> f32 {
        let usable = style.width_pt - style.margin_left_pt - style.margin_right_pt;
        let indent = if self.style.left_indent.is_finite() {
            self.style.left_indent
        } else {
            0.0
        };
        (indent + self.list_indent_pt()).clamp(0.0, (usable - 1.0).max(0.0))
    }

    /// The room a list item keeps to the left of its text in the editor, for
    /// its marker: the marker is drawn in that room, so the item's text starts
    /// right of the body column. Other blocks keep no room.
    pub fn list_marker_room_pt(&self, style: &PageStyle) -> f32 {
        if crate::list_levels::is_list_kind(&self.kind) {
            style.font_size_for_kind(self.kind.as_str()) * LIST_MARKER_ROOM_EMS
        } else {
            0.0
        }
    }

    /// Points from the left margin to where the block's text starts in the
    /// editor: its [`Self::left_indent_pt`] plus its marker room, never so large
    /// that the column closes. Lines, the caret and the wrap all start here.
    pub fn text_start_pt(&self, style: &PageStyle) -> f32 {
        let usable = style.width_pt - style.margin_left_pt - style.margin_right_pt;
        (self.left_indent_pt(style) + self.list_marker_room_pt(style))
            .clamp(0.0, (usable - 1.0).max(0.0))
    }

    /// The width the block's lines wrap and align to: the text column less
    /// its text start.
    pub fn text_column_width(&self, style: &PageStyle) -> f32 {
        let usable = style.width_pt - style.margin_left_pt - style.margin_right_pt;
        (usable - self.text_start_pt(style)).max(1.0)
    }

    /// First-line indent in points relative to [`Self::text_start_pt`], supporting
    /// both positive paragraph indents and negative hanging indents.
    pub fn first_line_indent_pt(&self, style: &PageStyle) -> f32 {
        if self.kind == crate::TABLE_BLOCK_KIND
            || self.is_image()
            || !self.style.first_line_indent.is_finite()
        {
            return 0.0;
        }
        let min_fli = -self.text_start_pt(style);
        let max_fli = (self.text_column_width(style) - 1.0).max(0.0);
        self.style.first_line_indent.clamp(min_fli, max_fli)
    }
}

struct Pagination {
    lines: Vec<FlowLine>,
    page_lines: Vec<Range<usize>>,
    block_starts: Vec<usize>,
    footnote_references: Vec<FootnoteReferencePlacement>,
    footnote_lines: Vec<FootnoteLinePlacement>,
}

fn invalid_style(style: &PageStyle) -> bool {
    !style.width_pt.is_finite()
        || !style.height_pt.is_finite()
        || !style.body_font_size_pt.is_finite()
        || !style.line_height.is_finite()
        || style.width_pt <= style.margin_left_pt + style.margin_right_pt
        || style.height_pt <= style.margin_top_pt + style.margin_bottom_pt
        || style.body_font_size_pt <= 0.0
        || style.line_height <= 0.0
}

fn invalid_viewport(viewport: &PageViewport) -> bool {
    !viewport.width.is_finite()
        || !viewport.height.is_finite()
        || !viewport.zoom.is_finite()
        || !viewport.scroll_x.is_finite()
        || !viewport.scroll_y.is_finite()
        || viewport.width <= 0.0
        || viewport.height <= 0.0
        || viewport.zoom <= 0.0
}

impl WriterDocument {
    fn pagination(&self, style: &PageStyle) -> Result<Pagination, String> {
        if invalid_style(style) {
            return Err("page style has invalid geometry".into());
        }
        let usable_width = style.width_pt - style.margin_left_pt - style.margin_right_pt;
        let usable_height = style.height_pt - style.margin_top_pt - style.margin_bottom_pt;
        let body_line = style.body_font_size_pt * style.line_height;
        let col_count = self.layout_settings.columns.count().max(1);
        let col_gap = if col_count > 1 {
            self.layout_settings.column_gap_pt.max(0.0)
        } else {
            0.0
        };
        let column_usable_width = self
            .layout_settings
            .column_config()
            .calculate_column_width(usable_width);
        begin_pass();
        let mut placer =
            Placer::with_columns(column_usable_width, usable_height, col_count, col_gap);
        let mut block_starts = Vec::with_capacity(self.blocks.len());
        let mut block_start = 0usize;
        for (block_index, block) in self.blocks.iter().enumerate() {
            block_starts.push(block_start);
            if block.layout_flags.page_break_before && placer.has_content() {
                placer.next_page();
            }
            if block.style.space_before.is_finite()
                && block.style.space_before > 0.0
                && placer.used > 0.0
            {
                if placer.used + block.style.space_before <= usable_height {
                    placer.used += block.style.space_before;
                } else {
                    placer.next_column_or_page();
                }
            }
            // Pagination must use the same block metrics as the geometry: a
            // heading has wider glyphs and a taller line box than body text.
            let font_size = style.font_size_for_kind(block.kind.as_str());
            let picture = block.object_display_size(column_usable_width, usable_height);
            let col_width = if col_count > 1 {
                (column_usable_width - block.text_start_pt(style)).max(1.0)
            } else {
                block.text_column_width(style)
            };
            let info = if !placer.exclusions.is_empty()
                && picture.is_none()
                && block.kind != crate::TABLE_BLOCK_KIND
            {
                let est_h = text_line_height(style, block);
                wrap_block_with_exclusions(
                    self,
                    block,
                    font_size,
                    col_width,
                    est_h,
                    placer.used,
                    &placer.exclusions,
                )
            } else {
                wrapped_document_block(
                    self,
                    block,
                    font_size,
                    col_width,
                    block.first_line_indent_pt(style),
                )
            };
            if let Some(image) = block.image.as_ref() {
                if let Some(wrap) = image
                    .wrap
                    .filter(|w| w.mode != loom_objects::ImageWrapMode::Inline)
                {
                    placer.flush_pending_break();
                    let rect = wrap_exclusion::compute_floating_image_rect(
                        image,
                        &wrap,
                        usable_width,
                        usable_height,
                        placer.used,
                    );
                    if matches!(
                        wrap.mode,
                        loom_objects::ImageWrapMode::Square
                            | loom_objects::ImageWrapMode::Tight
                            | loom_objects::ImageWrapMode::TopAndBottom
                    ) {
                        placer.exclusions.push(wrap_exclusion::ExclusionRect {
                            x_pt: rect.0,
                            y_pt: rect.1,
                            width_pt: rect.2,
                            height_pt: rect.3,
                            mode: wrap.mode,
                            side: wrap.side,
                            margins: wrap.margins,
                        });
                    }
                    if let Some(first_line) = info.lines.first() {
                        placer.place_floating_image(block_index, block_start, first_line, rect);
                    }
                    block_start += block.text.len_bytes() + 1;
                    continue;
                }
            }
            // Typed table cells may wrap and carry larger run metrics than the
            // table's flat editor text can express. Keep one reserved height
            // per typed row, falling back only when shaping itself is refused;
            // the projection reports that refusal visibly.
            let table_row_heights = if block.kind == crate::TABLE_BLOCK_KIND {
                block.typed_table().and_then(|table| {
                    crate::measure_table_row_geometry_with_footnotes(
                        self,
                        block.id,
                        table,
                        block.text_column_width(style),
                        crate::TABLE_CELL_BASE_FONT_SIZE_PT,
                    )
                    .ok()
                    .filter(|geometry| geometry.row_heights_pt().len() == info.lines.len())
                    .map(|geometry| geometry.row_heights_pt().to_vec())
                })
            } else {
                None
            };
            let line_height = picture.map_or_else(
                || text_line_height(style, block).max(info.line_height_pt),
                |(_, h)| h,
            );
            if (block.kind.starts_with("heading") || block.layout_flags.keep_with_next)
                && placer.has_content()
            {
                // A heading (or keep-with-next paragraph) stays with the start of the next block.
                let own = info.lines.len() as f32 * line_height;
                let mut used = placer.used + own;
                if used + body_line <= usable_height + f32::EPSILON {
                    used += body_line;
                }
                if let Some(next) = self.blocks.get(block_index + 1) {
                    let next_size = style.font_size_for_kind(next.kind.as_str());
                    let next_col_w = if col_count > 1 {
                        (column_usable_width - next.text_start_pt(style)).max(1.0)
                    } else {
                        next.text_column_width(style)
                    };
                    let next_lines = wrapped_document_block(
                        self,
                        next,
                        next_size,
                        next_col_w,
                        next.first_line_indent_pt(style),
                    );
                    let next_height = next
                        .object_display_size(column_usable_width, usable_height)
                        .map_or(text_line_height(style, next), |(_, h)| h);
                    let wanted = if next_lines.lines.len() >= 3 { 2 } else { 1 };
                    let mut probe = Placer::new(column_usable_width, usable_height);
                    probe.used = used;
                    if !probe.fits(wanted, next_height) {
                        placer.next_column_or_page();
                    }
                }
            }
            let text = block.text.as_str();
            let controlled = picture.is_none() && block.kind != crate::TABLE_BLOCK_KIND;
            let mut segment_start = 0usize;
            for (index, line) in info.lines.iter().enumerate() {
                let breaks = text[line.start..line.end].ends_with('\u{c}');
                if breaks || index + 1 == info.lines.len() {
                    let line_heights = table_row_heights
                        .as_ref()
                        .map(|heights| &heights[segment_start..=index]);
                    placer.place(&Segment {
                        block_index,
                        block_start,
                        lines: &info.lines[segment_start..=index],
                        line_height,
                        line_heights,
                        fixed_width: picture.map(|(w, _)| w),
                        controlled,
                        break_after: breaks,
                    });
                    segment_start = index + 1;
                }
            }
            // Keep paragraph spacing only when the next line also fits.
            if let Some(next) = self
                .blocks
                .get(block_index + 1)
                .filter(|_| placer.used > 0.0)
            {
                let next_size = style.font_size_for_kind(next.kind.as_str());
                let next_col_w = if col_count > 1 {
                    (column_usable_width - next.text_start_pt(style)).max(1.0)
                } else {
                    next.text_column_width(style)
                };
                let next_info = wrapped_document_block(
                    self,
                    next,
                    next_size,
                    next_col_w,
                    next.first_line_indent_pt(style),
                );
                let next_height = next
                    .object_display_size(usable_width, usable_height)
                    .map_or_else(
                        || text_line_height(style, next).max(next_info.line_height_pt),
                        |(_, height)| height,
                    );
                let next_height = if next.kind == crate::TABLE_BLOCK_KIND {
                    next.typed_table()
                        .and_then(|table| {
                            crate::measure_table_row_geometry_with_footnotes(
                                self,
                                next.id,
                                table,
                                next.text_column_width(style),
                                crate::TABLE_CELL_BASE_FONT_SIZE_PT,
                            )
                            .ok()
                        })
                        .and_then(|geometry| geometry.row_heights_pt().first().copied())
                        .unwrap_or(next_height)
                } else {
                    next_height
                };
                let space_after_delta = if block.style.space_after.is_finite()
                    && (block.style.space_after - 8.0).abs() > f32::EPSILON
                {
                    (body_line + (block.style.space_after - 8.0)).max(0.0)
                } else {
                    body_line
                };
                if placer.used + space_after_delta + next_height <= usable_height + f32::EPSILON {
                    placer.used += space_after_delta;
                }
            }
            block_start += block.text.len_bytes() + 1;
        }
        let (lines, page_lines) = placer.finish();
        end_pass(self.blocks.len());
        let (lines, page_lines, footnote_references, footnote_lines) =
            footnote_layout::paginate(self, style, lines, page_lines, &block_starts)?;
        Ok(Pagination {
            lines,
            page_lines,
            block_starts,
            footnote_references,
            footnote_lines,
        })
    }

    /// Deterministically paginates text using conservative font metrics.
    ///
    /// This is a reference CPU layout used for previews and tests. The future
    /// shaping engine can replace it while preserving this page-fragment API.
    pub fn paginate(&self, style: &PageStyle) -> Result<Vec<DocumentPage>, String> {
        let pagination = self.pagination(style)?;
        Ok(pagination
            .page_lines
            .iter()
            .enumerate()
            .map(|(index, range)| DocumentPage {
                index,
                fragments: pagination.lines[range.clone()]
                    .iter()
                    .map(|line| {
                        let block = &self.blocks[line.block_index];
                        PageFragment {
                            block_id: block.id,
                            start: line.start,
                            end: line.end,
                            text: block.text.as_str()[line.start..line.end].to_string(),
                        }
                    })
                    .collect(),
            })
            .collect())
    }

    /// Paginate and place every line in viewport coordinates without copying
    /// any text. Cheap enough to run per edit: see the module notes.
    pub fn flow(&self, style: &PageStyle, viewport: PageViewport) -> Result<DocumentFlow, String> {
        if invalid_viewport(&viewport) {
            return Err("page viewport has invalid geometry".into());
        }
        let Pagination {
            mut lines,
            page_lines,
            block_starts,
            footnote_references,
            footnote_lines,
        } = self.pagination(style)?;
        let zoom = viewport.zoom;
        let scroll_x = viewport.scroll_x.max(0.0);
        let scroll_y = viewport.scroll_y.max(0.0);
        let page_width = style.width_pt * zoom;
        let page_height = style.height_pt * zoom;
        let page_gap = PAGE_GAP_PT * zoom;
        let body_line_height = style.body_font_size_pt * style.line_height * zoom;
        let usable_width = style.width_pt - style.margin_left_pt - style.margin_right_pt;
        let usable_height = style.height_pt - style.margin_top_pt - style.margin_bottom_pt;

        let mut page_bounds = Vec::with_capacity(page_lines.len());
        for (index, range) in page_lines.iter().enumerate() {
            let page_x = ((viewport.width - page_width) / 2.0).max(0.0) - scroll_x;
            let page_y = index as f32 * (page_height + page_gap) - scroll_y;
            page_bounds.push(PageRect {
                x: page_x,
                y: page_y,
                width: page_width,
                height: page_height,
            });
            let content_x = page_x + style.margin_left_pt * zoom;
            let mut line_y = page_y + style.margin_top_pt * zoom;
            let mut prev_placed_y = 0.0f32;
            let mut prev_x_off = 0.0f32;
            for at in range.clone() {
                let block = &self.blocks[lines[at].block_index];
                let line = &lines[at];
                let shaped_height = line.shaped_line.as_ref().map_or(0.0, |shaped| {
                    shaped.ascent_pt() + shaped.descent_pt() + shaped.line_gap_pt()
                });
                let reserved_height_pt = line.bounds.height;
                let object_size = block.object_display_size(usable_width, usable_height);
                let line_height = object_size.map_or_else(
                    || {
                        let base_height = if block.kind == crate::TABLE_BLOCK_KIND
                            && block.typed_table().is_some()
                        {
                            reserved_height_pt
                        } else {
                            reserved_height_pt.max(text_line_height(style, block))
                        };
                        base_height.max(shaped_height)
                    },
                    |(_, h)| h,
                ) * zoom;
                let geometry = line_geometry_with_measure(
                    block,
                    line.start..line.end,
                    &block_positions(block, style.font_size_for_kind(block.kind.as_str())),
                    block.text_column_width(style),
                    block.style.alignment.resolve(block.text.as_str())
                        == loom_text::Alignment::Justify,
                );
                let width = object_size.map_or_else(
                    || {
                        line.shaped_line.as_ref().map_or_else(
                            || {
                                if geometry.gaps.is_empty() {
                                    line.bounds.width * zoom
                                } else {
                                    geometry.width * zoom
                                }
                            },
                            |shaped| shaped.width_pt() * zoom,
                        )
                    },
                    |(width, _)| width * zoom,
                );
                let is_floating_image = block
                    .image
                    .as_ref()
                    .and_then(|img| img.wrap)
                    .is_some_and(|w| w.mode != loom_objects::ImageWrapMode::Inline);
                if is_floating_image {
                    lines[at].bounds = PageRect {
                        x: content_x + lines[at].bounds.x * zoom,
                        y: page_y + (style.margin_top_pt + lines[at].bounds.y) * zoom,
                        width: lines[at].bounds.width * zoom,
                        height: lines[at].bounds.height * zoom,
                    };
                    continue;
                }
                if lines[at].bounds.y > 0.0 {
                    let line_top = page_y + (style.margin_top_pt + lines[at].bounds.y) * zoom;
                    if (self.layout_settings.columns.count().max(1) > 1
                        && (lines[at].bounds.y < prev_placed_y
                            || line.x_offset_pt > prev_x_off + 1.0))
                        || line_top > line_y
                    {
                        line_y = line_top;
                    }
                    prev_placed_y = lines[at].bounds.y;
                    prev_x_off = line.x_offset_pt;
                }
                lines[at].bounds = PageRect {
                    x: content_x + (block.text_start_pt(style) + line.x_offset_pt) * zoom,
                    y: line_y,
                    width,
                    height: line_height,
                };
                line_y += line_height;
                if at + 1 < range.end && lines[at + 1].block_index != lines[at].block_index {
                    let next_line_height = lines[at + 1].bounds.height * zoom;
                    let body_bottom = page_y + (style.height_pt - style.margin_bottom_pt) * zoom;
                    if line_y + body_line_height + next_line_height <= body_bottom + f32::EPSILON {
                        line_y += body_line_height;
                    }
                }
            }
        }
        let footnote_lines = footnote_lines
            .into_iter()
            .map(|mut line| {
                let page = page_bounds[line.page];
                let local = |rect: &mut PageRect| {
                    rect.x = page.x + rect.x * zoom;
                    rect.y = page.y + rect.y * zoom;
                    rect.width *= zoom;
                    rect.height *= zoom;
                };
                local(&mut line.number_bounds);
                local(&mut line.text_bounds);
                line
            })
            .collect();
        Ok(DocumentFlow {
            style: style.clone(),
            lines,
            page_lines,
            page_bounds,
            block_starts,
            footnote_references,
            footnote_lines,
            zoom,
            scroll_x,
            scroll_y,
            viewport_width: viewport.width,
            viewport_height: viewport.height,
        })
    }

    /// Build a page-and-viewport projection from the same fragments returned
    /// by [`Self::paginate`]. Geometry is deterministic and does not depend on
    /// a window or renderer, which keeps selection and scroll tests faithful
    /// to the editor's page model.
    pub fn layout(&self, style: &PageStyle, viewport: PageViewport) -> Result<PageLayout, String> {
        let flow = self.flow(style, viewport)?;
        let viewport_rect = PageRect {
            x: 0.0,
            y: 0.0,
            width: viewport.width,
            height: viewport.height,
        };
        let mut pages = Vec::with_capacity(flow.page_lines.len());
        let mut fragments = Vec::with_capacity(flow.lines.len());
        let mut visible_ranges = Vec::new();
        for (index, range) in flow.page_lines.iter().enumerate() {
            let mut page_fragments = Vec::with_capacity(range.len());
            for line in &flow.lines[range.clone()] {
                let block = &self.blocks[line.block_index];
                let text = block.text.as_str()[line.start..line.end].to_string();
                page_fragments.push(PageFragment {
                    block_id: block.id,
                    start: line.start,
                    end: line.end,
                    text: text.clone(),
                });
                if line.bounds.intersects(viewport_rect) {
                    visible_ranges.push(VisibleRange {
                        page_index: line.page,
                        block_id: block.id,
                        start: line.start,
                        end: line.end,
                    });
                }
                fragments.push(LayoutFragment {
                    block_id: block.id,
                    start: line.start,
                    end: line.end,
                    text,
                    bounds: line.bounds,
                });
            }
            pages.push(DocumentPage {
                index,
                fragments: page_fragments,
            });
        }
        let selection_rects = flow.selection_rects(self, &self.selection, 0..flow.page_lines.len());
        Ok(PageLayout {
            pages,
            page_bounds: flow.page_bounds,
            fragments,
            visible_ranges,
            selection_rects,
            zoom: flow.zoom,
            scroll_x: flow.scroll_x,
            scroll_y: flow.scroll_y,
            viewport_width: flow.viewport_width,
            viewport_height: flow.viewport_height,
        })
    }

    /// Alias emphasizing that this projection extends the existing paginator.
    pub fn paginate_with_viewport(
        &self,
        style: &PageStyle,
        viewport: PageViewport,
    ) -> Result<PageLayout, String> {
        self.layout(style, viewport)
    }

    /// Project any text range onto an already-computed page layout.
    ///
    /// Reusing the layout keeps comment anchors aligned with the same wrapped
    /// fragments as the editor without paginating the document once per
    /// comment.
    pub fn selection_rectangles_for(
        &self,
        layout: &PageLayout,
        style: &PageStyle,
        selection: &TextSelection,
    ) -> Vec<SelectionRect> {
        let block_starts = self.block_starts();
        let index_of: HashMap<u64, usize> = self
            .blocks
            .iter()
            .enumerate()
            .rev()
            .map(|(index, block)| (block.id, index))
            .collect();
        let mut lines = Vec::with_capacity(layout.fragments.len());
        let mut fragments = layout.fragments.iter();
        let mut cached_block: Option<(usize, BlockInfo)> = None;
        for page in &layout.pages {
            for source in &page.fragments {
                let Some(fragment) = fragments.next() else {
                    break;
                };
                let Some(&block_index) = index_of.get(&source.block_id) else {
                    continue;
                };
                let block = &self.blocks[block_index];
                let font_size = style.font_size_for_kind(block.kind.as_str());
                let info = match &cached_block {
                    Some((cached_index, info)) if *cached_index == block_index => info.clone(),
                    _ => {
                        let info = wrapped_document_block(
                            self,
                            block,
                            font_size,
                            block.text_column_width(style),
                            block.first_line_indent_pt(style),
                        );
                        cached_block = Some((block_index, info.clone()));
                        info
                    }
                };
                let shaped_line = match info
                    .lines
                    .iter()
                    .find(|line| line.start == source.start && line.end == source.end)
                {
                    Some(line) => line.shaped_line.clone(),
                    None => shape_block_line(
                        block,
                        source.start..source.end,
                        font_size,
                        block.text_column_width(style),
                    )
                    .map(Arc::new),
                };
                lines.push(FlowLine {
                    block_index,
                    start: source.start,
                    end: source.end,
                    global_start: block_starts[block_index] + source.start,
                    page: page.index,
                    bounds: fragment.bounds,
                    x_offset_pt: if source.start == 0 {
                        block.first_line_indent_pt(style)
                    } else {
                        0.0
                    },
                    shaped_line,
                });
            }
        }
        let rects = rects_for_lines(
            self,
            style,
            layout.zoom,
            &block_starts,
            &lines,
            selection,
            0..lines.len(),
        );
        merge_selection_rects(rects)
    }

    /// Floor an editor-stream offset to a grapheme boundary and clamp it to
    /// the editor text, without building that text.
    pub(crate) fn floor_offset(&self, offset: usize) -> usize {
        floor_in_blocks(self, &self.block_starts(), offset)
    }

    /// Floor both selection ends to grapheme boundaries and clamp them to the
    /// editor text, without building that text.
    pub fn clamp_selection(&self, mut selection: TextSelection) -> TextSelection {
        let starts = self.block_starts();
        selection.anchor = floor_in_blocks(self, &starts, selection.anchor);
        selection.focus = floor_in_blocks(self, &starts, selection.focus);
        selection
    }

    /// Offset of each block's first byte in the editor text stream.
    fn block_starts(&self) -> Vec<usize> {
        let mut start = 0usize;
        self.blocks
            .iter()
            .map(|block| {
                let at = start;
                start += block.text.len_bytes() + 1;
                at
            })
            .collect()
    }

    /// Number of user-perceived characters before `offset`; whole preceding
    /// blocks come from the per-block layout cache.
    pub fn grapheme_position(&self, offset: usize) -> usize {
        if self.blocks.is_empty() {
            return 0;
        }
        let starts = self.block_starts();
        let offset = floor_in_blocks(self, &starts, offset);
        let index = starts
            .partition_point(|start| *start <= offset)
            .saturating_sub(1);
        let style = self.page.page_style();
        begin_pass();
        let before: usize = self.blocks[..index]
            .iter()
            .map(|block| {
                let font_size = style.font_size_for_kind(block.kind.as_str());
                wrapped(block, font_size, block.text_column_width(&style)).graphemes + 1
            })
            .sum();
        end_pass(self.blocks.len());
        let text = self.blocks[index].text.as_str();
        before + crate::grapheme_count(&text[..offset - starts[index]])
    }

    /// Words and characters in the editor text, from the per-block cache.
    pub fn text_counts(&self) -> (usize, usize) {
        let style = self.page.page_style();
        begin_pass();
        let (mut words, mut chars) = (0usize, 0usize);
        for block in &self.blocks {
            let font_size = style.font_size_for_kind(block.kind.as_str());
            let info = wrapped(block, font_size, block.text_column_width(&style));
            words += info.words;
            chars += info.chars;
        }
        end_pass(self.blocks.len());
        (words, chars + self.blocks.len().saturating_sub(1))
    }
}

/// Whole-document pagination placed in viewport coordinates.
///
/// Built from the wrapped-line cache, it holds one entry per line and no text.
/// Callers that draw only part of a long document ask it for the pages near
/// the viewport ([`Self::visible_pages`]) and for rectangles on those pages.
#[derive(Debug, Clone, PartialEq)]
pub struct DocumentFlow {
    style: PageStyle,
    lines: Vec<FlowLine>,
    page_lines: Vec<Range<usize>>,
    page_bounds: Vec<PageRect>,
    block_starts: Vec<usize>,
    footnote_references: Vec<FootnoteReferencePlacement>,
    footnote_lines: Vec<FootnoteLinePlacement>,
    zoom: f32,
    scroll_x: f32,
    scroll_y: f32,
    viewport_width: f32,
    viewport_height: f32,
}

impl DocumentFlow {
    /// Number of pages (at least one).
    pub fn page_count(&self) -> usize {
        self.page_lines.len()
    }

    /// Page rectangles in viewport coordinates.
    pub fn page_bounds(&self) -> &[PageRect] {
        &self.page_bounds
    }

    /// The span of the editor text stream covered by the lines of `pages`, or
    /// `None` when those pages hold no lines.
    pub fn editor_span(&self, pages: Range<usize>) -> Option<(usize, usize)> {
        let end = pages.end.min(self.page_lines.len());
        let start = pages.start.min(end);
        if start >= end {
            return None;
        }
        let first = self.page_lines[start..end]
            .iter()
            .find(|range| !range.is_empty())?
            .start;
        let last = self.page_lines[start..end]
            .iter()
            .rev()
            .find(|range| !range.is_empty())?
            .end;
        let (first, last) = (
            self.lines.get(first)?,
            self.lines.get(last.checked_sub(1)?)?,
        );
        Some((first.global_start, last.global_end()))
    }

    /// Effective page scale.
    pub fn zoom(&self) -> f32 {
        self.zoom
    }

    /// Every line, in document order.
    pub fn lines(&self) -> &[FlowLine] {
        &self.lines
    }

    /// Inline footnote references in document order, with their page placement.
    pub fn footnote_references(&self) -> &[FootnoteReferencePlacement] {
        &self.footnote_references
    }

    /// Page-space rectangle reserved for an inline footnote ordinal.
    pub fn footnote_reference_rect(
        &self,
        doc: &WriterDocument,
        reference: &FootnoteReferencePlacement,
    ) -> Option<PageRect> {
        if let Some(line) = self.lines.iter().find(|line| {
            line.page == reference.page
                && line.block_index == reference.block_index
                && line.start <= reference.offset
                && reference.offset <= line.end
                && line
                    .shaped_line
                    .as_ref()
                    .is_some_and(|shaped| shaped.inline_marker_x(reference.offset).is_some())
        }) {
            let shaped = line.shaped_line.as_deref()?;
            let x = shaped.inline_marker_x(reference.offset)?;
            return Some(PageRect {
                x: line.bounds.x + x * self.zoom,
                y: line.bounds.y,
                width: reference.marker_width_pt * self.zoom,
                height: line.bounds.height,
            });
        }

        let block = doc.blocks.get(reference.block_index)?;
        let table = block.typed_table()?;
        let map = crate::TableTextMap::new(table);
        let (row, column) = map.cell_at(reference.offset)?;
        let cell_range = map.cell_range(row, column)?;
        let line = self.lines.iter().find(|line| {
            line.page == reference.page
                && line.block_index == reference.block_index
                && line.start <= reference.offset
                && reference.offset <= line.end
        })?;
        let catalog = loom_objects::TableStyleCatalog::get(&table.style_id)
            .unwrap_or_else(loom_objects::TableStyleCatalog::default_style);
        let options = loom_objects::TableStyleOptions {
            header_row: table.header_row,
            total_row: table.total_row,
            first_column: table.first_column,
            last_column: table.last_column,
            banded_rows: table.banded_rows,
            banded_columns: table.banded_columns,
        };
        let resolved = catalog.resolve_cell(
            row,
            column,
            table.row_count(),
            table.col_count(),
            &options,
            table.cell(row, column),
        );
        let cell_block = crate::table_cell_rich_block(
            block.id,
            table,
            row,
            column,
            crate::TABLE_CELL_BASE_FONT_SIZE_PT,
            resolved.bold,
            resolved.text_color.as_deref(),
        )
        .unwrap_or_else(|| crate::RichBlock::new(block.id, "paragraph", ""));
        let geometry = crate::shape_table_cell_geometry_with_footnotes(
            doc,
            block.id,
            table,
            (row, column),
            &cell_block,
            crate::TABLE_CELL_BASE_FONT_SIZE_PT,
            (block.text_column_width(&self.style) - crate::TABLE_CELL_HORIZONTAL_INSET_PT * 2.0)
                .max(1.0),
        )
        .ok()?;
        let cell_offset = reference.offset.checked_sub(cell_range.start)?;
        let column_starts =
            crate::editor_column_widths(table, block.text_column_width(&self.style));
        let column_x = column_starts.iter().take(column).sum::<f32>();
        let Some((line_index, cell_line)) =
            geometry.lines().iter().enumerate().find(|(_, cell_line)| {
                cell_line
                    .shaped()
                    .is_some_and(|shaped| shaped.inline_marker_x(cell_offset).is_some())
            })
        else {
            if cell_range.is_empty() && cell_offset == 0 {
                let cell_line = geometry.lines().first()?;
                return Some(PageRect {
                    x: line.bounds.x
                        + (column_x + crate::TABLE_CELL_HORIZONTAL_INSET_PT) * self.zoom,
                    y: line.bounds.y + crate::TABLE_CELL_VERTICAL_INSET_PT * self.zoom,
                    width: reference.marker_width_pt * self.zoom,
                    height: cell_line.pitch_pt() * self.zoom,
                });
            }
            return None;
        };
        let shaped = cell_line.shaped()?;
        let marker_x = shaped.inline_marker_x(cell_offset)?;
        let line_top = geometry.lines()[..line_index]
            .iter()
            .map(|cell_line| cell_line.pitch_pt())
            .sum::<f32>();
        Some(PageRect {
            x: line.bounds.x
                + (column_x + crate::TABLE_CELL_HORIZONTAL_INSET_PT + marker_x) * self.zoom,
            y: line.bounds.y + (crate::TABLE_CELL_VERTICAL_INSET_PT + line_top) * self.zoom,
            width: reference.marker_width_pt * self.zoom,
            height: cell_line.pitch_pt() * self.zoom,
        })
    }

    /// Wrapped note-body lines, including deterministic continuation pages.
    pub fn footnote_lines(&self) -> &[FootnoteLinePlacement] {
        &self.footnote_lines
    }

    /// The lines on the given pages.
    pub fn lines_on(&self, pages: Range<usize>) -> &[FlowLine] {
        let end = pages.end.min(self.page_lines.len());
        let start = pages.start.min(end);
        match (
            self.page_lines.get(start),
            self.page_lines.get(end.wrapping_sub(1)),
        ) {
            (Some(first), Some(last)) if start < end => &self.lines[first.start..last.end],
            _ => &[],
        }
    }

    /// The pages that intersect the vertical span `top..bottom` in viewport
    /// coordinates, never empty so the nearest page is always represented.
    pub fn visible_pages(&self, top: f32, bottom: f32) -> Range<usize> {
        let count = self.page_bounds.len();
        let first = self
            .page_bounds
            .partition_point(|page| page.y + page.height < top)
            .min(count - 1);
        let end = self
            .page_bounds
            .partition_point(|page| page.y <= bottom)
            .clamp(first + 1, count);
        first..end
    }

    /// Selection highlights or the caret for `selection`, limited to `pages`.
    pub fn selection_rects(
        &self,
        doc: &WriterDocument,
        selection: &TextSelection,
        pages: Range<usize>,
    ) -> Vec<SelectionRect> {
        let end = pages.end.min(self.page_lines.len());
        let start = pages.start.min(end);
        let window = match (
            self.page_lines.get(start),
            self.page_lines.get(end.wrapping_sub(1)),
        ) {
            (Some(first), Some(last)) if start < end => first.start..last.end,
            _ => 0..0,
        };
        let rects = rects_for_lines(
            doc,
            &self.style,
            self.zoom,
            &self.block_starts,
            &self.lines,
            selection,
            window,
        );
        merge_selection_rects(rects)
    }

    /// The rectangle of a collapsed caret at `offset`, wherever it falls in
    /// the document.
    pub fn caret_rect(
        &self,
        doc: &WriterDocument,
        selection: &TextSelection,
    ) -> Option<SelectionRect> {
        rects_for_lines(
            doc,
            &self.style,
            self.zoom,
            &self.block_starts,
            &self.lines,
            selection,
            0..self.lines.len(),
        )
        .into_iter()
        .next()
    }
}

#[cfg(test)]
thread_local! {
    /// Blocks wrapped from scratch on this thread, for cache tests.
    static WRAP_MISSES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
mod layout_tests;

#[cfg(test)]
mod layout_checks;

#[cfg(test)]
mod indent_tests;

#[cfg(test)]
mod list_indent_tests;

#[cfg(test)]
mod break_tests;

#[cfg(test)]
#[path = "rtl_paragraph_tests.rs"]
mod rtl_paragraph_tests;
