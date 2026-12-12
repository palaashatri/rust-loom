//! Hostile-import regressions for issues #133-#136: tracked changes as
//! Word/LibreOffice write them, crafted nesting/grid/part sizes, and
//! namespace-prefix equivalence.

use loom_package::zip::PackageArchive;

use super::{export_docx, import_docx, inspect_docx_unsupported};
use crate::{RevisionKind, WriterDocument};

fn pack(parts: &[(&str, &str)]) -> Vec<u8> {
    let mut archive = PackageArchive::new();
    for (name, xml) in parts {
        archive.add(name, xml.as_bytes().to_vec()).unwrap();
    }
    archive.to_bytes().unwrap()
}

fn document_xml(body: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
<w:body>{body}</w:body>
</w:document>"#
    )
}

fn import_body(body: &str) -> Result<WriterDocument, String> {
    import_docx(&pack(&[("word/document.xml", &document_xml(body))]))
}

const DATE_ATTRS: &str = r#"w:author="Reviewer" w:date="2026-01-01T00:00:00Z""#;

#[test]
fn tracked_changes_with_word_date_attributes_import() {
    // Issue #133: Word writes w:date on every revision. Paragraph-format,
    // style, run-format, insertion and deletion revisions carrying it
    // must import with their text and tracked state intact.
    let body = format!(
        r#"<w:p><w:pPr><w:jc w:val="center"/><w:pPrChange w:id="1" {DATE_ATTRS}><w:pPr/></w:pPrChange></w:pPr><w:r><w:t>centred with tracking</w:t></w:r></w:p>
<w:p><w:pPr><w:pStyle w:val="Heading1"/><w:pPrChange w:id="2" {DATE_ATTRS}><w:pPr><w:pStyle w:val="Normal"/></w:pPr></w:pPrChange></w:pPr><w:r><w:t>made a heading</w:t></w:r></w:p>
<w:p><w:r><w:rPr><w:b/><w:rPrChange w:id="3" {DATE_ATTRS}><w:rPr/></w:rPrChange></w:rPr><w:t>bolded</w:t></w:r><w:ins w:id="4" {DATE_ATTRS}><w:r><w:t> inserted</w:t></w:r></w:ins><w:del w:id="5" {DATE_ATTRS}><w:r><w:delText> deleted</w:delText></w:r></w:del></w:p>
<w:p><w:pPr><w:rPr><w:ins w:id="6" {DATE_ATTRS}/></w:rPr></w:pPr><w:r><w:t>first</w:t></w:r></w:p>
<w:p><w:ins w:id="7" {DATE_ATTRS}><w:r><w:t>second</w:t></w:r></w:ins></w:p>"#
    );
    let imported = import_body(&body).expect("tracked changes with w:date import");
    let texts: Vec<&str> = imported.blocks.iter().map(|b| b.text.as_str()).collect();
    assert_eq!(
        texts,
        [
            "centred with tracking",
            "made a heading",
            "bolded inserted",
            "first",
            "second"
        ]
    );
    assert_eq!(imported.blocks[1].kind, "heading1");
    let kinds: Vec<RevisionKind> = imported
        .tracked_changes
        .revisions()
        .iter()
        .map(|r| r.kind)
        .collect();
    for expected in [
        RevisionKind::Formatting,
        RevisionKind::Insertion,
        RevisionKind::Deletion,
    ] {
        assert!(
            kinds.contains(&expected),
            "revisions: {:?}",
            imported.tracked_changes.revisions()
        );
    }
    // The tracked state survives a DOCX round trip.
    let exported = export_docx(&imported).expect("export tracked doc");
    let reopened = import_docx(&exported.bytes).expect("reopen tracked doc");
    assert_eq!(reopened.blocks[0].text.as_str(), "centred with tracking");
}

#[test]
fn libreoffice_rprchange_without_previous_rpr_imports_as_empty_before() {
    // Issue #133: LibreOffice omits the previous w:rPr when the
    // pre-change run was unstyled; that is an empty before-style.
    let body = format!(
        r#"<w:p><w:r><w:rPr><w:b/><w:rPrChange w:id="1" {DATE_ATTRS}/></w:rPr><w:t>bolded</w:t></w:r></w:p>"#
    );
    let imported = import_body(&body).expect("LO-style rPrChange imports");
    assert_eq!(imported.blocks[0].text.as_str(), "bolded");
    let formatting = imported
        .tracked_changes
        .revisions()
        .iter()
        .find(|r| r.kind == RevisionKind::Formatting)
        .expect("formatting revision retained");
    assert!(
        formatting.before.as_ref().unwrap().runs.is_empty(),
        "omitted previous rPr is the empty before-style"
    );
}

#[test]
fn tracked_moves_import_as_deletion_and_insertion() {
    // Issue #133: run-level moves with range markers import instead of
    // rejecting the document, and the inspector discloses the mapping.
    let body = format!(
        r#"<w:p><w:moveFromRangeStart w:id="1" {DATE_ATTRS} w:name="move1"/><w:moveFrom w:id="2" {DATE_ATTRS}><w:r><w:t>moved text</w:t></w:r></w:moveFrom><w:moveFromRangeEnd w:id="1"/></w:p>
<w:p><w:moveToRangeStart w:id="3" {DATE_ATTRS} w:name="move1"/><w:moveTo w:id="4" {DATE_ATTRS}><w:r><w:t>moved text</w:t></w:r></w:moveTo><w:moveToRangeEnd w:id="3"/></w:p>"#
    );
    let bytes = pack(&[("word/document.xml", &document_xml(&body))]);
    let imported = import_docx(&bytes).expect("moved text imports");
    assert_eq!(
        imported.blocks[0].text.as_str(),
        "",
        "source keeps no live text"
    );
    assert_eq!(imported.blocks[1].text.as_str(), "moved text");
    let revisions = imported.tracked_changes.revisions();
    let deletion = revisions
        .iter()
        .find(|r| r.kind == RevisionKind::Deletion)
        .expect("move source is a deletion");
    assert_eq!(deletion.before.as_ref().unwrap().text, "moved text");
    let insertion = revisions
        .iter()
        .find(|r| r.kind == RevisionKind::Insertion)
        .expect("move destination is an insertion");
    assert_eq!(insertion.after.as_ref().unwrap().text, "moved text");
    let warnings = inspect_docx_unsupported(&bytes).expect("inspect");
    assert!(
        warnings.iter().any(|w| w.contains("Moved text")),
        "{warnings:?}"
    );
}

#[test]
fn inserted_table_row_and_numbering_markers_import() {
    // Issue #133: empty w:ins markers in w:trPr and w:numPr accept the
    // structure they mark instead of rejecting the document.
    let body = format!(
        r#"<w:tbl><w:tblPr><w:tblW w:w="0" w:type="auto"/></w:tblPr><w:tblGrid><w:gridCol w:w="4000"/></w:tblGrid><w:tr><w:tc><w:p><w:r><w:t>r1</w:t></w:r></w:p></w:tc></w:tr><w:tr><w:trPr><w:ins w:id="1" {DATE_ATTRS}/></w:trPr><w:tc><w:p><w:ins w:id="2" {DATE_ATTRS}><w:r><w:t>new row</w:t></w:r></w:ins></w:p></w:tc></w:tr></w:tbl>
<w:p><w:pPr><w:pStyle w:val="ListBullet"/><w:numPr><w:ilvl w:val="0"/><w:numId w:val="1"/><w:ins w:id="3" {DATE_ATTRS}/></w:numPr></w:pPr><w:r><w:t>bulleted with tracking</w:t></w:r></w:p>"#
    );
    let imported = import_body(&body).expect("table-row/numbering markers import");
    let all_text: Vec<String> = imported
        .blocks
        .iter()
        .map(|b| b.text.as_str().to_owned())
        .collect();
    assert!(
        all_text.iter().any(|t| t.contains("new row")),
        "{all_text:?}"
    );
    assert!(
        all_text.iter().any(|t| t == "bulleted with tracking"),
        "{all_text:?}"
    );
    assert_eq!(imported.blocks[1].kind, "list-bulleted");
}

#[test]
fn dropped_structure_revisions_import_with_inspector_disclosure() {
    // Issue #133: table property-change revisions keep the current
    // structure; the inspector warns that the history is dropped.
    let body = format!(
        r#"<w:tbl><w:tblPr/><w:tblGrid><w:gridCol w:w="2000"/></w:tblGrid><w:tr><w:tc><w:tcPr><w:tcPrChange w:id="1" {DATE_ATTRS}><w:tcPr/></w:tcPrChange></w:tcPr><w:p><w:r><w:t>cell</w:t></w:r></w:p></w:tc></w:tr></w:tbl>"#
    );
    let bytes = pack(&[("word/document.xml", &document_xml(&body))]);
    let imported = import_docx(&bytes).expect("structure revision imports");
    assert!(imported.blocks[0].text.as_str().contains("cell"));
    let warnings = inspect_docx_unsupported(&bytes).expect("inspect");
    assert!(
        warnings
            .iter()
            .any(|w| w.contains("revision history is not preserved")),
        "{warnings:?}"
    );
}

#[test]
fn malformed_revision_attributes_still_error_cleanly() {
    // Issue #133: accepting w:date must not widen into accepting any
    // attribute, and a property-change with no previous properties
    // element but carrying other elements is malformed.
    let cases: Vec<(String, &str)> = vec![
        (
            r#"<w:p><w:pPr><w:pPrChange w:id="1" w:author="R" w:bogus="x"><w:pPr/></w:pPrChange></w:pPr><w:r><w:t>t</w:t></w:r></w:p>"#
                .to_string(),
            "unsupported attribute",
        ),
        (
            r#"<w:p><w:ins w:id="1" w:author="R" w:bogus="x"><w:r><w:t>t</w:t></w:r></w:ins></w:p>"#
                .to_string(),
            "unsupported attribute",
        ),
        (
            format!(
                r#"<w:p><w:r><w:rPr><w:b/><w:rPrChange w:id="1" {DATE_ATTRS}><w:b/></w:rPrChange></w:rPr><w:t>t</w:t></w:r></w:p>"#
            ),
            "unsupported",
        ),
    ];
    for (body, expected) in cases {
        let error = import_body(&body).expect_err("malformed revision must error");
        assert!(error.contains(expected), "{expected:?} in {error:?}");
    }
}

#[test]
fn deeply_nested_hostile_xml_is_rejected_not_crashing() {
    // Issue #134: the exact deep_xml_100k shape (100,000 nested
    // hyperlinks), 5,000 nested tables, and deep smartTag nesting all
    // return a clean error instead of overflowing the stack.
    let hyperlink_deep = format!(
        "<w:p>{}<w:r><w:t>deep</w:t></w:r>{}</w:p>",
        "<w:hyperlink>".repeat(100_000),
        "</w:hyperlink>".repeat(100_000)
    );
    let error = import_body(&hyperlink_deep).expect_err("100k hyperlinks must error");
    assert!(error.contains("nesting depth"), "{error}");

    let mut nested = "<w:p><w:r><w:t>core</w:t></w:r></w:p>".to_string();
    for _ in 0..5_000 {
        nested = format!(
            "<w:tbl><w:tblPr/><w:tblGrid><w:gridCol w:w=\"2000\"/></w:tblGrid><w:tr><w:tc>{nested}<w:p/></w:tc></w:tr></w:tbl>"
        );
    }
    let error = import_body(&nested).expect_err("5000 nested tables must error");
    assert!(error.contains("nesting depth"), "{error}");

    let smart_tag_deep = format!(
        "<w:p>{}<w:r><w:t>deep</w:t></w:r>{}</w:p>",
        "<w:smartTag>".repeat(600),
        "</w:smartTag>".repeat(600)
    );
    let error = import_body(&smart_tag_deep).expect_err("deep smartTag must error");
    assert!(error.contains("nesting depth"), "{error}");
}

#[test]
fn hostile_grid_span_is_rejected_before_allocation() {
    // Issue #134: gridSpan 2147483647 errors cleanly in milliseconds
    // instead of allocating billions of placeholder cells.
    let body = r#"<w:tbl><w:tblPr/><w:tblGrid><w:gridCol w:w="2000"/></w:tblGrid><w:tr><w:tc><w:tcPr><w:gridSpan w:val="2147483647"/></w:tcPr><w:p/></w:tc></w:tr></w:tbl>"#;
    let error = import_body(body).expect_err("hostile gridSpan must error");
    assert!(error.contains("gridSpan"), "{error}");
}

#[test]
fn oversized_inflated_part_is_rejected_from_its_declared_size() {
    // Issue #134: a part whose declared inflated size exceeds the
    // import cap is rejected while the archive is read, before the
    // inflated bytes are allocated.
    let mut archive = PackageArchive::new();
    archive
        .add(
            "word/document.xml",
            vec![b' '; (super::import::MAX_DOCX_ENTRY_BYTES + 1) as usize],
        )
        .unwrap();
    let bytes = archive.to_bytes().unwrap();
    let error = import_docx(&bytes).expect_err("oversized part must error");
    assert!(error.contains("too large"), "{error}");
}

fn rename_prefixes(xml: &str) -> String {
    // The equiv.py prefix rewrite, restricted to the fixtures below.
    let mut out = xml.to_string();
    for (old, new) in [("w", "wml"), ("r", "rel")] {
        out = out.replace(&format!("xmlns:{old}="), &format!("xmlns:{new}="));
        out = out.replace(&format!("<{old}:"), &format!("<{new}:"));
        out = out.replace(&format!("</{old}:"), &format!("</{new}:"));
        out = out.replace(&format!(" {old}:"), &format!(" {new}:"));
    }
    out
}

#[test]
fn renamed_namespace_prefixes_import_identically() {
    // Issue #136: w:/r: bound under other prefixes (the equiv.py
    // rewrite) must import the same blocks and hyperlink spans.
    let body = r#"<w:p><w:pPr><w:pStyle w:val="Heading1"/></w:pPr><w:r><w:t>Head</w:t></w:r></w:p><w:p><w:hyperlink r:id="rIdLink"><w:r><w:t>Example</w:t></w:r></w:hyperlink></w:p><w:tbl><w:tblGrid><w:gridCol w:w="2000"/><w:gridCol w:w="2000"/></w:tblGrid><w:tr><w:tc><w:tcPr><w:gridSpan w:val="2"/></w:tcPr><w:p><w:r><w:t>merged</w:t></w:r></w:p></w:tc></w:tr></w:tbl>"#;
    let rels = r#"<?xml version="1.0"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
<Relationship Id="rIdLink" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink" Target="https://example.com/path" TargetMode="External"/>
</Relationships>"#;
    let canonical = pack(&[
        ("word/document.xml", &document_xml(body)),
        ("word/_rels/document.xml.rels", rels),
    ]);
    let renamed = pack(&[
        ("word/document.xml", &rename_prefixes(&document_xml(body))),
        ("word/_rels/document.xml.rels", rels),
    ]);
    let expected = import_docx(&canonical).expect("canonical imports");
    let actual = import_docx(&renamed).expect("renamed-prefix imports");
    let shape = |doc: &WriterDocument| {
        doc.blocks
            .iter()
            .map(|b| (b.kind.clone(), b.text.as_str().to_owned()))
            .collect::<Vec<_>>()
    };
    assert_eq!(shape(&actual), shape(&expected));
    assert_eq!(actual.hyperlinks.spans, expected.hyperlinks.spans);
    assert_eq!(actual.hyperlinks.spans.len(), 1);
}

#[test]
fn default_namespace_document_imports() {
    // Issue #136: a document using the default namespace for
    // WordprocessingML (no w: prefix anywhere) imports like a w: one.
    let xml = r#"<?xml version="1.0"?>
<document xmlns="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><body><p><r><t>plain</t></r></p></body></document>"#;
    let imported = import_docx(&pack(&[("word/document.xml", xml)]))
        .expect("default-namespace document imports");
    assert_eq!(imported.blocks[0].text.as_str(), "plain");
}

#[test]
fn vml_textbox_story_text_imports_instead_of_rejecting() {
    // Issue #136: a legacy VML text box used to reject the whole
    // document; its story text now imports with the paragraph.
    let body = r#"<w:p><w:r><w:pict><v:shape xmlns:v="urn:schemas-microsoft-com:vml" style="width:100pt;height:50pt"><v:textbox><w:txbxContent><w:p><w:r><w:t>in textbox</w:t></w:r></w:p></w:txbxContent></v:textbox></v:shape></w:pict></w:r></w:p>"#;
    let imported = import_body(body).expect("VML textbox imports");
    assert!(
        imported
            .blocks
            .iter()
            .any(|b| b.text.as_str() == "in textbox"),
        "{:?}",
        imported.blocks
    );
}
