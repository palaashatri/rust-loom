//! Gate-fix regressions (2026-12-11): nested list levels, Pages font-name
//! styled runs, and DOCX hyperlinks.

use loom_package::zip::PackageArchive;
use loom_text::{FontWeight, ListMarkerStyle};

use super::{export_docx, import_docx};
use crate::{RichBlock, WriterDocument};

fn pack(parts: &[(&str, &str)]) -> Vec<u8> {
    let mut archive = PackageArchive::new();
    for (name, xml) in parts {
        archive.add(name, xml.as_bytes().to_vec()).unwrap();
    }
    archive.to_bytes().unwrap()
}

fn part(bytes: &[u8], name: &str) -> String {
    let archive = PackageArchive::from_bytes(bytes).unwrap();
    String::from_utf8(archive.get(name).expect("part exists").to_vec()).unwrap()
}

fn document_xml(body: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
<w:body>{body}</w:body>
</w:document>"#
    )
}

#[test]
fn nested_lists_export_their_ilvl_and_round_trip_levels() {
    let mut doc = WriterDocument::new("nested", "Nested");
    doc.blocks.clear();
    for (id, level, text) in [
        (1, 0, "Level zero"),
        (2, 1, "Level one"),
        (3, 2, "Level two"),
    ] {
        let mut block = RichBlock::new(id, "list-bulleted", text);
        block.style.list_marker = ListMarkerStyle::Default;
        block.style.list_level = level;
        doc.blocks.push(block);
    }
    let exported = export_docx(&doc).expect("export");
    let document = part(&exported.bytes, "word/document.xml");
    for (text, level) in [("Level zero", 0), ("Level one", 1), ("Level two", 2)] {
        let paragraph = document
            .split("<w:p>")
            .find(|chunk| chunk.contains(text))
            .unwrap_or_else(|| panic!("{text} paragraph in {document}"));
        assert!(
            paragraph.contains(&format!("<w:ilvl w:val=\"{level}\"/>")),
            "{text} must export ilvl={level}: {paragraph}"
        );
    }
    let numbering = part(&exported.bytes, "word/numbering.xml");
    assert!(
        numbering.contains("hybridMultilevel") && numbering.contains("<w:lvl w:ilvl=\"2\""),
        "numbering.xml must describe a multi-level abstractNum: {numbering}"
    );
    let reopened = import_docx(&exported.bytes).expect("reimport");
    let levels: Vec<u8> = reopened.blocks.iter().map(|b| b.style.list_level).collect();
    assert_eq!(levels, [0, 1, 2]);
}

#[test]
fn python_docx_style_linked_bullets_import_their_nesting_level() {
    // python-docx/Word builtin list styles: the paragraph carries only a
    // pStyle (ListBullet/ListBullet2/ListBullet3); each style's numPr names a
    // distinct single-level numId. The nesting is the style suffix, not an
    // ilvl on the paragraph.
    let styles = r#"<?xml version="1.0"?>
<w:styles xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
<w:style w:type="paragraph" w:styleId="ListBullet"><w:name w:val="List Bullet"/><w:pPr><w:numPr><w:numId w:val="1"/></w:numPr></w:pPr></w:style>
<w:style w:type="paragraph" w:styleId="ListBullet2"><w:name w:val="List Bullet 2"/><w:pPr><w:numPr><w:numId w:val="2"/></w:numPr></w:pPr></w:style>
<w:style w:type="paragraph" w:styleId="ListBullet3"><w:name w:val="List Bullet 3"/><w:pPr><w:numPr><w:numId w:val="3"/></w:numPr></w:pPr></w:style>
</w:styles>"#;
    let numbering = r#"<?xml version="1.0"?>
<w:numbering xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
<w:abstractNum w:abstractNumId="8"><w:multiLevelType w:val="singleLevel"/><w:lvl w:ilvl="0"><w:numFmt w:val="bullet"/><w:pStyle w:val="ListBullet"/><w:lvlText w:val="•"/></w:lvl></w:abstractNum>
<w:abstractNum w:abstractNumId="6"><w:multiLevelType w:val="singleLevel"/><w:lvl w:ilvl="0"><w:numFmt w:val="bullet"/><w:pStyle w:val="ListBullet2"/><w:lvlText w:val="•"/></w:lvl></w:abstractNum>
<w:abstractNum w:abstractNumId="5"><w:multiLevelType w:val="singleLevel"/><w:lvl w:ilvl="0"><w:numFmt w:val="bullet"/><w:pStyle w:val="ListBullet3"/><w:lvlText w:val="•"/></w:lvl></w:abstractNum>
<w:num w:numId="1"><w:abstractNumId w:val="8"/></w:num>
<w:num w:numId="2"><w:abstractNumId w:val="6"/></w:num>
<w:num w:numId="3"><w:abstractNumId w:val="5"/></w:num>
</w:numbering>"#;
    let body = r#"
<w:p><w:pPr><w:pStyle w:val="ListBullet"/></w:pPr><w:r><w:t>Top</w:t></w:r></w:p>
<w:p><w:pPr><w:pStyle w:val="ListBullet2"/></w:pPr><w:r><w:t>Nested one</w:t></w:r></w:p>
<w:p><w:pPr><w:pStyle w:val="ListBullet3"/></w:pPr><w:r><w:t>Nested two</w:t></w:r></w:p>"#;
    let bytes = pack(&[
        ("word/document.xml", &document_xml(body)),
        ("word/styles.xml", styles),
        ("word/numbering.xml", numbering),
    ]);
    let imported = import_docx(&bytes).expect("import");
    let levels: Vec<u8> = imported.blocks.iter().map(|b| b.style.list_level).collect();
    assert_eq!(levels, [0, 1, 2], "blocks: {:?}", imported.blocks);
    assert!(imported.blocks.iter().all(|b| b.kind == "list-bulleted"));
}

#[test]
fn pages_list_bullet_2_with_direct_ilvl_zero_imports_level_one() {
    // Pages writes both a style (List Bullet 2) and a direct numPr ilvl=0
    // against its own style-linked numId; the style suffix is the nesting.
    let numbering = r#"<?xml version="1.0"?>
<w:numbering xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
<w:abstractNum w:abstractNumId="0"><w:multiLevelType w:val="hybridMultilevel"/><w:lvl w:ilvl="0"><w:numFmt w:val="bullet"/><w:lvlText w:val="•"/></w:lvl><w:lvl w:ilvl="1"><w:numFmt w:val="bullet"/><w:lvlText w:val="•"/></w:lvl></w:abstractNum>
<w:num w:numId="4"><w:abstractNumId w:val="0"/></w:num>
</w:numbering>"#;
    let body = r#"
<w:p><w:pPr><w:pStyle w:val="List Bullet 2"/><w:numPr><w:ilvl w:val="0"/><w:numId w:val="4"/></w:numPr></w:pPr><w:r><w:t>Pages nested</w:t></w:r></w:p>"#;
    let bytes = pack(&[
        ("word/document.xml", &document_xml(body)),
        ("word/numbering.xml", numbering),
    ]);
    let imported = import_docx(&bytes).expect("import");
    assert_eq!(imported.blocks[0].kind, "list-bulleted");
    assert_eq!(imported.blocks[0].style.list_level, 1);
}

fn font_run_paragraph(family: &str, flags: &str, text: &str) -> String {
    format!(
        "<w:p><w:r><w:rPr><w:rFonts w:ascii=\"{family}\" w:hAnsi=\"{family}\"/>{flags}</w:rPr><w:t>{text}</w:t></w:r></w:p>"
    )
}

#[test]
fn pages_font_name_suffixes_model_bold_and_italic() {
    let body = [
        font_run_paragraph("Cambria Bold", "", "boldword"),
        font_run_paragraph("Cambria Italic", "", "italicword"),
        font_run_paragraph("Cambria Bold Italic", "", "bothword"),
        font_run_paragraph("Cambria Oblique", "", "obliqueword"),
        font_run_paragraph("Cambria Bold Oblique", "", "boldoblique"),
        font_run_paragraph("Cambria", "", "plainword"),
        font_run_paragraph("Bold", "", "onlysuffix"),
        // Explicit flags win per axis: b=0 stays unbolded (the family name
        // still strips), and an explicit b does not block i inference.
        font_run_paragraph("Cambria Bold", "<w:b w:val=\"0\"/>", "explicit0"),
        font_run_paragraph("Cambria Italic", "<w:b/>", "explicitb"),
        // The complex-script family is preserved verbatim, and a font-name
        // suffix never invents cs_bold/cs_italic (CS gating untouched).
        "<w:p><w:r><w:rPr><w:rFonts w:ascii=\"Cambria Bold\" w:cs=\"Other Bold\"/></w:rPr><w:t>مرحبا</w:t></w:r></w:p>".to_string(),
    ]
    .join("\n");
    let bytes = pack(&[("word/document.xml", &document_xml(&body))]);
    let imported = import_docx(&bytes).expect("import");
    let styles: Vec<_> = imported
        .blocks
        .iter()
        .map(|block| {
            block
                .runs
                .first()
                .map(|run| (block.text.as_str(), &run.style))
        })
        .collect();
    let find = |text: &str| {
        styles
            .iter()
            .find_map(|entry| {
                entry
                    .filter(|(found, _)| *found == text)
                    .map(|(_, s)| (*s).clone())
            })
            .unwrap_or_else(|| panic!("run for {text}: {styles:?}"))
    };
    let is_bold =
        |style: &loom_text::CharacterStyle| style.weight.numeric() >= FontWeight::Bold.numeric();

    let bold = find("boldword");
    assert!(
        is_bold(&bold) && !bold.italic && bold.font_family == "Cambria",
        "{bold:?}"
    );
    let italic = find("italicword");
    assert!(
        !is_bold(&italic) && italic.italic && italic.font_family == "Cambria",
        "{italic:?}"
    );
    let both = find("bothword");
    assert!(
        is_bold(&both) && both.italic && both.font_family == "Cambria",
        "{both:?}"
    );
    let oblique = find("obliqueword");
    assert!(
        oblique.italic && oblique.font_family == "Cambria",
        "{oblique:?}"
    );
    let bold_oblique = find("boldoblique");
    assert!(
        is_bold(&bold_oblique) && bold_oblique.italic && bold_oblique.font_family == "Cambria",
        "{bold_oblique:?}"
    );
    let plain = find("plainword");
    assert!(
        !is_bold(&plain) && !plain.italic && plain.font_family == "Cambria",
        "{plain:?}"
    );
    let only_suffix = find("onlysuffix");
    assert!(
        !is_bold(&only_suffix) && !only_suffix.italic && only_suffix.font_family == "Bold",
        "a bare suffix is a family name, not a style cue: {only_suffix:?}"
    );
    let explicit0 = find("explicit0");
    assert!(
        !is_bold(&explicit0) && explicit0.font_family == "Cambria",
        "explicit w:b val=0 wins over the font-name suffix: {explicit0:?}"
    );
    let explicitb = find("explicitb");
    assert!(
        is_bold(&explicitb) && explicitb.italic && explicitb.font_family == "Cambria",
        "{explicitb:?}"
    );
    let arabic = find("مرحبا");
    assert!(
        is_bold(&arabic)
            && arabic.font_family == "Cambria"
            && arabic.cs_font_family.as_deref() == Some("Other Bold")
            && arabic.cs_bold.is_none()
            && arabic.cs_italic.is_none(),
        "cs family preserved without inventing cs flags: {arabic:?}"
    );
}

#[test]
fn docx_hyperlinks_import_export_and_round_trip() {
    let body = r#"
<w:p><w:r><w:t>See </w:t></w:r><w:hyperlink r:id="rIdLink" w:tooltip="Example tip"><w:r><w:t>Example</w:t></w:r></w:hyperlink><w:r><w:t> now </w:t></w:r><w:bookmarkStart w:id="0" w:name="sec1"/><w:hyperlink w:anchor="sec1"><w:r><w:t>Section</w:t></w:r></w:hyperlink><w:bookmarkEnd w:id="0"/></w:p>"#;
    let rels = r#"<?xml version="1.0"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
<Relationship Id="rIdLink" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink" Target="https://example.com/path" TargetMode="External"/>
</Relationships>"#;
    let bytes = pack(&[
        ("word/document.xml", &document_xml(body)),
        ("word/_rels/document.xml.rels", rels),
    ]);
    let imported = import_docx(&bytes).expect("import");
    assert_eq!(imported.blocks[0].text.as_str(), "See Example now Section");
    assert_eq!(
        imported.hyperlinks.spans.len(),
        2,
        "{:?}",
        imported.hyperlinks
    );
    let example = imported
        .hyperlinks
        .at(imported.blocks[0].id, 5)
        .expect("link at 5");
    assert_eq!(
        &imported.blocks[0].text.as_str()[example.start..example.end],
        "Example"
    );
    assert_eq!(example.link.tooltip.as_deref(), Some("Example tip"));
    let section = imported
        .hyperlinks
        .at(imported.blocks[0].id, 17)
        .expect("anchor at 17");
    assert_eq!(
        &imported.blocks[0].text.as_str()[section.start..section.end],
        "Section"
    );
    // The anchor's bookmark destination survives import (block granularity).
    assert_eq!(
        imported.bookmarks.get("sec1"),
        Some(&imported.blocks[0].id),
        "{:?}",
        imported.bookmarks
    );

    let exported = export_docx(&imported).expect("export");
    let document = part(&exported.bytes, "word/document.xml");
    assert!(
        document.contains("<w:hyperlink r:id=\"rIdLink1\"")
            && document.contains("w:tooltip=\"Example tip\"")
            && document.contains("<w:hyperlink w:anchor=\"sec1\""),
        "exported hyperlinks: {document}"
    );
    let exported_rels = part(&exported.bytes, "word/_rels/document.xml.rels");
    assert!(
        exported_rels.contains("Target=\"https://example.com/path\"")
            && exported_rels.contains("TargetMode=\"External\"")
            && exported_rels.contains("/hyperlink"),
        "exported hyperlink rel: {exported_rels}"
    );

    assert!(
        document.contains("<w:bookmarkStart")
            && document.contains("w:name=\"sec1\"")
            && document.contains("<w:bookmarkEnd"),
        "exported bookmark destination: {document}"
    );

    let reopened = import_docx(&exported.bytes).expect("reimport");
    assert_eq!(reopened.blocks[0].text.as_str(), "See Example now Section");
    assert_eq!(reopened.hyperlinks, imported.hyperlinks);
    assert_eq!(
        reopened.bookmarks.get("sec1"),
        Some(&reopened.blocks[0].id),
        "{:?}",
        reopened.bookmarks
    );
}

#[test]
fn docx_hyperlink_export_deduplicates_relationships() {
    let mut doc = WriterDocument::new("links", "Links");
    doc.blocks.clear();
    doc.blocks.push(RichBlock::new(1, "paragraph", "One link"));
    doc.blocks.push(RichBlock::new(2, "paragraph", "Two link"));
    doc.set_hyperlink(1, 4..8, "https://example.com", None)
        .unwrap();
    doc.set_hyperlink(2, 4..8, "https://example.com", None)
        .unwrap();
    let exported = export_docx(&doc).expect("export");
    let document = part(&exported.bytes, "word/document.xml");
    assert_eq!(
        document.matches("<w:hyperlink r:id=\"rIdLink1\"").count(),
        2,
        "{document}"
    );
    let rels = part(&exported.bytes, "word/_rels/document.xml.rels");
    assert_eq!(rels.matches("https://example.com").count(), 1, "{rels}");
    let reopened = import_docx(&exported.bytes).expect("reimport");
    assert_eq!(reopened.hyperlinks, doc.hyperlinks);
}

#[test]
fn docx_unsafe_hyperlink_scheme_flattens_without_failing_import() {
    let body = r#"
<w:p><w:hyperlink r:id="rIdBad"><w:r><w:t>Click</w:t></w:r></w:hyperlink></w:p>"#;
    let rels = r#"<?xml version="1.0"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
<Relationship Id="rIdBad" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink" Target="javascript:alert(1)" TargetMode="External"/>
</Relationships>"#;
    let bytes = pack(&[
        ("word/document.xml", &document_xml(body)),
        ("word/_rels/document.xml.rels", rels),
    ]);
    let imported = import_docx(&bytes).expect("import");
    assert_eq!(imported.blocks[0].text.as_str(), "Click");
    assert!(
        imported.hyperlinks.spans.is_empty(),
        "{:?}",
        imported.hyperlinks
    );
}

/// An explicit ilvl of 0 in a multi-level numbering definition is
/// authoritative: the ListBullet2 style suffix must not move the item to
/// level 1 (a decimal level in this definition), whether the level comes
/// from the style's numPr or directly from the paragraph.
#[test]
fn explicit_zero_ilvl_is_not_overridden_by_style_suffix() {
    let body = concat!(
        "<w:p><w:pPr><w:pStyle w:val=\"ListBullet2\"/></w:pPr><w:r><w:t>styled</w:t></w:r></w:p>",
        "<w:p><w:pPr><w:pStyle w:val=\"ListBullet2\"/><w:numPr><w:ilvl w:val=\"0\"/>",
        "<w:numId w:val=\"1\"/></w:numPr></w:pPr><w:r><w:t>direct</w:t></w:r></w:p>",
    );
    let styles = concat!(
        "<w:styles xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\">",
        "<w:style w:type=\"paragraph\" w:styleId=\"ListBullet2\">",
        "<w:name w:val=\"List Bullet 2\"/>",
        "<w:numPr><w:ilvl w:val=\"0\"/><w:numId w:val=\"1\"/></w:numPr></w:style></w:styles>",
    );
    let numbering = concat!(
        "<w:numbering xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\">",
        "<w:abstractNum w:abstractNumId=\"0\">",
        "<w:lvl w:ilvl=\"0\"><w:numFmt w:val=\"bullet\"/></w:lvl>",
        "<w:lvl w:ilvl=\"1\"><w:numFmt w:val=\"decimal\"/></w:lvl>",
        "</w:abstractNum>",
        "<w:num w:numId=\"1\"><w:abstractNumId w:val=\"0\"/></w:num></w:numbering>",
    );
    let bytes = pack(&[
        ("word/document.xml", &document_xml(body)),
        ("word/styles.xml", styles),
        ("word/numbering.xml", numbering),
    ]);
    let imported = import_docx(&bytes).expect("import");
    assert_eq!(imported.blocks.len(), 2, "{:?}", imported.blocks);
    for block in &imported.blocks {
        assert_eq!(
            block.kind, "list-bulleted",
            "explicit ilvl 0 stays a bullet at level 0: {block:?}"
        );
        assert_eq!(block.style.list_level, 0, "{block:?}");
    }
}
