//! Import of text-like formats: plain text and RTF. Both readers are bounded,
//! treat the file as untrusted and say what they leave out.

use std::collections::BTreeSet;

use crate::{RichBlock, WriterDocument};

mod code_pages;
mod rtf;
#[cfg(test)]
mod tests;

pub use rtf::import_rtf;

/// Largest text-like file Writer reads.
pub const MAX_TEXT_IMPORT_BYTES: usize = 16 * 1024 * 1024;
/// Most paragraphs and table blocks one import may produce.
const MAX_PARAGRAPHS: usize = 100_000;
/// Longest single paragraph, in bytes; longer ones stall line layout.
const MAX_PARAGRAPH_BYTES: usize = 256 * 1024;

/// A document read from a foreign format, and what it could not carry over.
#[derive(Debug, Clone)]
pub struct TextImport {
    /// The imported document.
    pub document: WriterDocument,
    /// Features of the file that the document does not keep, for the user.
    pub dropped: Vec<String>,
}

fn check_size(bytes: &[u8]) -> Result<(), String> {
    if bytes.len() > MAX_TEXT_IMPORT_BYTES {
        return Err(format!(
            "the file is larger than the {} MiB import limit",
            MAX_TEXT_IMPORT_BYTES / (1024 * 1024)
        ));
    }
    Ok(())
}

fn push_block(blocks: &mut Vec<RichBlock>, block: RichBlock) -> Result<(), String> {
    if blocks.len() >= MAX_PARAGRAPHS {
        return Err(format!("more than {MAX_PARAGRAPHS} paragraphs"));
    }
    blocks.push(block);
    Ok(())
}

/// A byte of a single-byte code page as a character.
fn decode_byte(code_page: u32, byte: u8) -> Option<char> {
    if byte < 0x80 {
        return Some(char::from(byte));
    }
    code_pages::high_half(code_page)?
        .chars()
        .nth(usize::from(byte - 0x80))
}

/// The file as text: UTF-8, or UTF-16 with a byte-order mark, and otherwise
/// Windows-1252, which is reported in `dropped`.
pub fn decode_text_file(bytes: &[u8], dropped: &mut Vec<String>) -> Result<String, String> {
    check_size(bytes)?;
    let utf16 = match bytes {
        [0xFF, 0xFE, rest @ ..] => Some((rest, u16::from_le_bytes as fn([u8; 2]) -> u16)),
        [0xFE, 0xFF, rest @ ..] => Some((rest, u16::from_be_bytes as fn([u8; 2]) -> u16)),
        _ => None,
    };
    let text = if let Some((rest, unit)) = utf16 {
        let (pairs, odd) = rest.as_chunks::<2>();
        let units = pairs.iter().map(|pair| unit(*pair));
        let text: String = char::decode_utf16(units)
            .collect::<Result<_, _>>()
            .map_err(|_| "the file is not valid UTF-16".to_string())?;
        if !odd.is_empty() {
            return Err("the file is not valid UTF-16".into());
        }
        text
    } else {
        let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
        match std::str::from_utf8(bytes) {
            Ok(text) => text.to_owned(),
            Err(_) => {
                dropped.push(
                    "the text encoding (the file is not UTF-8; it was read as Windows-1252)".into(),
                );
                bytes
                    .iter()
                    .map(|&byte| decode_byte(1252, byte).unwrap_or('\u{fffd}'))
                    .collect()
            }
        }
    };
    if text.contains('\0') {
        return Err("the file contains binary data, not text".into());
    }
    Ok(text)
}

/// Reads a plain-text file: one paragraph per line.
pub fn import_plain_text(bytes: &[u8], title: &str) -> Result<TextImport, String> {
    let mut dropped = Vec::new();
    let text = decode_text_file(bytes, &mut dropped)?;
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let mut controls = BTreeSet::new();
    let mut document = WriterDocument::new("imported-text", title);
    let lines = text.strip_suffix('\n').unwrap_or(&text);
    for (index, line) in lines.split('\n').enumerate() {
        if line.len() > MAX_PARAGRAPH_BYTES {
            return Err(format!("line {} is too long to edit", index + 1));
        }
        // A form feed is a page break; other control characters would corrupt
        // Writer's own separators.
        let line: String = line
            .chars()
            .filter(|&c| {
                let keep = !c.is_control() || matches!(c, '\t' | '\u{c}');
                if !keep {
                    controls.insert(c);
                }
                keep
            })
            .collect();
        push_block(
            &mut document.blocks,
            RichBlock::new(index as u64 + 1, "paragraph", &line),
        )?;
    }
    if !controls.is_empty() {
        dropped.push("control characters".into());
    }
    Ok(TextImport { document, dropped })
}
