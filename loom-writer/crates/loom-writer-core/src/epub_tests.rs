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
