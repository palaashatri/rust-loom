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

#[test]
fn nested_list_levels_and_reprefixed_chart_math_and_dc_parts_import() {
    let doc = import_body(
        "<w:p><w:pPr><w:numPr><w:ilvl w:val=\"0\"/><w:numId w:val=\"1\"/></w:numPr></w:pPr>\
         <w:r><w:t>i</w:t></w:r><w:r><w:pict><w:txbxContent><w:p><w:pPr><w:numPr>\
         <w:ilvl w:val=\"3\"/><w:numId w:val=\"1\"/></w:numPr></w:pPr></w:p></w:txbxContent>\
         </w:pict></w:r></w:p>",
    );
    assert_eq!(doc.blocks[0].style.list_level, 0);
    let out = super::import::normalize_for_test(
        r#"<x:a xmlns:x="http://schemas.openxmlformats.org/drawingml/2006/chart" xmlns:y="http://schemas.openxmlformats.org/officeDocument/2006/math" xmlns:z="http://purl.org/dc/elements/1.1/"><y:oMath/><z:title>t</z:title></x:a>"#,
    );
    assert!(
        out.contains("<c:a") && out.contains("<m:oMath") && out.contains("<dc:title>"),
        "{out}"
    );
}

#[test]
fn producer_numbered_footnote_separators_and_formatted_comments_import() {
    let notes = format!(
        r#"<w:footnotes xmlns:w="{W}"><w:footnote w:type="separator" w:id="0"><w:p><w:r><w:separator/></w:r></w:p></w:footnote><w:footnote w:type="continuationSeparator" w:id="1"><w:p><w:r><w:continuationSeparator/></w:r></w:p></w:footnote><w:footnote w:type="continuationNotice" w:id="3"><w:p/></w:footnote><w:footnote w:id="2"><w:p><w:r><w:t>n</w:t></w:r></w:p></w:footnote></w:footnotes>"#
    );
    let comments = format!(
        r#"<w:comments xmlns:w="{W}"><w:comment w:id="0" w:author="a"><w:p><w:r><w:rPr><w:b/><w:lang w:val="en-US"/></w:rPr><w:t>c</w:t></w:r></w:p></w:comment></w:comments>"#
    );
    let document = format!(
        r#"<w:document xmlns:w="{W}"><w:body><w:p><w:commentRangeStart w:id="0"/><w:r><w:t>x</w:t></w:r><w:commentRangeEnd w:id="0"/><w:r><w:commentReference w:id="0"/></w:r><w:r><w:footnoteReference w:id="2"/></w:r></w:p></w:body></w:document>"#
    );
    let kind = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    let rels = format!(
        r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="{kind}/comments" Target="comments.xml"/><Relationship Id="rId2" Type="{kind}/footnotes" Target="footnotes.xml"/></Relationships>"#
    );
    let mut archive = PackageArchive::new();
    for (path, xml) in [
        ("word/document.xml", document),
        ("word/comments.xml", comments),
        ("word/footnotes.xml", notes),
        ("word/_rels/document.xml.rels", rels),
    ] {
        archive.add(path, xml.into_bytes()).expect("add part");
    }
    let bytes = archive.to_bytes().expect("package");
    let doc = import_docx(&bytes).expect("document imports");
    assert_eq!((doc.comments.len(), doc.footnotes.len()), (1, 1));
    let warnings = super::inspect_docx_unsupported(&bytes).expect("inspect");
    assert!(
        warnings.iter().any(|w| w.contains("Comment formatting")),
        "{warnings:?}"
    );
}

#[test]
fn textbox_story_is_not_spliced_into_its_host_paragraph() {
    let doc = import_body(
        "<w:p><w:r><w:t>before</w:t></w:r><w:r><w:pict><v:shape xmlns:v=\"urn:schemas-microsoft-com:vml\">\
         <v:textbox><w:txbxContent><w:p><w:r><w:t>in textbox</w:t></w:r></w:p></w:txbxContent>\
         </v:textbox></v:shape></w:pict></w:r><w:r><w:t>after</w:t></w:r></w:p>\
         <w:p><w:r><w:t>next</w:t></w:r></w:p>",
    );
    assert_eq!(texts(&doc), ["beforeafter", "in textbox", "next"]);
}

#[test]
fn textbox_with_a_compatibility_fallback_imports_once_and_stays_in_its_cell() {
    let story = "<w:txbxContent><w:p><w:r><w:t>boxed</w:t></w:r></w:p></w:txbxContent>";
    let host = format!(
        "<w:p><w:r><w:t>host</w:t></w:r><w:r>\
         <mc:AlternateContent xmlns:mc=\"http://schemas.openxmlformats.org/markup-compatibility/2006\">\
         <mc:Choice Requires=\"wps\"><w:drawing>{story}</w:drawing></mc:Choice>\
         <mc:Fallback><w:pict>{story}</w:pict></mc:Fallback></mc:AlternateContent></w:r></w:p>"
    );
    let doc = import_body(&host);
    assert_eq!(texts(&doc), ["host", "boxed"]);
    let doc = import_body(&format!("<w:tbl><w:tr><w:tc>{host}</w:tc></w:tr></w:tbl>"));
    assert_eq!(doc.blocks.len(), 1, "{:?}", texts(&doc));
    let table = doc.blocks[0].table.as_deref().expect("table block");
    assert_eq!(
        table.rows[0].cells[0]
            .content
            .text()
            .matches("boxed")
            .count(),
        1
    );
    assert!(!table.rows[0].cells[0].content.text().contains("hostboxed"));
}
