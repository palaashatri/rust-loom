use super::*;
use crate::FootnoteEntry;

#[test]
fn epub_has_mimetype_first_navigation_lists_and_escaped_text() {
    let mut doc = WriterDocument::new("draft", "Draft");
    doc.blocks = vec![
        RichBlock::new(1, "heading1", "Intro <&>"),
        RichBlock::new(2, "list-bulleted", "first"),
        RichBlock::new(3, "list-numbered", "second"),
    ];
    doc.footnotes.push(FootnoteEntry {
        id: 7,
        block_id: doc.blocks[1].id,
        offset: 5,
        body: "note & more".into(),
    });

    let bytes = export_epub(&doc).expect("export");
    // EPUB readers sniff the first entry: stored `mimetype`, then its bytes.
    assert_eq!(&bytes[30..38], b"mimetype");
    assert_eq!(&bytes[38..58], b"application/epub+zip");

    let book = PackageArchive::from_bytes(&bytes).expect("zip");
    let read = |path: &str| String::from_utf8(book.get(path).expect(path).to_vec()).unwrap();
    let text = read("OEBPS/text.xhtml");
    assert!(text.contains("Intro &lt;&amp;&gt;</h1>"), "{text}");
    assert!(
        text.contains(
            "<ul><li>first<sup><a epub:type=\"noteref\" href=\"#fn7\">1</a></sup></li></ul>"
        ),
        "{text}"
    );
    assert!(text.contains("<ol><li>second</li></ol>"), "{text}");
    assert!(text.contains("note &amp; more</p></aside>"), "{text}");
    assert!(read("OEBPS/nav.xhtml").contains("Intro &lt;&amp;&gt;</a>"));
    // Every part is well-formed XML.
    for path in book.paths() {
        if path != "mimetype" {
            roxmltree::Document::parse(&read(path)).unwrap_or_else(|e| panic!("{path}: {e}"));
        }
    }
}

#[test]
fn table_cells_keep_emphasis_and_their_footnote_references() {
    let mut doc = WriterDocument::new("draft", "Draft");
    doc.blocks = vec![RichBlock::new(1, "paragraph", "")];
    doc.insert_table_block(0, 1, 2).expect("table");
    let block = doc
        .blocks
        .iter_mut()
        .find(|b| b.table.is_some())
        .expect("table");
    let id = block.id;
    let table = std::sync::Arc::make_mut(block.table.as_mut().expect("table"));
    let mut run = loom_objects::TextRun::plain("bold");
    run.bold = true;
    table.rows[0].cells[0].content.runs = vec![run];
    doc.footnotes.push(FootnoteEntry {
        id: 3,
        block_id: id,
        // The end of the cell's text "bold": the reference follows it.
        offset: 4,
        body: "in a cell".into(),
    });
    let book = PackageArchive::from_bytes(&export_epub(&doc).expect("export")).expect("zip");
    let text = String::from_utf8(book.get("OEBPS/text.xhtml").expect("text").to_vec()).unwrap();
    assert!(
        text.contains("<b>bold</b><sup><a epub:type=\"noteref\" href=\"#fn3\">"),
        "{text}"
    );
}

#[test]
fn a_nested_item_without_a_parent_shows_no_marker_or_number() {
    let mut doc = WriterDocument::new("draft", "Draft");
    let mut deep = RichBlock::new(1, "list-numbered", "deep");
    deep.style.list_level = 2;
    let mut next = RichBlock::new(2, "list-numbered", "first real");
    next.style.list_level = 0;
    doc.blocks = vec![deep, next];

    let book = PackageArchive::from_bytes(&export_epub(&doc).expect("export")).expect("zip");
    let text = String::from_utf8(book.get("OEBPS/text.xhtml").expect("text").to_vec()).unwrap();
    // The outer wrapper is a block: it renders no marker and takes no number.
    assert!(
        text.contains(
            "<ol><li style=\"display:block;list-style:none\"><ol><li style=\"display:block;list-style:none\"><ol><li>deep"
        ),
        "{text}"
    );
    roxmltree::Document::parse(&text).expect("well-formed");
}

#[test]
fn a_table_cell_reference_sits_at_its_offset_in_the_text() {
    let mut doc = WriterDocument::new("draft", "Draft");
    doc.blocks = vec![RichBlock::new(1, "paragraph", "")];
    doc.insert_table_block(0, 1, 2).expect("table");
    let block = doc
        .blocks
        .iter_mut()
        .find(|b| b.table.is_some())
        .expect("table");
    let id = block.id;
    let table = std::sync::Arc::make_mut(block.table.as_mut().expect("table"));
    table.rows[0].cells[0].content.runs = vec![loom_objects::TextRun::plain("ab")];
    doc.footnotes.push(FootnoteEntry {
        id: 4,
        block_id: id,
        offset: 1,
        body: "between".into(),
    });
    let book = PackageArchive::from_bytes(&export_epub(&doc).expect("export")).expect("zip");
    let text = String::from_utf8(book.get("OEBPS/text.xhtml").expect("text").to_vec()).unwrap();
    assert!(
        text.contains("a<sup><a epub:type=\"noteref\" href=\"#fn4\">1</a></sup>b"),
        "{text}"
    );
}

#[test]
fn timestamps_are_utc_calendar_dates() {
    let at = |secs| utc_timestamp(UNIX_EPOCH + std::time::Duration::from_secs(secs));
    assert_eq!(at(0), "1970-01-01T00:00:00Z");
    assert_eq!(at(951_825_599), "2000-02-29T11:59:59Z");
    assert_eq!(at(1_798_761_599), "2026-12-31T23:59:59Z");
}
