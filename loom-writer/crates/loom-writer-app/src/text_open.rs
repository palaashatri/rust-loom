//! Opening text-like files: RTF, plain text and Markdown. The source file is
//! never written back; Save asks for a DOCX or Loom destination.

use std::io::Read;
use std::path::Path;

use loom_text::{CharacterStyle, FontWeight, StyleRun};
use loom_writer_core::{
    decode_text_file, import_plain_text, import_rtf, RichBlock, Text, TextImport, WriterDocument,
    MAX_TEXT_IMPORT_BYTES,
};

use crate::markdown_paste::{self, Block, Span};

/// Extensions of the text-like formats Writer imports.
pub(crate) const EXTENSIONS: [&str; 4] = ["rtf", "txt", "md", "markdown"];

/// Limits that keep a hostile Markdown file from exhausting memory or time.
const MAX_MARKDOWN_BLOCKS: usize = 100_000;
const MAX_MARKDOWN_PARAGRAPH_BYTES: usize = 256 * 1024;
const MAX_MARKDOWN_TABLE_CELLS: usize = 20_000;
const MAX_MARKDOWN_TABLE_COLUMNS: usize = 63;

fn extension(path: &Path) -> Option<String> {
    let extension = path.extension()?.to_str()?.to_ascii_lowercase();
    EXTENSIONS
        .contains(&extension.as_str())
        .then_some(extension)
}

pub(crate) fn is_text_path(path: &Path) -> bool {
    extension(path).is_some()
}

/// Reads and converts a text-like file, reading no more than the import limit.
pub(crate) fn read(path: &Path) -> Result<TextImport, String> {
    let failed = |error: String| format!("import {}: {error}", path.display());
    let kind = extension(path).ok_or_else(|| failed("unsupported file type".into()))?;
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .and_then(|file| {
            file.take(MAX_TEXT_IMPORT_BYTES as u64 + 1)
                .read_to_end(&mut bytes)
        })
        .map_err(|error| format!("read {}: {error}", path.display()))?;
    let title = path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("Untitled Document");
    match kind.as_str() {
        "rtf" => import_rtf(&bytes, title),
        "txt" => import_plain_text(&bytes, title),
        _ => import_markdown(&bytes, title),
    }
    .map_err(failed)
}

fn import_markdown(bytes: &[u8], title: &str) -> Result<TextImport, String> {
    let mut dropped = Vec::new();
    let text = decode_text_file(bytes, &mut dropped)?.replace("\r\n", "\n");
    // Writer's own separators and other control characters are not text.
    let text: String = text
        .chars()
        .map(|c| if c == '\r' { '\n' } else { c })
        .filter(|&c| !c.is_control() || matches!(c, '\n' | '\t'))
        .collect();
    check_tables(&text)?;

    let mut blocks = Vec::new();
    let mut prose = String::new();
    let mut fence: Option<&str> = None;
    let mut code = false;
    for line in text.lines() {
        let start = line.trim_start();
        match fence {
            Some(mark) if start.starts_with(mark) => fence = None,
            // Fenced lines keep their own line and their markup characters.
            Some(_) => blocks.push(Block::Paragraph(vec![Span {
                text: line.to_string(),
                bold: false,
                italic: false,
            }])),
            None => match ["```", "~~~"].into_iter().find(|m| start.starts_with(m)) {
                Some(mark) => {
                    blocks.extend(markdown_paste::parse(&prose));
                    prose.clear();
                    fence = Some(mark);
                    code = true;
                }
                None => {
                    prose.push_str(line);
                    prose.push('\n');
                }
            },
        }
    }
    blocks.extend(markdown_paste::parse(&prose));
    if blocks.len() > MAX_MARKDOWN_BLOCKS {
        return Err(format!("more than {MAX_MARKDOWN_BLOCKS} paragraphs"));
    }

    let mut document = WriterDocument::new("imported-markdown", title);
    for (index, block) in blocks.iter().enumerate() {
        document.blocks.push(rich_block(index as u64 + 1, block)?);
    }

    if code {
        dropped.push("code block styling (the code is kept as plain lines)".into());
    }
    if text.contains("](") {
        dropped.push("link addresses and images (their labels are kept)".into());
    }
    if text.lines().any(|line| line.starts_with("####")) {
        dropped.push("heading levels below the third (they become level 3)".into());
    }
    let nested = |line: &str| {
        let item = line.trim_start();
        item.len() < line.len()
            && (["- ", "* ", "+ "].iter().any(|m| item.starts_with(m))
                || item
                    .split_once(". ")
                    .is_some_and(|(n, _)| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())))
    };
    if text.lines().any(nested) {
        dropped.push("list nesting".into());
    }
    Ok(TextImport { document, dropped })
}

/// Rejects a pipe table whose padded grid would be unreasonably large.
fn check_tables(text: &str) -> Result<(), String> {
    let (mut rows, mut columns) = (0usize, 0usize);
    for line in text.lines() {
        if line.trim_start().starts_with('|') {
            rows += 1;
            columns = columns.max(line.matches('|').count().saturating_sub(1));
            if columns > MAX_MARKDOWN_TABLE_COLUMNS
                || rows.saturating_mul(columns) > MAX_MARKDOWN_TABLE_CELLS
            {
                return Err("a table is too large".into());
            }
        } else {
            (rows, columns) = (0, 0);
        }
    }
    Ok(())
}

fn rich_block(id: u64, block: &Block) -> Result<RichBlock, String> {
    let (kind, spans) = match block {
        Block::Table { rows, alignments } => {
            return Ok(RichBlock::table_block(
                id,
                markdown_paste::table_of(rows, alignments),
            ));
        }
        Block::Heading { level, spans } => (format!("heading{level}"), spans),
        Block::Paragraph(spans) => ("paragraph".to_string(), spans),
        Block::Bullet(spans) => ("list-bulleted".to_string(), spans),
        Block::Numbered(spans) => ("list-numbered".to_string(), spans),
    };
    let mut text = String::new();
    let mut runs = Vec::new();
    for span in spans {
        let start = text.len();
        text.push_str(&span.text);
        if text.len() > MAX_MARKDOWN_PARAGRAPH_BYTES {
            return Err("a paragraph is too long to edit".into());
        }
        if span.bold || span.italic {
            let mut style = CharacterStyle {
                italic: span.italic,
                ..CharacterStyle::default()
            };
            if span.bold {
                style.weight = FontWeight::Bold;
            }
            runs.push(StyleRun {
                start,
                end: text.len(),
                style,
            });
        }
    }
    let mut block = RichBlock::new(id, &kind, "");
    block.text = Text::from_str(&text);
    block.runs = runs;
    Ok(block)
}

#[cfg(test)]
#[path = "text_open_tests.rs"]
mod tests;
