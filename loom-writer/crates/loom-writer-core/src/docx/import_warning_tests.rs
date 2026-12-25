//! Loss warnings for comment formatting and header/footer deletions: each must
//! be disclosed, whichever part the relationships select.

use super::import::inspect_docx_unsupported;
use crate::docx::PackageArchive;

const W: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
const KIND: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";

fn package(parts: &[(&str, String)]) -> Vec<u8> {
    let mut archive = PackageArchive::new();
    for (path, xml) in parts {
        archive
            .add(path, xml.clone().into_bytes())
            .expect("add part");
    }
    archive.to_bytes().expect("package")
}

fn document_with_comment(target: &str, comments: String) -> Vec<u8> {
    let document = format!(
        r#"<w:document xmlns:w="{W}"><w:body><w:p><w:commentRangeStart w:id="0"/><w:r><w:t>x</w:t></w:r><w:commentRangeEnd w:id="0"/><w:r><w:commentReference w:id="0"/></w:r></w:p></w:body></w:document>"#
    );
    let rels = format!(
        r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="{KIND}/comments" Target="{target}"/></Relationships>"#
    );
    package(&[
        ("word/document.xml", document),
        (&format!("word/{target}"), comments),
        ("word/_rels/document.xml.rels", rels),
    ])
}

fn comment(run_properties: &str) -> String {
    format!(
        r#"<w:comments xmlns:w="{W}"><w:comment w:id="0" w:author="a"><w:p><w:r><w:rPr>{run_properties}</w:rPr><w:t>c</w:t></w:r></w:p></w:comment></w:comments>"#
    )
}

fn warned_about_comments(warnings: &[String]) -> bool {
    warnings
        .iter()
        .any(|warning| warning.contains("Comment formatting"))
}

#[test]
fn formatting_in_an_alternative_comments_part_is_disclosed() {
    let bytes = document_with_comment("comments-alt.xml", comment("<w:b/>"));
    let warnings = inspect_docx_unsupported(&bytes).expect("inspect");
    assert!(warned_about_comments(&warnings), "{warnings:?}");
}

#[test]
fn highlight_in_a_comment_is_disclosed() {
    let bytes = document_with_comment("comments.xml", comment(r#"<w:highlight w:val="yellow"/>"#));
    let warnings = inspect_docx_unsupported(&bytes).expect("inspect");
    assert!(warned_about_comments(&warnings), "{warnings:?}");
}

#[test]
fn deleted_header_text_is_disclosed() {
    let header = format!(
        r#"<w:hdr xmlns:w="{W}"><w:p><w:r><w:t>kept</w:t></w:r><w:del w:id="1" w:author="a"><w:r><w:delText>gone</w:delText></w:r></w:del></w:p></w:hdr>"#
    );
    let document = format!(r#"<w:document xmlns:w="{W}"><w:body><w:p/></w:body></w:document>"#);
    let bytes = package(&[
        ("word/document.xml", document),
        ("word/header1.xml", header),
    ]);
    let warnings = inspect_docx_unsupported(&bytes).expect("inspect");
    assert!(
        warnings
            .iter()
            .any(|warning| warning.contains("Tracked deletions in headers and footers")),
        "{warnings:?}"
    );
}

#[test]
fn text_beside_a_picture_keeps_its_list_numbering() {
    use super::import::import_docx;
    let mut png = Vec::new();
    image::RgbaImage::from_pixel(2, 2, image::Rgba([9, 80, 160, 255]))
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .expect("encode png");
    let numbering = format!(
        r#"<w:numbering xmlns:w="{W}"><w:abstractNum w:abstractNumId="0"><w:lvl w:ilvl="0"><w:numFmt w:val="bullet"/><w:lvlText w:val="•"/></w:lvl></w:abstractNum><w:num w:numId="42"><w:abstractNumId w:val="0"/></w:num></w:numbering>"#
    );
    let document = format!(
        r#"<w:document xmlns:w="{W}" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="{KIND}" xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing"><w:body><w:p><w:pPr><w:numPr><w:ilvl w:val="0"/><w:numId w:val="42"/></w:numPr></w:pPr><w:r><w:drawing><wp:inline><wp:extent cx="952500" cy="952500"/><a:graphic><a:graphicData><a:pic><a:blipFill><a:blip r:embed="rId2"/></a:blipFill></a:pic></a:graphicData></a:graphic></wp:inline></w:drawing></w:r><w:r><w:t>item</w:t></w:r></w:p></w:body></w:document>"#
    );
    let rels = format!(
        r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="{KIND}/numbering" Target="numbering.xml"/><Relationship Id="rId2" Type="{KIND}/image" Target="media/image1.png"/></Relationships>"#
    );
    let mut archive = PackageArchive::new();
    for (path, bytes) in [
        ("word/document.xml", document.into_bytes()),
        ("word/numbering.xml", numbering.into_bytes()),
        ("word/_rels/document.xml.rels", rels.into_bytes()),
        ("word/media/image1.png", png),
    ] {
        archive.add(path, bytes).expect("add part");
    }
    let doc = import_docx(&archive.to_bytes().expect("package")).expect("document imports");
    let item = doc
        .blocks
        .iter()
        .find(|block| block.text.as_str() == "item")
        .expect("the words import as their own paragraph");
    assert_eq!(item.kind, "list-bulleted", "{}", item.kind);
}
