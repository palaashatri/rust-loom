//! Fixture checks for the DOCX audit findings tracked in issue #195: real-world
//! constructs that must import without losing document text.

use loom_package::zip::PackageArchive;

use super::{export_docx, import_docx};
use crate::{RichBlock, WriterDocument};

const W: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
const R: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const COMMENTS_REL: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/comments";
const FOOTNOTES_REL: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/footnotes";

fn pack(parts: &[(&str, String)]) -> Vec<u8> {
    let mut archive = PackageArchive::new();
    for (name, xml) in parts {
        archive.add(name, xml.as_bytes().to_vec()).unwrap();
    }
    archive.to_bytes().unwrap()
}

fn document(body: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="{W}" xmlns:r="{R}"><w:body>{body}</w:body></w:document>"#
    )
}

fn rels(extra: &[(&str, &str, &str)]) -> String {
    let mut out = String::from(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">"#,
    );
    for (id, kind, target) in extra {
        out.push_str(&format!(
            r#"<Relationship Id="{id}" Type="{kind}" Target="{target}"/>"#
        ));
    }
    out.push_str("</Relationships>");
    out
}

/// A document whose one paragraph is anchored by comment `0` with `body`
/// as the comment part content.
fn commented(anchor_body: &str, comment_paragraphs: &str) -> Vec<u8> {
    let doc = document(&format!(
        r#"<w:p><w:commentRangeStart w:id="0"/><w:r><w:t>{anchor_body}</w:t></w:r><w:commentRangeEnd w:id="0"/><w:r><w:commentReference w:id="0"/></w:r></w:p>"#
    ));
    let comments = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:comments xmlns:w="{W}"><w:comment w:id="0" w:author="Reviewer">{comment_paragraphs}</w:comment></w:comments>"#
    );
    pack(&[
        ("word/document.xml", doc),
        (
            "word/_rels/document.xml.rels",
            rels(&[("rIdC", COMMENTS_REL, "comments.xml")]),
        ),
        ("word/comments.xml", comments),
    ])
}

fn comment_body(bytes: &[u8]) -> String {
    let doc = import_docx(bytes).expect("comment fixture imports");
    assert_eq!(doc.comments.len(), 1, "one comment thread");
    doc.comments[0].body.clone()
}

#[test]
fn comment_runs_with_character_formatting_keep_their_text() {
    let bytes = commented(
        "anchor",
        r#"<w:p><w:pPr><w:pStyle w:val="CommentText"/></w:pPr><w:r><w:rPr><w:b/><w:i/><w:sz w:val="22"/><w:rFonts w:ascii="Calibri"/><w:lang w:val="en-US"/><w:noProof/></w:rPr><w:t>Bold</w:t></w:r></w:p><w:p><w:r><w:t>Second</w:t></w:r></w:p>"#,
    );
    assert_eq!(comment_body(&bytes), "Bold\nSecond");
}

#[test]
/// Confirmed gap (#195): a comment anchored in a table cell refuses the
/// whole document. Kept as a refusal, not a silent drop, until the owner
/// decides how table-cell comments should degrade.
fn comment_anchored_inside_a_table_cell_is_refused() {
    let doc = document(
        r#"<w:tbl><w:tblPr/><w:tblGrid><w:gridCol w:w="2000"/></w:tblGrid><w:tr><w:tc><w:p><w:commentRangeStart w:id="0"/><w:r><w:t>cell</w:t></w:r><w:commentRangeEnd w:id="0"/><w:r><w:commentReference w:id="0"/></w:r></w:p></w:tc></w:tr></w:tbl>"#,
    );
    let comments = format!(
        r#"<w:comments xmlns:w="{W}"><w:comment w:id="0" w:author="Reviewer"><w:p><w:r><w:t>In cell</w:t></w:r></w:p></w:comment></w:comments>"#
    );
    let bytes = pack(&[
        ("word/document.xml", doc),
        (
            "word/_rels/document.xml.rels",
            rels(&[("rIdC", COMMENTS_REL, "comments.xml")]),
        ),
        ("word/comments.xml", comments),
    ]);
    let error = import_docx(&bytes).expect_err("table-cell comment anchors are refused");
    assert!(error.contains("anchored to table cells"), "{error}");
}

#[test]
fn comment_body_with_hyperlink_insertion_and_field_text_keeps_visible_text() {
    let bytes = commented(
        "anchor",
        r#"<w:p><w:r><w:t xml:space="preserve">See </w:t></w:r><w:hyperlink w:anchor="target"><w:r><w:t>example</w:t></w:r></w:hyperlink><w:ins w:id="5" w:author="A"><w:r><w:t xml:space="preserve"> added</w:t></w:r></w:ins><w:del w:id="6" w:author="A"><w:r><w:delText>gone</w:delText></w:r></w:del><w:r><w:fldChar w:fldCharType="begin"/></w:r><w:r><w:instrText xml:space="preserve"> PAGE </w:instrText></w:r><w:r><w:fldChar w:fldCharType="separate"/></w:r><w:r><w:t>1</w:t></w:r><w:r><w:fldChar w:fldCharType="end"/></w:r></w:p>"#,
    );
    assert_eq!(comment_body(&bytes), "See example added1");
}

fn footnote_fixture(footnotes_xml: &str, refs: &str) -> Vec<u8> {
    let doc = document(&format!(r#"<w:p><w:r><w:t>Text</w:t></w:r>{refs}</w:p>"#));
    let notes = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:footnotes xmlns:w="{W}">{footnotes_xml}</w:footnotes>"#
    );
    pack(&[
        ("word/document.xml", doc),
        (
            "word/_rels/document.xml.rels",
            rels(&[("rIdF", FOOTNOTES_REL, "footnotes.xml")]),
        ),
        ("word/footnotes.xml", notes),
    ])
}

const NOTE_SPECIALS: &str = r#"<w:footnote w:type="separator" w:id="-1"><w:p><w:r><w:separator/></w:r></w:p></w:footnote><w:footnote w:type="continuationSeparator" w:id="0"><w:p><w:r><w:continuationSeparator/></w:r></w:p></w:footnote>"#;

#[test]
fn footnote_continuation_notice_and_other_separator_ids_import() {
    let notes = r#"<w:footnote w:type="separator" w:id="0"><w:p><w:r><w:separator/></w:r></w:p></w:footnote><w:footnote w:type="continuationSeparator" w:id="1"><w:p><w:r><w:continuationSeparator/></w:r></w:p></w:footnote><w:footnote w:type="continuationNotice" w:id="2"><w:p><w:r><w:t></w:t></w:r></w:p></w:footnote><w:footnote w:id="3"><w:p><w:r><w:t>Note body</w:t></w:r></w:p></w:footnote>"#;
    let bytes = footnote_fixture(notes, r#"<w:r><w:footnoteReference w:id="3"/></w:r>"#);
    let doc = import_docx(&bytes).expect("footnote specials import");
    assert_eq!(doc.footnotes.len(), 1);
    assert_eq!(doc.footnotes[0].body, "Note body");
}

#[test]
/// Confirmed gap (#195): the model forbids two notes at one offset
/// (`insert_footnote` rejects a duplicate anchor), so the import refuses.
fn adjacent_footnote_references_at_one_offset_are_refused() {
    let notes = format!(
        r#"{NOTE_SPECIALS}<w:footnote w:id="1"><w:p><w:r><w:t>First</w:t></w:r></w:p></w:footnote><w:footnote w:id="2"><w:p><w:r><w:t>Second</w:t></w:r></w:p></w:footnote>"#
    );
    let bytes = footnote_fixture(
        &notes,
        r#"<w:r><w:footnoteReference w:id="1"/></w:r><w:r><w:footnoteReference w:id="2"/></w:r>"#,
    );
    let error = import_docx(&bytes).expect_err("two notes at one offset are refused");
    assert!(error.contains("share an anchor position"), "{error}");
}

fn body_with_paragraph(ppr_and_runs: &str) -> Vec<u8> {
    pack(&[(
        "word/document.xml",
        document(&format!("<w:p>{ppr_and_runs}</w:p>")),
    )])
}

#[test]
/// Confirmed gap (#195): tracked paragraph formatting outside the modeled
/// set refuses the document (pinned by `malformed_and_unrepresentable_docx_revisions_are_rejected`).
fn tracked_paragraph_formats_outside_the_model_are_refused() {
    let bytes = body_with_paragraph(
        r#"<w:pPr><w:pStyle w:val="Heading2"/><w:keepNext/><w:widowControl/><w:pBdr><w:top w:val="single" w:sz="4" w:space="1" w:color="auto"/></w:pBdr><w:shd w:val="clear" w:color="auto" w:fill="EEEEEE"/><w:spacing w:beforeAutospacing="1"/><w:lang w:val="fr-FR"/><w:pPrChange w:id="1" w:author="A"><w:pPr><w:pStyle w:val="Subtitle"/><w:keepNext/><w:widowControl/><w:pBdr/><w:shd w:val="clear" w:fill="FFFFFF"/><w:lang w:val="en-US"/></w:pPr></w:pPrChange></w:pPr><w:r><w:t>Heading text</w:t></w:r>"#,
    );
    let error = import_docx(&bytes).expect_err("unmodeled tracked paragraph property is refused");
    assert!(error.contains("w:keepNext is not supported"), "{error}");
}

#[test]
/// Confirmed gap (#195): tracked run formatting outside the modeled set
/// refuses the document. Proofing language is modeled as no-change and imports.
fn tracked_run_formats_outside_the_model_are_refused() {
    let bytes = body_with_paragraph(
        r#"<w:r><w:rPr><w:rStyle w:val="Emphasis"/><w:highlight w:val="yellow"/><w:noProof/><w:lang w:val="ja-JP"/><w:rFonts w:eastAsia="MS Mincho"/><w:rPrChange w:id="2" w:author="A"><w:rPr><w:b/><w:lang w:val="en-US"/><w:noProof/><w:rStyle w:val="Strong"/><w:highlight w:val="green"/><w:rFonts w:eastAsia="SimSun"/></w:rPr></w:rPrChange></w:rPr><w:t>Changed run</w:t></w:r>"#,
    );
    let error = import_docx(&bytes).expect_err("unmodeled tracked run property is refused");
    assert!(error.contains("w:rStyle is not supported"), "{error}");
    let language_only = body_with_paragraph(
        r#"<w:r><w:rPr><w:lang w:val="ja-JP"/><w:noProof/><w:rPrChange w:id="2" w:author="A"><w:rPr><w:lang w:val="en-US"/></w:rPr></w:rPrChange></w:rPr><w:t>Changed run</w:t></w:r>"#,
    );
    let doc = import_docx(&language_only).expect("language-only run change imports");
    assert!(doc.editor_text().contains("Changed run"));
}

#[test]
fn empty_and_nested_revision_wrappers_import() {
    let empty = body_with_paragraph(
        r#"<w:ins w:id="1" w:author="A"/><w:del w:id="2" w:author="A"/><w:r><w:t>kept</w:t></w:r>"#,
    );
    let doc = import_docx(&empty).expect("empty revision wrappers import");
    assert!(doc.editor_text().contains("kept"));

    // Word writes a deletion inside an insertion when a second reviewer
    // removes text another reviewer inserted.
    let nested = body_with_paragraph(
        r#"<w:r><w:t xml:space="preserve">a </w:t></w:r><w:ins w:id="3" w:author="A"><w:del w:id="4" w:author="B"><w:r><w:delText>gone</w:delText></w:r></w:del></w:ins><w:r><w:t>tail</w:t></w:r>"#,
    );
    let doc = import_docx(&nested).expect("insertion containing a deletion imports");
    assert!(doc.editor_text().contains("tail"));
    // In neither the original nor the current text, so not imported.
    assert!(!doc.editor_text().contains("gone"));
}

#[test]
fn deleted_paragraph_mark_keeps_its_bookmark_on_export() {
    let mut before = WriterDocument::new("mark-bookmark", "Mark bookmark");
    before.blocks.push(RichBlock::new(1, "paragraph", "alpha"));
    before.blocks.push(RichBlock::new(2, "paragraph", "omega"));
    before.bookmarks.insert("keep".into(), 1);
    before.tracked_changes.set_recording(true);
    let mut changed = before.clone();
    changed
        .replace_editor_text_at("alphaomega", Some(5))
        .unwrap();
    changed.record_user_edit_from(&before, Some(5)).unwrap();
    let exported = export_docx(&changed).expect("paragraph-mark deletion exports");
    let xml = String::from_utf8(
        PackageArchive::from_bytes(&exported.bytes)
            .unwrap()
            .get("word/document.xml")
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert!(
        xml.contains("<w:del "),
        "paragraph mark is tracked as deleted"
    );
    assert!(xml.contains("w:name=\"keep\""), "bookmark survives: {xml}");
}

#[test]
fn package_relationship_targets_resolve_the_same_way_for_each_part() {
    for target in ["comments.xml", "./comments.xml", "/word/comments.xml"] {
        let doc = document(
            r#"<w:p><w:commentRangeStart w:id="0"/><w:r><w:t>a</w:t></w:r><w:commentRangeEnd w:id="0"/><w:r><w:commentReference w:id="0"/></w:r></w:p>"#,
        );
        let comments = format!(
            r#"<w:comments xmlns:w="{W}"><w:comment w:id="0" w:author="R"><w:p><w:r><w:t>body</w:t></w:r></w:p></w:comment></w:comments>"#
        );
        let bytes = pack(&[
            ("word/document.xml", doc),
            (
                "word/_rels/document.xml.rels",
                rels(&[("rIdC", COMMENTS_REL, target)]),
            ),
            ("word/comments.xml", comments),
        ]);
        let imported = import_docx(&bytes)
            .unwrap_or_else(|error| panic!("comments target {target:?} fails: {error}"));
        assert_eq!(imported.comments[0].body, "body", "target {target:?}");
    }
}

#[test]
fn reserved_relocation_names_skip_every_spelled_number() {
    // `loom_ns_12` in the text occupies candidates 1 and 12 (a substring search
    // sees both), so relocated prefixes start at 2.
    let xml = format!(
        r#"<w:document xmlns:w="{W}"><!-- loom_ns_12 --><a xmlns:w="urn:ext"><w:p/></a><b xmlns:w="urn:other"/></w:document>"#
    );
    let out = super::import::normalize_for_test(&xml);
    assert!(out.contains("xmlns:loom_ns_2=\"urn:ext\""), "{out}");
    assert!(!out.contains("xmlns:loom_ns_1="), "{out}");
    assert!(!out.contains("xmlns:loom_ns_12="), "{out}");
    roxmltree::Document::parse(&out).expect("relocated part is well-formed");
}

fn with_header(header_body: &str) -> Vec<u8> {
    let doc = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="{W}" xmlns:r="{R}"><w:body><w:p><w:r><w:t>Body</w:t></w:r></w:p><w:sectPr><w:headerReference w:type="default" r:id="rIdH"/><w:pgSz w:w="12240" w:h="15840"/><w:pgMar w:top="1440" w:right="1440" w:bottom="1440" w:left="1440" w:header="720" w:footer="720" w:gutter="0"/></w:sectPr></w:body></w:document>"#
    );
    let header_kind = "http://schemas.openxmlformats.org/officeDocument/2006/relationships/header";
    let header = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:hdr xmlns:w="{W}">{header_body}</w:hdr>"#
    );
    pack(&[
        ("word/document.xml", doc),
        (
            "word/_rels/document.xml.rels",
            rels(&[("rIdH", header_kind, "header1.xml")]),
        ),
        ("word/header1.xml", header),
    ])
}

#[test]
fn header_text_moved_away_by_a_tracked_move_is_not_imported() {
    let bytes = with_header(
        r#"<w:p><w:moveFrom w:id="1" w:author="A"><w:r><w:t>MoveOut</w:t></w:r></w:moveFrom><w:r><w:t>Stay</w:t></w:r></w:p>"#,
    );
    let doc = import_docx(&bytes).expect("header with a tracked move imports");
    assert_eq!(doc.header_footer.header_text, "Stay");
}

#[test]
fn header_empty_paragraphs_and_tracked_deletions_import_only_current_text() {
    let bytes = with_header(
        r#"<w:p><w:r><w:t>A</w:t></w:r></w:p><w:p/><w:p><w:r><w:t>Keep</w:t></w:r><w:del w:id="1" w:author="X"><w:r><w:delText>Gone</w:delText></w:r></w:del></w:p>"#,
    );
    let doc = import_docx(&bytes).expect("header with deletions imports");
    assert_eq!(doc.header_footer.header_text, "A Keep");
}

#[test]
fn default_namespace_redeclarations_do_not_repeat_an_in_scope_canonical_prefix() {
    let xml = format!(
        r#"<w:document xmlns:w="{W}"><w:body><p xmlns="{W}"><r><t>a</t></r></p><p xmlns="{W}"><r><t>b</t></r></p></w:body></w:document>"#
    );
    let out = super::import::normalize_for_test(&xml);
    assert_eq!(out.matches("xmlns:w=").count(), 1, "{out}");
    let parsed = roxmltree::Document::parse(&out).expect("normalized part is well-formed");
    let paragraphs = parsed
        .descendants()
        .filter(|node| node.has_tag_name((W, "p")))
        .count();
    assert_eq!(paragraphs, 2, "{out}");
}

#[test]
fn tracked_paragraph_mark_proofing_language_imports_as_no_change() {
    let bytes = body_with_paragraph(
        r#"<w:pPr><w:rPr><w:lang w:val="fr-FR"/><w:noProof/></w:rPr><w:pPrChange w:id="1" w:author="A"><w:pPr><w:rPr><w:lang w:val="en-US"/></w:rPr></w:pPr></w:pPrChange></w:pPr><w:r><w:t>Language only</w:t></w:r>"#,
    );
    let doc = import_docx(&bytes).expect("paragraph-mark proofing change imports");
    assert!(doc.editor_text().contains("Language only"));
}

#[test]
fn footnote_and_comment_part_targets_resolve_the_same_way() {
    for target in [
        "footnotes.xml",
        "./footnotes.xml",
        "../word/footnotes.xml",
        "/word/footnotes.xml",
    ] {
        let notes = format!(
            r#"{NOTE_SPECIALS}<w:footnote w:id="1"><w:p><w:r><w:t>Body</w:t></w:r></w:p></w:footnote>"#
        );
        let doc = document(
            r#"<w:p><w:r><w:t>Text</w:t></w:r><w:r><w:footnoteReference w:id="1"/></w:r></w:p>"#,
        );
        let notes_part = format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:footnotes xmlns:w="{W}">{notes}</w:footnotes>"#
        );
        let bytes = pack(&[
            ("word/document.xml", doc),
            (
                "word/_rels/document.xml.rels",
                rels(&[("rIdF", FOOTNOTES_REL, target)]),
            ),
            ("word/footnotes.xml", notes_part),
        ]);
        let imported = import_docx(&bytes)
            .unwrap_or_else(|error| panic!("footnote target {target:?} fails: {error}"));
        assert_eq!(imported.footnotes[0].body, "Body", "target {target:?}");
    }
}
