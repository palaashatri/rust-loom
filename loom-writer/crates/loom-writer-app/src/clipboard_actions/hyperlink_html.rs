//! Hyperlinks on the Writer clipboard: a copied selection that intersects a
//! hyperlink span also carries HTML with `<a href>` (plus the plain text),
//! and pasting HTML with links recreates the spans on the inserted text.
//! `loom-clipboard`'s rich-HTML runs adapter has no link support, so this
//! stays Writer-local. Only `http`/`https`/`mailto`/`tel` hrefs and
//! `#bookmark` hrefs attach; anything else pastes as plain text.

use loom_objects::HyperlinkTarget;
use loom_writer_core::hyperlinks::HyperlinkSpan;
use loom_writer_core::WriterDocument;

use super::paste_policy::{decode_entities, push_for_tag, remove_spans};

/// A hyperlink range in pasted plain text (byte offsets).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct HtmlLink {
    pub(super) start: usize,
    pub(super) end: usize,
    pub(super) href: String,
    pub(super) title: Option<String>,
}

/// HTML pasted as text plus the links inside it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ParsedHtmlLinks {
    pub(super) text: String,
    pub(super) links: Vec<HtmlLink>,
}

/// HTML for the current selection when it intersects a hyperlink span,
/// otherwise `None` (the copy stays plain-text-only, as before).
pub(super) fn selection_html(doc: &WriterDocument) -> Option<String> {
    let selection = doc.selection();
    let (start, end) = selection.normalized_range();
    if start >= end {
        return None;
    }
    let mut html = String::new();
    let mut has_link = false;
    let mut block_start = 0usize;
    for (block_index, block) in doc.blocks.iter().enumerate() {
        let block_end = block_start + block.text.len_bytes();
        // Emit the separator before a block whenever it falls inside the
        // selected editor range, even when the block itself is empty or
        // the separator trails the selection's last text: the plain-text
        // payload keeps those separators, so the HTML must too.
        if block_index > 0 && block_start - 1 >= start && block_start - 1 < end {
            html.push('\n');
        }
        let seg_start = start.max(block_start);
        let seg_end = end.min(block_end);
        if seg_start < seg_end {
            let text = block.text.as_str();
            let local_start = floor_char_boundary(text, (seg_start - block_start).min(text.len()));
            let local_end = floor_char_boundary(text, (seg_end - block_start).min(text.len()));
            let mut cursor = local_start;
            let mut segments: Vec<(usize, usize, Option<&HyperlinkSpan>)> = Vec::new();
            for span in doc.hyperlinks.for_block(block.id) {
                let link_start = span.start.max(local_start);
                let link_end = span.end.min(local_end);
                if link_start >= link_end {
                    continue;
                }
                if link_start > cursor {
                    segments.push((cursor, link_start, None));
                }
                segments.push((link_start.max(cursor), link_end, Some(span)));
                cursor = link_end;
            }
            if cursor < local_end {
                segments.push((cursor, local_end, None));
            }
            if segments.is_empty() {
                segments.push((local_start, local_end, None));
            }
            for (seg_start, seg_end, span) in segments {
                let chunk = &text[seg_start..seg_end];
                match span.and_then(|span| link_open_tag(span).map(|open| (open, span))) {
                    Some((open, _)) => {
                        has_link = true;
                        html.push_str(&open);
                        html.push_str(&escape_html_text(chunk));
                        html.push_str("</a>");
                    }
                    None => html.push_str(&escape_html_text(chunk)),
                }
            }
        }
        block_start = block_end + 1;
    }
    has_link.then_some(html)
}

fn link_open_tag(span: &HyperlinkSpan) -> Option<String> {
    let title = span
        .link
        .tooltip
        .as_deref()
        .filter(|tooltip| !tooltip.is_empty())
        .map(|tooltip| format!(" title=\"{}\"", escape_html_attr(tooltip)))
        .unwrap_or_default();
    match &span.link.target {
        HyperlinkTarget::Url(url) => {
            Some(format!("<a href=\"{}\"{}>", escape_html_attr(url), title))
        }
        HyperlinkTarget::Email(address) => Some(format!(
            "<a href=\"mailto:{}\"{}>",
            escape_html_attr(address),
            title
        )),
        HyperlinkTarget::Bookmark(name) => {
            Some(format!("<a href=\"#{}\"{}>", escape_html_attr(name), title))
        }
        HyperlinkTarget::Slide(_) | HyperlinkTarget::CellRange(_) => None,
    }
}

/// Parses HTML into visible text (the `paste_policy` rules) plus link
/// ranges. `None` when the HTML holds no attachable link.
pub(super) fn parse_html_links(html: &str) -> Option<ParsedHtmlLinks> {
    let html = strip_cf_html_preamble(html);
    let html = remove_spans(&html, "<!--", "-->");
    let html = remove_head_span(&html);
    let html = remove_spans(&html, "<style", "</style>");
    let html = remove_spans(&html, "<script", "</script>");

    let mut text = String::with_capacity(html.len());
    let mut links = Vec::new();
    let mut open: Option<(String, Option<String>, usize)> = None;
    let mut raw = String::new();
    let mut tag = String::new();
    let mut in_tag = false;
    let mut quote: Option<char> = None;

    for c in html.chars() {
        if in_tag {
            // A `>` inside a quoted attribute value does not end the tag.
            match quote {
                Some(q) if c == q => {
                    quote = None;
                    tag.push(c);
                }
                Some(_) => tag.push(c),
                None if c == '"' || c == '\'' => {
                    quote = Some(c);
                    tag.push(c);
                }
                None if c == '>' => {
                    in_tag = false;
                    text.push_str(&decode_entities_full(&raw));
                    raw.clear();
                    handle_tag(&tag, &mut text, &mut open, &mut links);
                    tag.clear();
                }
                None => tag.push(c),
            }
        } else if c == '<' {
            in_tag = true;
        } else {
            raw.push(c);
        }
    }
    text.push_str(&decode_entities_full(&raw));
    close_open_link(&mut open, &text, &mut links);
    if links.is_empty() || text.is_empty() {
        return None;
    }
    Some(ParsedHtmlLinks { text, links })
}

/// Removes a Windows CF_HTML preamble: `Key:` lines at the very start of
/// the payload, entered only when the first line is the `Version:` line.
/// Header-like lines later in the document are content, not metadata.
fn strip_cf_html_preamble(html: &str) -> String {
    const HEADER_KEYS: [&str; 8] = [
        "Version:",
        "StartHTML:",
        "EndHTML:",
        "StartFragment:",
        "EndFragment:",
        "StartSelection:",
        "EndSelection:",
        "SourceURL:",
    ];
    let mut lines = html.split_inclusive('\n');
    let Some(first) = lines.next() else {
        return html.to_string();
    };
    if !first.trim_start().starts_with("Version:") {
        return html.to_string();
    }
    let mut out = String::new();
    let mut in_preamble = true;
    for line in std::iter::once(first).chain(lines) {
        if in_preamble
            && HEADER_KEYS
                .iter()
                .any(|key| line.trim_start().starts_with(key))
        {
            continue;
        }
        in_preamble = false;
        out.push_str(line);
    }
    out
}

/// Removes `<head>...</head>` spans. The tag name must end at the `<head`
/// prefix, so `<header>` content survives.
fn remove_head_span(html: &str) -> String {
    let lower = html.to_ascii_lowercase();
    let mut out = String::with_capacity(html.len());
    let mut at = 0usize;
    let mut search = 0usize;
    while let Some(found) = lower[search..].find("<head") {
        let start = search + found;
        let after = start + "<head".len();
        let boundary = lower[after..]
            .chars()
            .next()
            .is_none_or(|c| !c.is_ascii_alphanumeric());
        if !boundary {
            search = after;
            continue;
        }
        out.push_str(&html[at..start]);
        match lower[after..].find("</head>") {
            Some(end) => {
                at = after + end + "</head>".len();
                search = at;
            }
            None => {
                at = html.len();
                break;
            }
        }
    }
    out.push_str(&html[at..]);
    out
}

/// Decodes named entities (via the shared decoder) and decimal/hexadecimal
/// numeric character references in one left-to-right pass, so an escaped
/// `&amp;#x27;` stays the literal text `&#x27;`.
fn decode_entities_full(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(pos) = rest.find('&') {
        out.push_str(&rest[..pos]);
        rest = &rest[pos..];
        if let Some((ch, consumed)) = parse_numeric_reference(rest) {
            out.push(ch);
            rest = &rest[consumed..];
            continue;
        }
        let named = rest.find(';').and_then(|semi| {
            let candidate = &rest[..=semi];
            let decoded = decode_entities(candidate);
            (decoded != candidate).then_some((decoded, semi + 1))
        });
        match named {
            Some((decoded, consumed)) => {
                out.push_str(&decoded);
                rest = &rest[consumed..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

fn parse_numeric_reference(text: &str) -> Option<(char, usize)> {
    let (rest, radix) = match text
        .strip_prefix("&#x")
        .or_else(|| text.strip_prefix("&#X"))
    {
        Some(hex) => (hex, 16),
        None => (text.strip_prefix("&#")?, 10),
    };
    let semi = rest.find(';')?;
    let digits = &rest[..semi];
    if digits.is_empty() || !digits.chars().all(|c| c.is_digit(radix)) {
        return None;
    }
    let value = u32::from_str_radix(digits, radix).ok()?;
    let ch = char::from_u32(value).filter(|ch| *ch != '\0')?;
    Some((ch, text.len() - rest.len() + semi + 1))
}

fn handle_tag(
    tag: &str,
    text: &mut String,
    open: &mut Option<(String, Option<String>, usize)>,
    links: &mut Vec<HtmlLink>,
) {
    let closing = tag.trim_start().starts_with('/');
    let name: String = tag
        .trim_start()
        .trim_start_matches('/')
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric())
        .collect::<String>()
        .to_ascii_lowercase();
    if name == "a" {
        close_open_link(open, text, links);
        if !closing && !tag.trim_end().ends_with('/') {
            if let Some(href) = attribute(tag, "href").filter(|href| attachable_href(href)) {
                let title = attribute(tag, "title").filter(|title| !title.is_empty());
                *open = Some((href, title, text.len()));
            }
        }
        return;
    }
    push_for_tag(tag, text);
}

fn close_open_link(
    open: &mut Option<(String, Option<String>, usize)>,
    text: &str,
    links: &mut Vec<HtmlLink>,
) {
    if let Some((href, title, start)) = open.take() {
        if text.len() > start {
            links.push(HtmlLink {
                start,
                end: text.len(),
                href,
                title,
            });
        }
    }
}

fn attachable_href(href: &str) -> bool {
    let lower = href.to_ascii_lowercase();
    lower.starts_with('#') && lower.len() > 1
        || lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("mailto:")
        || lower.starts_with("tel:")
}

/// The value of attribute `name` in a tag's inner text (no `<>`), quoted or
/// unquoted, entity-decoded.
fn attribute(tag: &str, name: &str) -> Option<String> {
    let lower = tag.to_ascii_lowercase();
    let mut search_from = 0usize;
    while let Some(found) = lower[search_from..].find(name) {
        let at = search_from + found;
        let before_ok = at == 0
            || lower[..at]
                .chars()
                .last()
                .is_some_and(|c| c.is_whitespace() || c == '/');
        let after_name = at + name.len();
        let mut rest = lower[after_name..].trim_start();
        if before_ok && rest.starts_with('=') {
            rest = rest[1..].trim_start();
            let value_offset = lower.len() - rest.len();
            if let Some(quote) = rest.chars().next().filter(|c| *c == '"' || *c == '\'') {
                let value_start = value_offset + quote.len_utf8();
                let end = tag[value_start..]
                    .find(quote)
                    .map(|end| value_start + end)
                    .unwrap_or(tag.len());
                return Some(decode_entities_full(&tag[value_start..end]));
            }
            // An unquoted value runs to whitespace or the end of the tag;
            // `/` is part of it (URLs are full of slashes).
            let end = rest
                .find(|c: char| c.is_whitespace())
                .map(|end| value_offset + end)
                .unwrap_or(tag.len());
            return Some(decode_entities_full(&tag[value_offset..end]));
        }
        search_from = after_name;
    }
    None
}

/// The text `replace_selection` will actually insert for `parsed.text`
/// (line endings normalised, tabs expanded to four spaces).
pub(super) fn insertion_text(text: &str) -> String {
    text.replace("\r\n", "\n")
        .replace('\r', "\n")
        .replace('\t', "    ")
}

/// Attaches `parsed` links to `doc` at editor offset `insert_start` (the
/// position where `insertion_text(&parsed.text)` was inserted), splitting
/// ranges that cross paragraph breaks per block.
pub(super) fn attach_links(
    doc: &mut WriterDocument,
    insert_start: usize,
    parsed: &ParsedHtmlLinks,
) {
    let mapping = offset_mapping(&parsed.text);
    let map = |offset: usize| mapping[offset.min(mapping.len() - 1)];
    let mut block_start = 0usize;
    let blocks: Vec<(u64, usize, usize)> = doc
        .blocks
        .iter()
        .map(|block| {
            let range = (block.id, block_start, block_start + block.text.len_bytes());
            block_start = range.2 + 1;
            range
        })
        .collect();
    for link in &parsed.links {
        let global_start = insert_start + map(link.start);
        let global_end = insert_start + map(link.end);
        if global_start >= global_end {
            continue;
        }
        for &(block_id, block_begin, block_end) in &blocks {
            let seg_start = global_start.max(block_begin);
            let seg_end = global_end.min(block_end);
            if seg_start >= seg_end {
                continue;
            }
            let local = (seg_start - block_begin)..(seg_end - block_begin);
            if let Some(bookmark) = link.href.strip_prefix('#') {
                if !bookmark.is_empty() {
                    doc.hyperlinks.set(HyperlinkSpan::bookmark(
                        block_id,
                        local,
                        bookmark.to_owned(),
                        link.title.clone(),
                    ));
                }
            } else {
                let _ = doc.set_hyperlink(block_id, local, &link.href, link.title.clone());
            }
        }
    }
}

/// Maps every byte offset of `text` to its offset in `insertion_text(text)`.
fn offset_mapping(text: &str) -> Vec<usize> {
    let mut mapping = vec![0usize; text.len() + 1];
    let mut new_offset = 0usize;
    let mut index = 0usize;
    while index < text.len() {
        let rest = &text[index..];
        mapping[index] = new_offset;
        if rest.starts_with("\r\n") {
            // Advance by exactly the two source bytes; the collapsed pair
            // maps both interior offsets to the single output byte.
            new_offset += 1;
            mapping[index + 1] = new_offset;
            index += 2;
            mapping[index] = new_offset;
        } else {
            let c = rest.chars().next().unwrap_or('\0');
            let width = if c == '\t' { 4 } else { c.len_utf8() };
            new_offset += width;
            index += c.len_utf8();
            if index <= text.len() {
                mapping[index] = new_offset;
            }
        }
    }
    mapping[text.len()] = new_offset;
    mapping
}

fn floor_char_boundary(text: &str, mut offset: usize) -> usize {
    offset = offset.min(text.len());
    while offset > 0 && !text.is_char_boundary(offset) {
        offset -= 1;
    }
    offset
}

fn escape_html_text(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn escape_html_attr(value: &str) -> String {
    escape_html_text(value).replace('"', "&quot;")
}

#[cfg(test)]
mod tests {
    use super::*;
    use loom_writer_core::RichBlock;

    fn linked_doc() -> WriterDocument {
        let mut doc = WriterDocument::new("hl", "HL");
        doc.blocks = vec![
            RichBlock::new(1, "paragraph", "A"),
            RichBlock::new(2, "paragraph", ""),
            RichBlock::new(3, "paragraph", "B"),
        ];
        doc.hyperlinks
            .set(HyperlinkSpan::url(1, 0..1, "https://example.com", None).expect("url span"));
        doc
    }

    #[test]
    fn selection_html_keeps_empty_paragraph_separators() {
        let mut doc = linked_doc();
        doc.set_selection(loom_writer_core::TextSelection::range(0, 4));
        assert_eq!(
            selection_html(&doc).as_deref(),
            Some("<a href=\"https://example.com\">A</a>\n\nB")
        );
        // A selected trailing separator is kept too.
        doc.set_selection(loom_writer_core::TextSelection::range(0, 2));
        assert_eq!(
            selection_html(&doc).as_deref(),
            Some("<a href=\"https://example.com\">A</a>\n")
        );
    }

    #[test]
    fn header_like_paragraphs_and_header_elements_survive_parsing() {
        let parsed = parse_html_links(
            "<a href=\"https://example.com\">Link</a>\nVersion: report\n<header>Keep</header>",
        )
        .expect("link survives");
        assert_eq!(parsed.text, "Link\nVersion: report\nKeep");
        assert_eq!(parsed.links.len(), 1);
    }

    #[test]
    fn cf_html_preamble_is_still_stripped() {
        let parsed = parse_html_links(
            "Version:0.9\r\nStartHTML:00000001\r\nStartFragment:00000002\r\n<html><body><a href=\"https://example.com\">Link</a></body></html>",
        )
        .expect("link survives");
        assert_eq!(parsed.text, "Link");
    }

    #[test]
    fn quoted_angle_bracket_does_not_end_the_tag() {
        let parsed =
            parse_html_links("<a href=\"https://example.com\" title=\"a > b\">Example</a>")
                .expect("link");
        assert_eq!(parsed.text, "Example");
        assert_eq!(parsed.links[0].title.as_deref(), Some("a > b"));
    }

    #[test]
    fn numeric_references_decode_once_in_text_and_href() {
        let parsed =
            parse_html_links("<a href=\"https://example.com/?a=&#x27;\">&#x27;</a>").expect("link");
        assert_eq!(parsed.text, "'");
        assert_eq!(parsed.links[0].href, "https://example.com/?a='");
        let literal =
            parse_html_links("<a href=\"https://example.com\">&amp;#x27;</a>").expect("link");
        assert_eq!(literal.text, "&#x27;");
    }

    #[test]
    fn unquoted_href_keeps_its_slashes() {
        let parsed =
            parse_html_links("<a href=https://example.com/pathunos>Example</a>").expect("link");
        assert_eq!(parsed.links[0].href, "https://example.com/pathunos");
    }

    #[test]
    fn offset_mapping_handles_crlf_and_multibyte_text() {
        // Tag-separated CRLF at the end must not underflow or hang.
        let tail = offset_mapping("x\r\n");
        assert_eq!(tail, vec![0, 1, 2, 2]);
        let parsed = parse_html_links("<a href=\"https://example.com\">\r<span></span>\n</a>")
            .expect("CRLF link text parses");
        assert_eq!(parsed.text, "\r\n");
        assert_eq!(offset_mapping(&parsed.text), vec![0, 1, 1]);
        // Multi-byte prefix keeps following offsets on char boundaries.
        let mapping = offset_mapping("éX\tY");
        assert_eq!(mapping[2], 2, "X starts after 2-byte é: {mapping:?}");
        assert_eq!(mapping[3], 3);
        assert_eq!(*mapping.last().unwrap(), 2 + 1 + 4 + 1);
    }
}
