use serde::{Deserialize, Serialize};

/// Per-paragraph list style inside a slide text box.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ListStyle {
    #[default]
    None,
    Bullet,
    Numbered,
}

/// A single paragraph with list formatting and indentation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListParagraph {
    pub text: String,
    #[serde(default)]
    pub style: ListStyle,
    #[serde(default)]
    pub indent_level: u8,
    /// The number a numbered run starts at when it is not 1; read from the
    /// run's first paragraph.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_at: Option<u16>,
}

/// Parses plain text into `ListParagraph`s, preserving any existing `• ` or `N. ` prefixes.
pub fn parse_list_paragraphs(text: &str) -> Vec<ListParagraph> {
    let mut paragraphs: Vec<ListParagraph> = text
        .lines()
        .map(|line| {
            let trimmed_start = line.trim_start_matches("  ");
            let spaces = line.len() - trimmed_start.len();
            let indent_level = (spaces / 2).min(4) as u8;
            if let Some(rest) = trimmed_start.strip_prefix("• ") {
                ListParagraph {
                    text: rest.to_string(),
                    style: ListStyle::Bullet,
                    indent_level,
                    start_at: None,
                }
            } else if let Some((num, rest)) = trimmed_start.split_once(". ") {
                if !num.is_empty() && num.chars().all(|c| c.is_ascii_digit()) {
                    return ListParagraph {
                        text: rest.to_string(),
                        style: ListStyle::Numbered,
                        indent_level,
                        start_at: num.parse().ok(),
                    };
                }
                ListParagraph {
                    text: trimmed_start.to_string(),
                    style: ListStyle::None,
                    indent_level,
                    start_at: None,
                }
            } else {
                ListParagraph {
                    text: trimmed_start.to_string(),
                    style: ListStyle::None,
                    indent_level,
                    start_at: None,
                }
            }
        })
        .collect();
    keep_run_starts(&mut paragraphs);
    paragraphs
}

/// Only the first paragraph of a numbered run says where it starts, and only
/// when that is not 1.
pub(crate) fn keep_run_starts(paragraphs: &mut [ListParagraph]) {
    let mut in_run = false;
    for paragraph in paragraphs {
        let numbered = paragraph.style == ListStyle::Numbered;
        if !numbered || in_run || paragraph.start_at == Some(1) {
            paragraph.start_at = None;
        }
        in_run = numbered;
    }
}

/// Renders a list prefix for a paragraph at `index_in_run` (1-based for Numbered).
pub fn render_list_prefix(style: ListStyle, index_in_run: usize, indent_level: u8) -> String {
    let indent = "  ".repeat(indent_level as usize);
    match style {
        ListStyle::None => indent,
        ListStyle::Bullet => format!("{indent}• "),
        ListStyle::Numbered => format!("{indent}{index_in_run}. "),
    }
}

/// The rendered prefix of every paragraph, in order. Numbered runs restart
/// after any non-numbered paragraph, exactly as in
/// [`format_list_paragraphs`].
pub fn paragraph_prefixes(paragraphs: &[ListParagraph]) -> Vec<String> {
    let mut num_counter = 0usize;
    paragraphs
        .iter()
        .map(|p| {
            if p.style == ListStyle::Numbered {
                num_counter = match num_counter {
                    0 => usize::from(p.start_at.unwrap_or(1)),
                    previous => previous + 1,
                };
            } else {
                num_counter = 0;
            }
            render_list_prefix(p.style, num_counter, p.indent_level)
        })
        .collect()
}

/// Formats `ListParagraph`s back into display text with bullets/numbers and indentation.
pub fn format_list_paragraphs(paragraphs: &[ListParagraph]) -> String {
    paragraph_prefixes(paragraphs)
        .iter()
        .zip(paragraphs)
        .map(|(prefix, p)| format!("{prefix}{}", p.text))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Re-attaches the rendered list prefixes (`• `, indent, `N. `) to the first
/// run of each paragraph so per-run styling survives a bulleted import.
///
/// `ListParagraph` has no fields for run styling, so preservation lives in
/// `SlideElement::runs`. Editor and PDF rendering draw `runs` instead of
/// `content` when runs are present (and suppress the content text), so the
/// invariant this keeps — runs joined equal `content` with prefixes — means
/// bullets draw exactly once, as literal prefix text on the Loom side and as
/// semantic paragraph properties on export. Returns `None` when the runs do
/// not exactly carry the paragraphs' raw texts; the caller then drops them,
/// as before, rather than risk a runs/content mismatch.
pub fn prefix_runs_for_paragraphs(
    runs: &[crate::StyledTextRun],
    paragraphs: &[ListParagraph],
) -> Option<Vec<crate::StyledTextRun>> {
    let mut paras: Vec<Vec<crate::StyledTextRun>> = vec![Vec::new()];
    for run in runs {
        for (idx, part) in run.text.split('\n').enumerate() {
            if idx > 0 {
                paras.push(Vec::new());
            }
            if !part.is_empty() {
                // Build from `part` + style fields only: cloning `run` would
                // copy its full (possibly merged, multiline) text per piece.
                let piece = crate::StyledTextRun {
                    text: part.to_string(),
                    font_family: run.font_family.clone(),
                    font_size_pt: run.font_size_pt,
                    bold: run.bold,
                    italic: run.italic,
                    underline: run.underline,
                    strikethrough: run.strikethrough,
                    color: run.color.clone(),
                };
                paras.last_mut().expect("non-empty paragraphs").push(piece);
            }
        }
    }
    if paras.len() != paragraphs.len()
        || paras.iter().zip(paragraphs).any(|(pieces, paragraph)| {
            pieces
                .iter()
                .map(|piece| piece.text.as_str())
                .collect::<String>()
                != paragraph.text
        })
    {
        return None;
    }
    let prefixes = paragraph_prefixes(paragraphs);
    let mut out = Vec::new();
    for (index, pieces) in paras.into_iter().enumerate() {
        if index > 0 {
            out.push(crate::StyledTextRun::plain("\n"));
        }
        let prefix = &prefixes[index];
        if pieces.is_empty() {
            if !prefix.is_empty() {
                out.push(crate::StyledTextRun::plain(prefix.clone()));
            }
            continue;
        }
        for (piece_index, mut piece) in pieces.into_iter().enumerate() {
            if piece_index == 0 && !prefix.is_empty() {
                piece.text = format!("{prefix}{}", piece.text);
            }
            out.push(piece);
        }
    }
    let normalized = crate::rich_text::normalize_runs(out);
    let joined: String = normalized.iter().map(|r| r.text.as_str()).collect();
    (joined == format_list_paragraphs(paragraphs)).then_some(normalized)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_bullet_and_numbered() {
        let src = "• First\n  • Nested\n1. One\n2. Two\nPlain";
        let paras = parse_list_paragraphs(src);
        assert_eq!(paras.len(), 5);
        assert_eq!(paras[0].style, ListStyle::Bullet);
        assert_eq!(paras[1].indent_level, 1);
        assert_eq!(paras[2].style, ListStyle::Numbered);
        assert_eq!(paras[4].style, ListStyle::None);
        assert_eq!(format_list_paragraphs(&paras), src);
    }
}
