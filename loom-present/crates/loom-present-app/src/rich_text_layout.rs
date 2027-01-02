//! Lays out text objects whose runs differ in font, size or weight, and wraps
//! styled lines, by the measured width of the text in the face it is drawn in.

use std::sync::OnceLock;

use loom_fonts::FontCatalog;
use loom_present_core::{SlideElement, StyledTextRun, TextAlign};
use slint::SharedString;

use crate::object_parts::{
    anchored_text_block, color, max_visible_wrapped_rows, part, type_defaults, wrapped_row_scale,
    POINTS_PER_UNIT, WRAPPED_LINE_HEIGHT_FACTOR,
};
use crate::ObjectPart;

/// The share of the box's width that text may fill.
const TEXT_BAND: f32 = 0.92;
/// The face of text with no family of its own (`Theme.document-font-family`).
const DOCUMENT_FAMILY: &str = "Inter";

/// Slide font units are a share of the slide's height, element widths a share
/// of its width; on a 4:3 slide one font unit covers more of the width.
pub(crate) fn width_per_font_unit(wide: bool) -> f32 {
    if wide {
        1.0
    } else {
        4.0 / 3.0
    }
}

/// Advance of `text` at `size`, in the units of `size`.
pub(crate) fn text_width(
    text: &str,
    family: Option<&str>,
    bold: bool,
    italic: bool,
    size: f32,
) -> f32 {
    static CATALOG: OnceLock<FontCatalog> = OnceLock::new();
    let catalog = CATALOG.get_or_init(FontCatalog::system);
    let weight = if bold { 700 } else { 400 };
    match catalog.resolve(family.unwrap_or(DOCUMENT_FAMILY), weight, italic) {
        Ok(font) => catalog.text_width(text, &font, size),
        // No face at all: an average glyph is a little over half an em.
        Err(_) => text.chars().count() as f32 * size * 0.56,
    }
}

/// Byte ranges of the lines `text` wraps into within `available`. The ranges
/// cover the whole text, so the space a line breaks at stays on that line.
/// With `split_words`, a word too wide for a line of its own is broken too.
pub(crate) fn wrap_spans(
    text: &str,
    available: f32,
    split_words: bool,
    width_of: impl Fn(usize, usize) -> f32,
) -> Vec<(usize, usize)> {
    let mut spans = Vec::new();
    let (mut start, mut used) = (0usize, 0.0f32);
    let mut at = 0usize;
    for token in text.split_inclusive(char::is_whitespace) {
        let word_end = at + token.trim_end().len();
        let next = at + token.len();
        if word_end > at {
            let word = width_of(at, word_end);
            // Nothing but spaces so far does not make a line of its own.
            let has_word = !text[start..at].trim().is_empty();
            if has_word && used + word > available {
                spans.push((start, at));
                (start, used) = (at, 0.0);
            }
            if split_words && used + word > available {
                for (offset, ch) in text[at..word_end].char_indices() {
                    let from = at + offset;
                    if from > start && width_of(start, from + ch.len_utf8()) > available {
                        spans.push((start, from));
                        start = from;
                    }
                }
                used = width_of(start, word_end);
            } else {
                used += word;
            }
        }
        used += width_of(word_end.max(at), next);
        at = next;
    }
    spans.push((start, text.len()));
    spans
}

/// What a run of one element looks like.
struct RunLook<'a> {
    element: &'a SlideElement,
    size_pt: f32,
    bold: bool,
    aspect: f32,
}

impl RunLook<'_> {
    fn size(&self, run: &StyledTextRun) -> f32 {
        run.font_size_pt
            .unwrap_or_else(|| self.element.style.size_or(self.size_pt))
            / POINTS_PER_UNIT
    }

    fn bold_of(&self, run: &StyledTextRun) -> bool {
        run.bold
            .unwrap_or_else(|| self.element.style.bold.unwrap_or(self.bold))
    }

    fn family(&self, run: &StyledTextRun) -> Option<String> {
        run.font_family
            .as_deref()
            .or(self.element.style.font_family.as_deref())
            .and_then(|name| loom_present_core::normalize_font_family(name).ok())
    }

    /// Unscaled advance of `text` in element width units.
    fn width(&self, text: &str, run: &StyledTextRun) -> f32 {
        let italic = run.italic.unwrap_or(self.element.style.italic);
        let family = self.family(run);
        text_width(
            text,
            family.as_deref(),
            self.bold_of(run),
            italic,
            self.size(run),
        ) * self.aspect
    }
}

struct RichParagraph<'a> {
    text: String,
    max_fs: Option<f32>,
    pieces: Vec<(usize, usize, &'a loom_present_core::StyledTextRun)>,
}

pub(crate) fn rich_run_parts(element: &SlideElement, wide: bool) -> Vec<ObjectPart> {
    let Some((size_pt, bold, ink, centred)) = type_defaults(&element.element_type) else {
        return Vec::new();
    };
    let style = &element.style;
    let look = RunLook {
        element,
        size_pt,
        bold,
        aspect: width_per_font_unit(wide),
    };
    let available = element.width * TEXT_BAND;
    let mut paragraphs = vec![RichParagraph {
        text: String::new(),
        max_fs: None,
        pieces: Vec::new(),
    }];
    for run in &element.runs {
        if run.text.is_empty() {
            continue;
        }
        let run_fs = run.font_size_pt.unwrap_or_else(|| style.size_or(size_pt)) / POINTS_PER_UNIT;
        for (idx, seg) in run.text.split('\n').enumerate() {
            if idx > 0 {
                paragraphs.push(RichParagraph {
                    text: String::new(),
                    max_fs: None,
                    pieces: Vec::new(),
                });
            }
            if !seg.is_empty() {
                let para = paragraphs.last_mut().unwrap();
                para.max_fs = Some(para.max_fs.map_or(run_fs, |cur| cur.max(run_fs)));
                let start = para.text.len();
                para.text.push_str(seg);
                let end = para.text.len();
                para.pieces.push((start, end, run));
            }
        }
    }
    let mut lines: Vec<Vec<(String, &loom_present_core::StyledTextRun)>> = Vec::new();
    for para in paragraphs {
        if para.text.is_empty() {
            lines.push(Vec::new());
            continue;
        }
        // The measured width of a byte range of the paragraph, run by run.
        let width_of = |from: usize, to: usize| {
            para.pieces
                .iter()
                .filter_map(|&(p_start, p_end, run)| {
                    let (start, end) = (p_start.max(from), p_end.min(to));
                    (start < end).then(|| look.width(&para.text[start..end], run))
                })
                .sum::<f32>()
        };
        for (line_start, line_end) in wrap_spans(&para.text, available, true, width_of) {
            let mut line_parts = Vec::new();
            for &(p_start, p_end, run) in &para.pieces {
                let ov_start = p_start.max(line_start);
                let ov_end = p_end.min(line_end);
                if ov_start < ov_end {
                    line_parts.push((para.text[ov_start..ov_end].to_string(), run));
                }
            }
            lines.push(line_parts);
        }
    }
    let shown_rows = max_visible_wrapped_rows(lines.len(), element.height, 0.8);
    if shown_rows < lines.len() {
        lines.truncate(shown_rows);
        if let Some((last_text, _)) = lines.iter_mut().rev().find_map(|line| line.last_mut()) {
            last_text.push('…');
        }
    }
    let max_fs = lines
        .iter()
        .flat_map(|line| line.iter().map(|(_, run)| look.size(run)))
        .fold(0.0f32, f32::max);
    let fs_scale = wrapped_row_scale(lines.len(), element.height, 0.8, max_fs);
    let line_count = lines.len().max(1) as f32;
    // The block is its lines at their natural (scaled) line height; the
    //anchor positions that block, so a short run hugs the top/bottom edge
    //instead of sitting at 40%/60% inside a fixed 80% band.
    let natural_block = if element.height > 0.0 && max_fs > 0.0 {
        line_count * (max_fs * fs_scale * WRAPPED_LINE_HEIGHT_FACTOR) / element.height
    } else {
        0.0
    };
    let (block_top, block_height) = anchored_text_block(style.vertical_anchor, 0.8, natural_block);
    let line_h = block_height / line_count;
    let mut out = Vec::new();
    for (line_idx, line) in lines.into_iter().enumerate() {
        let widths: Vec<f32> = line
            .iter()
            .map(|(text, run)| look.width(text, run) * fs_scale)
            .collect();
        // The space a line broke at takes no part in centring it.
        let trailing = line.last().map_or(0.0, |(text, run)| {
            look.width(&text[text.trim_end().len()..], run) * fs_scale
        });
        let total = widths.iter().sum::<f32>() - trailing;
        let align = match style.align {
            Some(align) => align,
            None if centred => TextAlign::Center,
            None => TextAlign::Left,
        };
        let margin = (1.0 - TEXT_BAND) / 2.0 * element.width;
        let mut x = match align {
            TextAlign::Left => margin,
            TextAlign::Center => (element.width - total) / 2.0,
            TextAlign::Right => element.width - margin - total,
        };
        let fy = block_top + (line_idx as f32) * line_h;
        for ((seg, run), advance) in line.into_iter().zip(widths) {
            let fs = look.size(run) * fs_scale;
            // A little room to the right, so the last glyph is never clipped.
            let room = advance + fs * look.aspect * 0.2;
            let box_width = element.width.max(1.0);
            let mut p = part(x / box_width, fy, room / box_width, line_h);
            x += advance;
            p.flow = true;
            p.text = SharedString::from(seg);
            p.fs = fs;
            p.bold = look.bold_of(run);
            p.italic = run.italic.unwrap_or(style.italic);
            p.underline = run.underline.unwrap_or(style.underline);
            p.strikethrough = run.strikethrough.unwrap_or(style.strikethrough);
            match run.color.as_deref().or(style.color.as_deref()) {
                Some(hex) => {
                    p.fg = color(hex);
                    p.ink = 0;
                }
                None => p.ink = ink,
            }
            if let Some(family) = look.family(run) {
                p.family = SharedString::from(family);
            }
            out.push(p);
        }
    }
    out
}
