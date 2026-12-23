//! XML shapes other producers write that the importer must accept (issue #192).

use super::{import_docx, PackageArchive};
use crate::WriterDocument;

const W: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";

fn import_body(body: &str) -> WriterDocument {
    let xml = format!(r#"<w:document xmlns:w="{W}"><w:body>{body}</w:body></w:document>"#);
    let mut archive = PackageArchive::new();
    archive
        .add("word/document.xml", xml.into_bytes())
        .expect("add document part");
    import_docx(&archive.to_bytes().expect("package")).expect("document imports")
}

fn texts(doc: &WriterDocument) -> Vec<&str> {
    doc.blocks.iter().map(|block| block.text.as_str()).collect()
}

#[test]
fn empty_text_nodes_and_single_quoted_page_breaks_import() {
    let doc = import_body(
        "<w:p><w:r><w:t/></w:r><w:r><w:t>a</w:t><w:br w:type='page'/><w:t>b</w:t></w:r></w:p>",
    );
    assert_eq!(texts(&doc), ["a\u{c}b"]);
}

#[test]
fn comments_and_cdata_do_not_change_what_is_parsed() {
    let doc = import_body(
        "<w:p><!-- </w:p></w:body> --><w:r><w:t><![CDATA[<kept>]]></w:t></w:r></w:p>\
         <w:p><w:r><w:t>next</w:t></w:r></w:p>",
    );
    assert_eq!(texts(&doc), ["<kept>", "next"]);
}

#[test]
fn words_sharing_a_paragraph_with_a_picture_survive() {
    let mut png = Vec::new();
    image::RgbaImage::from_pixel(1, 1, image::Rgba([1, 2, 3, 255]))
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .expect("encode tiny PNG");
    let mut archive = PackageArchive::new();
    let xml = format!(
        r#"<w:document xmlns:w="{W}" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><w:body><w:p><w:r><w:t>caption</w:t></w:r><w:r><w:drawing><a:blip r:embed="rId1"/></w:drawing></w:r></w:p></w:body></w:document>"#
    );
    for (path, bytes) in [
        ("word/document.xml", xml.into_bytes()),
        ("word/media/p.png", png),
        (
            "word/_rels/document.xml.rels",
            br#"<Relationships xmlns='http://schemas.openxmlformats.org/package/2006/relationships'><Relationship Id='rId1' Target='media/p.png'/></Relationships>"#
                .to_vec(),
        ),
    ] {
        archive.add(path, bytes).expect("add part");
    }
    let doc = import_docx(&archive.to_bytes().expect("package")).expect("document imports");
    assert!(doc.blocks[0].image.is_some());
    assert_eq!(doc.blocks[1].text.as_str(), "caption");
}

#[test]
fn proofing_marks_and_empty_revision_wrappers_do_not_reject_the_document() {
    let doc = import_body(
        "<w:p><w:ins w:id=\"1\" w:author=\"a\"/><w:r><w:rPr><w:rPrChange w:id=\"2\" w:author=\"a\">\
         <w:rPr><w:lang w:val=\"en-US\"/><w:noProof/></w:rPr></w:rPrChange></w:rPr><w:t>x</w:t></w:r></w:p>",
    );
    assert_eq!(texts(&doc), ["x"]);
}

#[test]
fn a_nested_table_does_not_end_the_outer_one() {
    let cell = |text: &str| format!("<w:tc><w:p><w:r><w:t>{text}</w:t></w:r></w:p></w:tc>");
    let inner = format!("<w:tbl><w:tr>{}</w:tr></w:tbl>", cell("inner"));
    let doc = import_body(&format!(
        "<w:tbl><w:tr><w:tc>{inner}<w:p/></w:tc>{}</w:tr><w:tr>{}{}</w:tr></w:tbl>\
         <w:p><w:r><w:t>after</w:t></w:r></w:p>",
        cell("B1"),
        cell("A2"),
        cell("B2"),
    ));
    assert_eq!(doc.blocks.len(), 2, "{:?}", texts(&doc));
    let table = doc.blocks[0].table.as_deref().expect("table block");
    assert_eq!(table.rows.len(), 2);
    assert_eq!(table.rows[0].cells[0].content.text(), "inner");
    assert_eq!(table.rows[1].cells[1].content.text(), "B2");
    assert_eq!(doc.blocks[1].text.as_str(), "after");
}
