//! EPUB 3 export: one XHTML chapter, a navigation list built from the
//! headings, embedded pictures and footnotes.

use std::collections::BTreeSet;

use loom_objects::HyperlinkTarget;
use loom_package::zip::{ArchiveError, PackageArchive};
use loom_text::FontWeight;

use crate::{RichBlock, WriterDocument};

/// The document as an `.epub` file.
pub fn export_epub(doc: &WriterDocument) -> Result<Vec<u8>, ArchiveError> {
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
                body.push_str("</li>\n<li>");
            }
            while lists.len() < depth {
                lists.push(tag);
                body.push_str(&format!("<{tag}><li>"));
            }
        }

        let text = inline(doc, block, &mut note_number, &mut notes);
        if list.is_some() {
            body.push_str(&text);
        } else if let Some(level) = kind
            .strip_prefix("heading")
            .and_then(|level| level.parse::<u8>().ok())
        {
            let id = format!("h{}", block.id);
            body.push_str(&format!("<h{level} id=\"{id}\">{text}</h{level}>\n"));
            let label = escape(block.text.as_str().trim());
            if !label.is_empty() {
                toc.push_str(&format!(
                    "<li><a href=\"text.xhtml#{id}\">{label}</a></li>\n"
                ));
            }
        } else if let Some(table) = block.typed_table() {
            body.push_str("<table>\n");
            for row in &table.rows {
                body.push_str("<tr>");
                for cell in row.cells.iter().filter(|cell| !cell.is_covered) {
                    body.push_str(&format!(
                        "<td colspan=\"{}\" rowspan=\"{}\">{}</td>",
                        cell.col_span,
                        cell.row_span,
                        escape(&cell.content.text())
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
                "<p><img src=\"{file}\" alt=\"{}\"/></p>\n",
                escape(&image.name)
            ));
        } else if let Some(placeholder) = block.object_placeholder() {
            body.push_str(&format!("<p>{}</p>\n", escape(&placeholder)));
        } else if kind == "quote" {
            body.push_str(&format!("<blockquote><p>{text}</p></blockquote>\n"));
        } else {
            body.push_str(&format!("<p>{text}</p>\n"));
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
         <meta property=\"dcterms:modified\">2000-01-01T00:00:00Z</meta>\n</metadata>\n\
         <manifest>\n\
         <item id=\"nav\" href=\"nav.xhtml\" media-type=\"application/xhtml+xml\" properties=\"nav\"/>\n\
         <item id=\"text\" href=\"text.xhtml\" media-type=\"application/xhtml+xml\"/>\n\
         {manifest}</manifest>\n<spine><itemref idref=\"text\"/></spine>\n</package>\n",
        escape(doc.id.as_str())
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
    book.to_bytes_with_first("mimetype")
}

/// The block's text with its formatting, links and footnote references.
fn inline(doc: &WriterDocument, block: &RichBlock, number: &mut u32, notes: &mut String) -> String {
    let text = block.text.as_str();
    let links = doc.hyperlinks.for_block(block.id);
    let footnotes: Vec<_> = doc
        .footnotes
        .iter()
        .filter(|note| note.block_id == block.id)
        .collect();
    let mut cuts = BTreeSet::from([0, text.len()]);
    cuts.extend(block.runs.iter().flat_map(|run| [run.start, run.end]));
    cuts.extend(links.iter().flat_map(|span| [span.start, span.end]));
    cuts.extend(footnotes.iter().map(|note| note.offset));
    cuts.retain(|&cut| cut <= text.len() && text.is_char_boundary(cut));
    let cuts: Vec<usize> = cuts.into_iter().collect();

    let mut out = String::new();
    for (index, &start) in cuts.iter().enumerate() {
        for note in footnotes.iter().filter(|note| note.offset == start) {
            *number += 1;
            out.push_str(&format!(
                "<sup><a epub:type=\"noteref\" href=\"#fn{}\">{number}</a></sup>",
                note.id
            ));
            notes.push_str(&format!(
                "<aside epub:type=\"footnote\" id=\"fn{}\"><p>{number}. {}</p></aside>\n",
                note.id,
                escape(&note.body)
            ));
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
