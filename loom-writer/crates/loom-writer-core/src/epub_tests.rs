use super::*;
use crate::{FootnoteEntry, InlineImage};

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

    let bytes = export_epub(&doc).expect("export").bytes;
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
    let bytes = export_epub(&doc).expect("export").bytes;
    let book = PackageArchive::from_bytes(&bytes).expect("zip");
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

    let bytes = export_epub(&doc).expect("export").bytes;
    let book = PackageArchive::from_bytes(&bytes).expect("zip");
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
    let bytes = export_epub(&doc).expect("export").bytes;
    let book = PackageArchive::from_bytes(&bytes).expect("zip");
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

/// Checks the EPUB 3 package rules the reader depends on: a stored `mimetype`
/// first, a container that names an OPF, a manifest whose files all exist, a
/// spine that names manifest items, and one navigation document.
fn assert_valid_package(bytes: &[u8]) -> PackageArchive {
    assert_eq!(&bytes[0..4], b"PK\x03\x04", "zip local header");
    assert_eq!(&bytes[8..10], &[0, 0], "mimetype is stored, not deflated");
    assert_eq!(&bytes[30..38], b"mimetype");
    let book = PackageArchive::from_bytes(bytes).expect("zip");
    let read = |path: &str| {
        let data = book.get(path).unwrap_or_else(|| panic!("missing {path}"));
        String::from_utf8(data.to_vec()).expect("utf-8")
    };
    assert_eq!(read("mimetype"), "application/epub+zip");
    let container_text = read("META-INF/container.xml");
    let container = roxmltree::Document::parse(&container_text).expect("xml");
    let opf_path = container
        .descendants()
        .find(|n| n.has_tag_name("rootfile"))
        .and_then(|n| n.attribute("full-path"))
        .expect("rootfile")
        .to_string();
    let opf_text = read(&opf_path);
    let opf = roxmltree::Document::parse(&opf_text).expect("opf xml");
    for tag in ["identifier", "title", "language"] {
        assert!(
            opf.descendants().any(|n| n.tag_name().name() == tag),
            "metadata lacks dc:{tag}"
        );
    }
    let dir = opf_path.rsplit_once('/').map_or("", |(dir, _)| dir);
    let mut manifest_ids = BTreeSet::new();
    let mut nav_items = 0;
    for item in opf.descendants().filter(|n| n.has_tag_name("item")) {
        let id = item.attribute("id").expect("item id");
        assert!(manifest_ids.insert(id.to_string()), "duplicate id {id}");
        let href = item.attribute("href").expect("item href");
        let path = if dir.is_empty() {
            href.to_string()
        } else {
            format!("{dir}/{href}")
        };
        assert!(
            book.get(&path).is_some(),
            "manifest lists missing file {path}"
        );
        assert!(
            item.attribute("media-type").is_some(),
            "{id} has no media type"
        );
        if item
            .attribute("properties")
            .is_some_and(|p| p.split(' ').any(|p| p == "nav"))
        {
            nav_items += 1;
            let nav_text = read(&path);
            let nav = roxmltree::Document::parse(&nav_text).expect("nav xml");
            assert!(
                nav.descendants().any(|n| n.has_tag_name("nav")
                    && n.attribute(("http://www.idpf.org/2007/ops", "type")) == Some("toc")),
                "navigation document has no toc nav"
            );
        }
    }
    assert_eq!(nav_items, 1, "exactly one navigation document");
    let spine: Vec<_> = opf
        .descendants()
        .filter(|n| n.has_tag_name("itemref"))
        .filter_map(|n| n.attribute("idref"))
        .collect();
    assert!(!spine.is_empty(), "spine is empty");
    for idref in spine {
        assert!(
            manifest_ids.contains(idref),
            "spine names unknown item {idref}"
        );
    }
    book
}

fn text_of(book: &PackageArchive) -> String {
    String::from_utf8(book.get("OEBPS/text.xhtml").expect("text").to_vec()).expect("utf-8")
}

#[test]
fn a_plain_document_exports_a_valid_package_and_omits_nothing() {
    let mut doc = WriterDocument::new("draft", "Plain");
    doc.blocks = vec![RichBlock::new(1, "paragraph", "Just text.")];
    let export = export_epub(&doc).expect("export");
    assert!(export.omitted.is_empty(), "{:?}", export.omitted);
    assert_valid_package(&export.bytes);
}

#[test]
fn alignment_and_right_to_left_direction_are_carried() {
    let mut doc = WriterDocument::new("draft", "Align");
    let mut centred = RichBlock::new(1, "paragraph", "middle");
    centred.style.alignment = Alignment::Center;
    let mut hebrew = RichBlock::new(2, "paragraph", "\u{5e9}\u{5dc}\u{5d5}\u{5dd}");
    hebrew.style.direction = ParagraphDirection::RightToLeft;
    let mut heading = RichBlock::new(3, "heading2", "right");
    heading.style.alignment = Alignment::Right;
    let mut left = RichBlock::new(4, "paragraph", "plain");
    left.style.alignment = Alignment::Left;
    doc.blocks = vec![centred, hebrew, heading, left];

    let bytes = export_epub(&doc).expect("export").bytes;
    let book = assert_valid_package(&bytes);
    let text = text_of(&book);
    assert!(
        text.contains("<p style=\"text-align:center\">middle</p>"),
        "{text}"
    );
    // Right-to-left text starts at the right, so its start alignment is right.
    assert!(
        text.contains("<p dir=\"rtl\" style=\"text-align:right\">"),
        "{text}"
    );
    assert!(
        text.contains("<h2 id=\"h3\" style=\"text-align:right\">right</h2>"),
        "{text}"
    );
    assert!(
        text.contains("<p>plain</p>"),
        "default left text has no attribute: {text}"
    );
}

#[test]
fn list_items_and_quotes_keep_their_alignment() {
    let mut doc = WriterDocument::new("draft", "Lists");
    let mut item = RichBlock::new(1, "list-bulleted", "item");
    item.style.alignment = Alignment::Center;
    let mut quote = RichBlock::new(2, "quote", "quoted");
    quote.style.alignment = Alignment::Justify;
    doc.blocks = vec![item, quote];
    let bytes = export_epub(&doc).expect("export").bytes;
    let book = assert_valid_package(&bytes);
    let text = text_of(&book);
    assert!(
        text.contains("<ul><li style=\"text-align:center\">item"),
        "{text}"
    );
    assert!(
        text.contains("<blockquote><p style=\"text-align:justify\">quoted</p></blockquote>"),
        "{text}"
    );
}

#[test]
fn a_tracked_deletion_is_not_published() {
    let mut doc = WriterDocument::new("draft", "Report");
    doc.blocks = vec![RichBlock::new(1, "paragraph", "Keep this part.")];
    doc.tracked_changes.set_author("Reviewer").expect("author");
    doc.tracked_changes.set_recording(true);
    let removed = crate::RevisionPayload {
        text: "secret ".into(),
        runs: Vec::new(),
    };
    doc.record_revision(
        crate::RevisionKind::Deletion,
        1,
        10..10,
        Some(removed),
        None,
    )
    .expect("tracked deletion")
    .expect("recorded");

    let export = export_epub(&doc).expect("export");
    let text = text_of(&assert_valid_package(&export.bytes));
    assert!(!text.contains("secret"), "{text}");
    assert_eq!(
        export.omitted,
        ["1 tracked change(s), exported as if accepted and without markup"]
    );
}

#[test]
fn content_the_epub_cannot_carry_is_listed_for_the_user() {
    let mut doc = WriterDocument::new("draft", "Report");
    doc.blocks = vec![RichBlock::new(
        1,
        "paragraph",
        "See the site and the section.",
    )];
    doc.header_footer.header_text = "Confidential".into();
    doc.layout_settings.columns = crate::ColumnCount::TwoColumns;
    doc.hyperlinks
        .set(crate::hyperlinks::HyperlinkSpan::bookmark(
            1,
            0..3,
            "part",
            None,
        ));
    doc.hyperlinks.set(
        crate::hyperlinks::HyperlinkSpan::url(1, 4..7, "https://example.com", None).expect("url"),
    );
    let mut styled = RichBlock::new(2, "paragraph", "coloured");
    let style = loom_text::CharacterStyle {
        color: Some("#ff0000".into()),
        ..Default::default()
    };
    styled.runs = vec![loom_text::StyleRun {
        start: 0,
        end: 8,
        style,
    }];
    doc.blocks.push(styled);

    let export = export_epub(&doc).expect("export");
    let joined = export.omitted.join("\n");
    assert!(
        joined.contains("headers, footers and watermark"),
        "{joined}"
    );
    assert!(joined.contains("multi-column"), "{joined}");
    assert!(
        joined.contains("1 link(s) other than web and mail"),
        "{joined}"
    );
    assert!(
        joined.contains("font colour, highlight and size"),
        "{joined}"
    );
    assert_eq!(export.omitted.len(), 4, "{joined}");
    // The https link is still live.
    let book = assert_valid_package(&export.bytes);
    assert!(text_of(&book).contains("<a href=\"https://example.com\">"));
}

#[test]
fn an_embedded_picture_is_a_manifest_item_the_package_can_read() {
    let mut png = Vec::new();
    image::RgbaImage::from_pixel(4, 3, image::Rgba([200, 30, 30, 255]))
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .expect("png");
    let picture = InlineImage::from_bytes("red.png", png).expect("picture");
    let mut doc = WriterDocument::new("draft", "Picture");
    doc.insert_image_block(0, picture).expect("image block");

    let export = export_epub(&doc).expect("export");
    let book = assert_valid_package(&export.bytes);
    let text = text_of(&book);
    let src = text
        .split("<img src=\"")
        .nth(1)
        .and_then(|rest| rest.split('"').next())
        .expect("image reference");
    assert!(src.ends_with(".png"), "{src}");
    assert!(
        book.get(&format!("OEBPS/{src}")).is_some(),
        "picture is packaged"
    );
    assert!(text.contains("alt=\"red.png\""), "{text}");
    assert_eq!(export.omitted, ["image size, wrapping and borders"]);
}
