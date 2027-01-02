//! EPUB 3 export: one XHTML chapter, a navigation list built from the
//! headings, embedded pictures and footnotes.

use std::collections::BTreeSet;
use std::time::{SystemTime, UNIX_EPOCH};

use loom_objects::HyperlinkTarget;
use loom_objects::TextRun;
use loom_package::zip::{ArchiveError, PackageArchive};
use loom_text::{Alignment, FontWeight, ParagraphDirection};

use crate::tables::TableTextMap;
use crate::{FootnoteEntry, RichBlock, WriterDocument};

/// An EPUB file and the document content it could not carry.
#[derive(Debug, Clone, PartialEq)]
pub struct EpubExport {
    /// The `.epub` file bytes.
    pub bytes: Vec<u8>,
    /// One sentence per kind of content left out or changed, for the user to read.
    /// Empty when the EPUB carries everything the document holds.
    pub omitted: Vec<String>,
}

/// The document as an `.epub` file, with what the format cannot carry.
pub fn export_epub(doc: &WriterDocument) -> Result<EpubExport, ArchiveError> {
    let mut book = PackageArchive::new();
    let mut body = String::new();
    let mut toc = String::new();
    let mut notes = String::new();
    let mut manifest = String::new();
    // Open list tags, one per nesting level.
    let mut lists: Vec<&str> = Vec::new();
    let mut note_number = 0;

    for block in &doc.blocks {
        let kind = block.kind.as_str();
        let attrs = paragraph_attrs(block);
        let list = match kind {
            "list-bulleted" => Some("ul"),
            "list-numbered" => Some("ol"),
            _ => None,
        };
        let depth = list.map_or(0, |_| usize::from(block.effective_list_level()) + 1);
        while lists.len() > depth || (lists.len() == depth && lists.last() != list.as_ref()) {
            let Some(tag) = lists.pop() else { break };
            body.push_str(&format!("</li></{tag}>\n"));
        }
        if let Some(tag) = list {
            if lists.len() == depth {
                body.push_str(&format!("</li>\n<li{attrs}>"));
            }
            while lists.len() < depth {
                // A level entered without a parent item is only a wrapper. It
                // is a block, not a list item, so it shows no marker and takes
                // no number, and the items it holds number from one.
                let wrapper = lists.len() + 1 < depth;
                lists.push(tag);
                let item = if wrapper {
                    "<li style=\"display:block;list-style:none\">".to_string()
                } else {
                    format!("<li{attrs}>")
                };
                body.push_str(&format!("<{tag}>{item}"));
            }
        }

        // These blocks do not print their own text, so their references are placed below.
        let object = list.is_none()
            && (block.typed_table().is_some()
                || block.image.is_some()
                || block.object_placeholder().is_some());
        let text = if object {
            String::new()
        } else {
            inline(doc, block, &mut note_number, &mut notes)
        };
        if list.is_some() {
            body.push_str(&text);
        } else if let Some(level) = kind
            .strip_prefix("heading")
            .and_then(|level| level.parse::<u8>().ok())
        {
            let id = format!("h{}", block.id);
            body.push_str(&format!("<h{level} id=\"{id}\"{attrs}>{text}</h{level}>\n"));
            let label = escape(block.text.as_str().trim());
            if !label.is_empty() {
                toc.push_str(&format!(
                    "<li><a href=\"text.xhtml#{id}\">{label}</a></li>\n"
                ));
            }
        } else if let Some(table) = block.typed_table() {
            let map = TableTextMap::new(table);
            let anchored = footnotes_of(doc, block);
            body.push_str("<table>\n");
            for (r, row) in table.rows.iter().enumerate() {
                body.push_str("<tr>");
                for (c, cell) in row.cells.iter().enumerate() {
                    if cell.is_covered {
                        continue;
                    }
                    // Each reference sits at its own offset in the cell's text.
                    let cell_start = map.cell_range(r, c).map_or(0, |range| range.start);
                    let mut marks = Vec::new();
                    for note in &anchored {
                        if map.cell_at(note.offset) == Some((r, c)) {
                            let relative = note.offset.saturating_sub(cell_start);
                            marks.push((relative, note_ref(note, &mut note_number, &mut notes)));
                        }
                    }
                    let content = cell_inline_with_marks(&cell.content.runs, &marks);
                    body.push_str(&format!(
                        "<td colspan=\"{}\" rowspan=\"{}\">{content}</td>",
                        cell.col_span, cell.row_span
                    ));
                }
                body.push_str("</tr>\n");
            }
            body.push_str("</table>\n");
        } else if let Some(image) = &block.image {
            let file = format!("image{}.{}", block.id, image.format.extension());
            book.add(&format!("OEBPS/{file}"), image.bytes.to_vec())?;
            manifest.push_str(&format!(
                "<item id=\"i{}\" href=\"{file}\" media-type=\"{}\"/>\n",
                block.id,
                image.format.mime()
            ));
            body.push_str(&format!(
                "<p><img src=\"{file}\" alt=\"{}\"/>{}</p>\n",
                escape(&image.name),
                block_refs(doc, block, &mut note_number, &mut notes)
            ));
        } else if let Some(placeholder) = block.object_placeholder() {
            body.push_str(&format!(
                "<p>{}{}</p>\n",
                escape(&placeholder),
                block_refs(doc, block, &mut note_number, &mut notes)
            ));
        } else if kind == "quote" {
            body.push_str(&format!("<blockquote><p{attrs}>{text}</p></blockquote>\n"));
        } else {
            body.push_str(&format!("<p{attrs}>{text}</p>\n"));
        }
    }
    while let Some(tag) = lists.pop() {
        body.push_str(&format!("</li></{tag}>\n"));
    }

    let title = match doc.title.trim() {
        "" => "Untitled".to_string(),
        title => escape(title),
    };
    // A navigation list may not be empty.
    if toc.is_empty() {
        toc = format!("<li><a href=\"text.xhtml\">{title}</a></li>\n");
    }
    let page = |content: &str| {
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
             <html xmlns=\"http://www.w3.org/1999/xhtml\" xmlns:epub=\"http://www.idpf.org/2007/ops\">\n\
             <head><title>{title}</title></head>\n<body>\n{content}</body>\n</html>\n"
        )
    };
    let opf = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <package xmlns=\"http://www.idpf.org/2007/opf\" version=\"3.0\" unique-identifier=\"id\">\n\
         <metadata xmlns:dc=\"http://purl.org/dc/elements/1.1/\">\n\
         <dc:identifier id=\"id\">urn:loom:{}</dc:identifier>\n\
         <dc:title>{title}</dc:title>\n<dc:language>und</dc:language>\n\
         <meta property=\"dcterms:modified\">{}</meta>\n</metadata>\n\
         <manifest>\n\
         <item id=\"nav\" href=\"nav.xhtml\" media-type=\"application/xhtml+xml\" properties=\"nav\"/>\n\
         <item id=\"text\" href=\"text.xhtml\" media-type=\"application/xhtml+xml\"/>\n\
         {manifest}</manifest>\n<spine><itemref idref=\"text\"/></spine>\n</package>\n",
        escape(doc.id.as_str()),
        utc_timestamp(SystemTime::now())
    );
    let container = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
        <container version=\"1.0\" xmlns=\"urn:oasis:names:tc:opendocument:xmlns:container\">\n\
        <rootfiles><rootfile full-path=\"OEBPS/content.opf\" \
        media-type=\"application/oebps-package+xml\"/></rootfiles>\n</container>\n";

    book.add("mimetype", b"application/epub+zip".to_vec())?;
    book.add("META-INF/container.xml", container.into())?;
    book.add("OEBPS/content.opf", opf.into())?;
    book.add(
        "OEBPS/nav.xhtml",
        page(&format!("<nav epub:type=\"toc\"><ol>\n{toc}</ol></nav>\n")).into(),
    )?;
    book.add("OEBPS/text.xhtml", page(&format!("{body}{notes}")).into())?;
    Ok(EpubExport {
        bytes: book.to_bytes_with_first("mimetype")?,
        omitted: omitted_content(doc),
    })
}

/// The paragraph's `dir` and `text-align` attributes. Left alignment and
/// left-to-right text are the defaults and need no attribute.
fn paragraph_attrs(block: &RichBlock) -> String {
    let text = block.text.as_str();
    let direction = block.style.direction;
    let rtl = match direction {
        ParagraphDirection::Auto => loom_text::starts_rtl(text),
        ParagraphDirection::LeftToRight => false,
        ParagraphDirection::RightToLeft => true,
    };
    let mut attrs = String::new();
    if rtl {
        attrs.push_str(" dir=\"rtl\"");
    }
    let align = match block
        .style
        .alignment
        .resolve_with_direction(text, direction)
    {
        Alignment::Center => "center",
        Alignment::Right => "right",
        Alignment::Justify => "justify",
        Alignment::Start | Alignment::End | Alignment::Left => "",
    };
    if !align.is_empty() {
        attrs.push_str(&format!(" style=\"text-align:{align}\""));
    }
    attrs
}

/// What the EPUB leaves out or changes, in the order a reader meets it.
fn omitted_content(doc: &WriterDocument) -> Vec<String> {
    let mut notes = Vec::new();
    let header = &doc.header_footer;
    if [
        &header.header_text,
        &header.footer_text,
        &header.watermark_text,
    ]
    .iter()
    .any(|text| !text.trim().is_empty())
    {
        notes.push("headers, footers and watermark text".into());
    }
    if doc.layout_settings.columns != crate::ColumnCount::Single {
        notes.push("multi-column layout (text flows in one column)".into());
    }
    if !doc.comments.is_empty() {
        notes.push(format!("{} comment thread(s)", doc.comments.len()));
    }
    let revisions = doc.tracked_changes.revisions().len();
    if revisions > 0 {
        notes.push(format!(
            "{revisions} tracked change(s), where inserted and deleted text both appear unmarked"
        ));
    }
    let (mut links, mut objects, mut images, mut tables, mut styled) = (0, 0, 0, 0, false);
    for block in &doc.blocks {
        links += doc
            .hyperlinks
            .for_block(block.id)
            .iter()
            .filter(|span| !exported_link(&span.link.target))
            .count();
        if block.typed_table().is_some() {
            tables += 1;
        } else if block.image.is_some() {
            images += 1;
        } else if block.object_placeholder().is_some() {
            objects += 1;
        }
        styled |= block.runs.iter().any(|run| {
            let style = &run.style;
            style.color.is_some() || style.background.is_some() || style.explicit_size
        });
    }
    if links > 0 {
        notes.push(format!(
            "{links} link(s) other than web and mail addresses, shown as plain text"
        ));
    }
    if objects > 0 {
        notes.push(format!(
            "{objects} chart, equation or object(s), shown as text placeholders"
        ));
    }
    if images > 0 {
        notes.push("image size, wrapping and borders".into());
    }
    if tables > 0 {
        notes.push("table borders, shading and column widths".into());
    }
    if styled {
        notes.push("font colour, highlight and size".into());
    }
    notes
}

/// Whether the EPUB keeps a link live: only web and mail addresses do.
fn exported_link(target: &HyperlinkTarget) -> bool {
    match target {
        HyperlinkTarget::Url(url) => url.starts_with("https://") || url.starts_with("http://"),
        HyperlinkTarget::Email(_) => true,
        HyperlinkTarget::Bookmark(_)
        | HyperlinkTarget::Slide(_)
        | HyperlinkTarget::CellRange(_) => false,
    }
}

/// The block's text with its formatting, links and footnote references.
fn inline(doc: &WriterDocument, block: &RichBlock, number: &mut u32, notes: &mut String) -> String {
    let text = block.text.as_str();
    let links = doc.hyperlinks.for_block(block.id);
    let footnotes = footnotes_of(doc, block);
    let mut cuts = BTreeSet::from([0, text.len()]);
    cuts.extend(block.runs.iter().flat_map(|run| [run.start, run.end]));
    cuts.extend(links.iter().flat_map(|span| [span.start, span.end]));
    cuts.extend(footnotes.iter().map(|note| note.offset));
    cuts.retain(|&cut| cut <= text.len() && text.is_char_boundary(cut));
    let cuts: Vec<usize> = cuts.into_iter().collect();

    let mut out = String::new();
    for (index, &start) in cuts.iter().enumerate() {
        for note in footnotes.iter().filter(|note| note.offset == start) {
            out.push_str(&note_ref(note, number, notes));
        }
        let Some(&end) = cuts.get(index + 1) else {
            break;
        };
        let mut piece = escape(&text[start..end]).replace('\n', "<br/>");
        if let Some(run) = block
            .runs
            .iter()
            .find(|r| r.start <= start && start < r.end)
        {
            let style = &run.style;
            for (on, tag) in [
                (style.weight.numeric() >= FontWeight::Bold.numeric(), "b"),
                (style.italic, "i"),
                (style.underline, "u"),
                (style.strikethrough, "s"),
                (style.superscript, "sup"),
                (style.subscript, "sub"),
            ] {
                if on {
                    piece = format!("<{tag}>{piece}</{tag}>");
                }
            }
        }
        if let Some(span) = links.iter().find(|l| l.start <= start && start < l.end) {
            // Only web and mail addresses leave the document as live links.
            let url = match &span.link.target {
                HyperlinkTarget::Url(url)
                    if url.starts_with("https://") || url.starts_with("http://") =>
                {
                    Some(url.clone())
                }
                HyperlinkTarget::Email(address) => Some(format!("mailto:{address}")),
                _ => None,
            };
            if let Some(url) = url {
                piece = format!("<a href=\"{}\">{piece}</a>", escape(&url));
            }
        }
        out.push_str(&piece);
    }
    out
}

fn footnotes_of<'a>(doc: &'a WriterDocument, block: &RichBlock) -> Vec<&'a FootnoteEntry> {
    let mut notes: Vec<_> = doc
        .footnotes
        .iter()
        .filter(|note| note.block_id == block.id)
        .collect();
    notes.sort_by_key(|note| note.offset);
    notes
}

/// The numbered reference for one footnote; its body is added to `notes`.
fn note_ref(note: &FootnoteEntry, number: &mut u32, notes: &mut String) -> String {
    *number += 1;
    notes.push_str(&format!(
        "<aside epub:type=\"footnote\" id=\"fn{}\"><p>{number}. {}</p></aside>\n",
        note.id,
        escape(&note.body)
    ));
    format!(
        "<sup><a epub:type=\"noteref\" href=\"#fn{}\">{number}</a></sup>",
        note.id
    )
}

fn block_refs(
    doc: &WriterDocument,
    block: &RichBlock,
    number: &mut u32,
    notes: &mut String,
) -> String {
    footnotes_of(doc, block)
        .into_iter()
        .map(|note| note_ref(note, number, notes))
        .collect()
}

/// A table cell's runs with their emphasis, with each `(offset, html)` mark
/// placed at that cell-relative byte offset. A run is split where a mark falls;
/// marks past the cell's text go at its end.
fn cell_inline_with_marks(runs: &[TextRun], marks: &[(usize, String)]) -> String {
    let mut out = String::new();
    let mut pending = marks.iter().peekable();
    let mut run_start = 0usize;
    for run in runs.iter().filter(|run| !run.text.is_empty()) {
        let text = run.text.as_str();
        let run_end = run_start + text.len();
        let mut local = 0usize;
        while let Some((offset, html)) = pending.peek() {
            if *offset > run_end {
                break;
            }
            let mut cut = offset.saturating_sub(run_start).clamp(local, text.len());
            while cut < text.len() && !text.is_char_boundary(cut) {
                cut += 1;
            }
            if cut > local {
                out.push_str(&styled_run_text(run, &text[local..cut]));
                local = cut;
            }
            out.push_str(html);
            pending.next();
        }
        if local < text.len() {
            out.push_str(&styled_run_text(run, &text[local..]));
        }
        run_start = run_end;
    }
    for (_, html) in pending {
        out.push_str(html);
    }
    out
}

/// One piece of a run's text with the run's emphasis and link.
fn styled_run_text(run: &TextRun, text: &str) -> String {
    let mut piece = escape(text).replace('\n', "<br/>");
    for (on, tag) in [
        (run.bold, "b"),
        (run.italic, "i"),
        (run.underline, "u"),
        (run.strikethrough, "s"),
        (run.superscript, "sup"),
        (run.subscript, "sub"),
    ] {
        if on {
            piece = format!("<{tag}>{piece}</{tag}>");
        }
    }
    piece
}

/// `time` as the `YYYY-MM-DDThh:mm:ssZ` form EPUB requires.
fn utc_timestamp(time: SystemTime) -> String {
    let secs = time.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let (days, clock) = (secs / 86_400, secs % 86_400);
    // Days since 1970 to a civil date (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let (era, doe) = (z / 146_097, z % 146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + u64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        clock / 3600,
        clock / 60 % 60,
        clock % 60
    )
}

/// Escapes text for XML and drops the characters XML 1.0 cannot hold.
fn escape(text: &str) -> String {
    text.chars()
        .filter(|&c| {
            matches!(c, '\t' | '\n' | '\r') || (c >= ' ' && c != '\u{fffe}' && c != '\u{ffff}')
        })
        .collect::<String>()
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

#[cfg(test)]
#[path = "epub_tests.rs"]
mod tests;
