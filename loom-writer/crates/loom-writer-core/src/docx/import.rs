//! Word document (`.docx`) import into [`WriterDocument`].
//!
//! Imports paragraphs, headings (1-6), lists (bulleted and numbered),
//! inline character formatting (bold, italic, underline, strikethrough, fonts),
//! tables (`<w:tbl>`), and document core properties (title).

use loom_objects::table::TextRun;
use loom_package::zip::PackageArchive;
use loom_text::{CharacterStyle, FontWeight, StyleRun};
use roxmltree::Node;

use super::header_footer;
use super::inline_style::{attribute_value, property_tag_with_start, writer_color};
use super::paragraph_style_import::LocalParagraphFormatChange;
use super::xml::W_NS;
use crate::revisions::RevisionBlockFormatChange;
use crate::{
    RevisionAnchor, RevisionBoundaryKind, RevisionKind, RevisionPayload, RevisionRecord, RichBlock,
    WriterDocument,
};

mod complex_script;
mod hyperlink;
mod inspect_warnings;
mod namespace;
mod page_setup;
mod revision_markup;
mod run_content;
mod run_style;
mod table;
mod textbox;
use revision_markup::{
    collect_revision_runs, revision_markup, validate_revision_markup_scope, RevisionMarkup,
};
use table::parse_table;

/// The per-entry inflated-size cap for DOCX import, re-exported for the
/// hostile-import regression tests.
#[cfg(test)]
pub(super) const MAX_DOCX_ENTRY_BYTES: u64 = namespace::MAX_DOCX_ENTRY_BYTES;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct FootnoteReference {
    pub ooxml_id: i32,
    pub block_id: u64,
    pub offset: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct LocalFootnoteReference {
    ooxml_id: i32,
    offset: usize,
}

struct LocalRevision {
    id: u64,
    author: String,
    kind: RevisionKind,
    boundary_kind: RevisionBoundaryKind,
    start: usize,
    end: usize,
    before: Option<RevisionPayload>,
    after: Option<RevisionPayload>,
}

/// Unescapes predefined and numeric XML entities without splitting UTF-8 bytes.
pub(crate) fn xml_unescape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut cursor = 0usize;
    while let Some(relative_ampersand) = value[cursor..].find('&') {
        let start = cursor + relative_ampersand;
        out.push_str(&value[cursor..start]);
        let Some(relative_semicolon) = value[start..].find(';') else {
            out.push('&');
            cursor = start + 1;
            continue;
        };
        let end = start + relative_semicolon;
        let entity = &value[start + 1..end];
        let decoded = match entity {
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            "amp" => Some('&'),
            value if value.starts_with("#x") || value.starts_with("#X") => {
                u32::from_str_radix(&value[2..], 16)
                    .ok()
                    .and_then(char::from_u32)
            }
            value if value.starts_with('#') => {
                value[1..].parse::<u32>().ok().and_then(char::from_u32)
            }
            _ => None,
        };
        if let Some(character) = decoded {
            out.push(character);
        } else {
            out.push_str(&value[start..=end]);
        }
        cursor = end + 1;
    }
    out.push_str(&value[cursor..]);
    out
}

/// The `w:val` of the paragraph's `w:ilvl`, the numbering level it sits at.
fn num_pr_level(p_xml: &str) -> Option<String> {
    let start = p_xml.find("<w:numPr")?;
    let rest = &p_xml[start..];
    let snippet = &rest[..rest.find("</w:numPr>").unwrap_or(rest.len())];
    let at = snippet.find("<w:ilvl")?;
    extract_attribute_value(&snippet[at..], "w:val")
}

#[cfg(test)]
pub(super) fn normalize_for_test(xml: &str) -> String {
    namespace::normalize_xml_prefixes(xml).expect("normalizes")
}

/// Inspects a `.docx` package archive for unsupported constructs.
pub fn inspect_docx_unsupported(docx_bytes: &[u8]) -> Result<Vec<String>, String> {
    let archive = namespace::open_normalized_docx_archive(docx_bytes)?;
    let mut warnings = Vec::new();

    for path in archive.paths() {
        if (path.starts_with("word/diagrams/") || path.contains("diagram"))
            && !warnings.iter().any(|w: &String| w.contains("SmartArt"))
        {
            warnings.push("SmartArt diagrams are not supported and will be omitted.".to_string());
        }
        if path.starts_with("word/embeddings/")
            && !warnings.iter().any(|w: &String| w.contains("OLE"))
        {
            warnings.push("Embedded OLE objects are not supported.".to_string());
        }
        if (path.contains("vbaProject.bin") || path.contains("vbaData.xml"))
            && !warnings.iter().any(|w: &String| w.contains("VBA"))
        {
            warnings.push("Macros and VBA code are not supported.".to_string());
        }
        if path.ends_with("endnotes.xml")
            && !warnings
                .iter()
                .any(|warning: &String| warning.contains("Endnotes"))
        {
            warnings.push("Endnotes are not supported and will be omitted.".to_string());
        }
        let lower = path.to_ascii_lowercase();
        if (path.starts_with("word/media/") || path.starts_with("media/"))
            && ![".png", ".jpg", ".jpeg"]
                .iter()
                .any(|ext| lower.ends_with(ext))
            && !warnings.iter().any(|w: &String| w.contains("PNG and JPEG"))
        {
            warnings.push(
                "Pictures other than PNG and JPEG are not supported and will be omitted."
                    .to_string(),
            );
        }
    }

    let document_xml = match archive.get("word/document.xml") {
        Some(doc_bytes) => Some(
            std::str::from_utf8(doc_bytes)
                .map_err(|_| "document.xml is not valid UTF-8".to_string())?,
        ),
        None => None,
    };
    let document = document_xml.and_then(|xml| roxmltree::Document::parse(xml).ok());
    if let Some(xml) = document_xml {
        let unsupported_background = document.as_ref().is_some_and(|document| {
            document
                .root_element()
                .children()
                .find(|node| node.has_tag_name((W_NS, "background")))
                .is_some_and(|background| {
                    page_setup::supported_background_appearance(background).is_none()
                })
        });
        if unsupported_background
            && !warnings
                .iter()
                .any(|warning: &String| warning.contains("document background"))
        {
            warnings.push(
                "Non-black/white, theme, or drawing document backgrounds are not supported and will be omitted."
                    .to_string(),
            );
        }
        if (xml.contains("<m:oMath") || xml.contains("<m:oMathPara"))
            && !warnings.iter().any(|w: &String| w.contains("Equation"))
        {
            warnings.push("Mathematical equations (OMML) are not supported.".to_string());
        }
        if xml.contains("<w:endnoteReference")
            && !warnings
                .iter()
                .any(|warning: &String| warning.contains("Endnotes"))
        {
            warnings.push("Endnotes are not supported and will be omitted.".to_string());
        }
        if (xml.contains("<w:pict") || xml.contains("<v:imagedata"))
            && !warnings.iter().any(|w: &String| w.contains("older"))
        {
            warnings.push(
                "Pictures in the older Word format are not supported and will be omitted."
                    .to_string(),
            );
        }
        if xml.contains("<wp:anchor") && !warnings.iter().any(|w: &String| w.contains("Floating")) {
            warnings.push("Floating pictures are placed in the text, one to a line.".to_string());
        }
    }
    if let Some(warning) = complex_script::unsupported_warning(&archive, document.as_ref()) {
        if !warnings
            .iter()
            .any(|warning: &String| warning.contains("Complex-script"))
        {
            warnings.push(warning);
        }
    }

    // When the section cannot be read the importer imports no header or footer
    // text either, so there is no part whose deletions could be lost.
    let header_footer_parts = document_xml
        .and_then(|xml| header_footer::resolved_part_paths(xml, &archive).ok())
        .unwrap_or_default();
    inspect_warnings::degradation_warnings(
        &archive,
        document.as_ref(),
        &header_footer_parts,
        &mut warnings,
    );

    Ok(warnings)
}

pub fn import_docx(docx_bytes: &[u8]) -> Result<WriterDocument, String> {
    let archive = namespace::open_normalized_docx_archive(docx_bytes)?;
    let document_xml = archive
        .get("word/document.xml")
        .ok_or_else(|| "docx archive missing word/document.xml".to_string())?;
    let xml = std::str::from_utf8(document_xml)
        .map_err(|_| "document.xml is not valid UTF-8".to_string())?;

    // Document title from docProps/core.xml when available.
    let title = archive
        .get("docProps/core.xml")
        .and_then(|bytes| std::str::from_utf8(bytes).ok())
        .and_then(extract_core_title)
        .unwrap_or_else(|| "Untitled Document".to_string());

    let (blocks, references, revisions, block_formats, comment_anchors, hyperlink_spans, bookmarks) =
        parse_document_body_and_references(xml, Some(&archive))?;
    let document = roxmltree::Document::parse(xml)
        .map_err(|error| format!("invalid DOCX document.xml: {error}"))?;
    let reference_count = document
        .descendants()
        .filter(|node| node.has_tag_name((W_NS, "footnoteReference")))
        .count();
    if reference_count != references.len() {
        return Err(
            "DOCX footnote reference is outside a supported paragraph or table cell".into(),
        );
    }
    let footnotes = super::footnotes::import_document(&archive, &references, &blocks)?;
    let comments = super::comments_import::import_document(&archive, &comment_anchors, &blocks)?;
    let recording = import_track_revisions(&archive)?;
    let tracked_changes_author = super::package::import_tracked_changes_author(&archive)?;

    let mut doc = WriterDocument::new("imported-doc", title);
    doc.page = page_setup::import_page_setup(xml)?;
    doc.header_footer = header_footer::import_config(xml, &archive)?;
    doc.blocks = blocks;
    doc.footnotes = footnotes;
    doc.comments = comments;
    for span in hyperlink_spans {
        doc.hyperlinks.set(span);
    }
    for (name, block_id) in bookmarks {
        doc.bookmarks.insert(name, block_id);
    }
    // A header/footer needs room from the page edge. Word and LibreOffice
    // happily author smaller margins; widening the margin to the model
    // minimum preserves the header text (and every body block) instead of
    // rejecting the document over a margin detail.
    {
        let mut page_style = doc.page.page_style();
        let mut adjusted = false;
        if !doc.header_footer.header_text.is_empty()
            && page_style.margin_top_pt < crate::header_footer::MIN_HEADER_FOOTER_MARGIN_PT
        {
            page_style.margin_top_pt = crate::header_footer::MIN_HEADER_FOOTER_MARGIN_PT;
            adjusted = true;
        }
        if !doc.header_footer.footer_text.is_empty()
            && page_style.margin_bottom_pt < crate::header_footer::MIN_HEADER_FOOTER_MARGIN_PT
        {
            page_style.margin_bottom_pt = crate::header_footer::MIN_HEADER_FOOTER_MARGIN_PT;
            adjusted = true;
        }
        if adjusted {
            let _ = doc.page.set_custom_geometry_points(
                page_style.width_pt,
                page_style.height_pt,
                page_style.margin_top_pt,
                page_style.margin_bottom_pt,
                page_style.margin_left_pt,
                page_style.margin_right_pt,
            );
            // Orientation is geometry-derived; reapplying it is a no-op for
            // the clamped margins but keeps custom geometry consistent.
        }
    }
    doc.header_footer
        .validate_for_page_style(&doc.page.page_style())
        .map_err(str::to_owned)?;
    doc.import_docx_revisions(revisions, block_formats, recording, tracked_changes_author)?;

    Ok(doc)
}

/// Parses the contents of `<w:body>` into a list of [`RichBlock`]s.
pub fn parse_document_body(xml: &str) -> Result<Vec<RichBlock>, String> {
    parse_document_body_with_archive(xml, None)
}

pub fn parse_document_body_with_archive(
    xml: &str,
    archive: Option<&PackageArchive>,
) -> Result<Vec<RichBlock>, String> {
    parse_document_body_and_references(xml, archive).map(|(blocks, _, _, _, _, _, _)| blocks)
}

type ParsedDocumentBody = (
    Vec<RichBlock>,
    Vec<FootnoteReference>,
    Vec<RevisionRecord>,
    std::collections::BTreeMap<u64, RevisionBlockFormatChange>,
    Vec<super::comments_import::CommentAnchor>,
    Vec<crate::hyperlinks::HyperlinkSpan>,
    Vec<(String, u64)>,
);

fn parse_document_body_and_references(
    xml: &str,
    archive: Option<&PackageArchive>,
) -> Result<ParsedDocumentBody, String> {
    // Bound nesting before any tree parse, then canonicalize namespace
    // prefixes so the literal searches below work for equivalent XML
    // written with other prefixes (issue #136). Archives opened through
    // `import_docx` are already normalized; this keeps direct callers
    // of `parse_document_body` equally safe.
    namespace::validate_nesting_depth(xml, "word/document.xml")?;
    let normalized = namespace::normalize_xml_prefixes(xml)?;
    let xml = normalized.as_str();
    validate_revision_markup_scope(xml)?;
    let root_tag = document_root_tag(xml)?;
    let body_start_tag = "<w:body";
    let body_start = match xml.find(body_start_tag) {
        Some(pos) => {
            let after = pos + body_start_tag.len();
            let close = xml[after..]
                .find('>')
                .ok_or_else(|| "malformed <w:body> tag".to_string())?;
            after + close + 1
        }
        None => return Err("docx missing <w:body>".to_string()),
    };

    let body_end = xml[body_start..]
        .find("</w:body>")
        .map(|pos| body_start + pos)
        .unwrap_or(xml.len());

    let body_xml = textbox::hoist_textbox_stories(&xml[body_start..body_end]);
    let body_xml = body_xml.as_str();
    let mut blocks = Vec::new();
    let mut references = Vec::new();
    let mut revisions: Vec<RevisionRecord> = Vec::new();
    let mut block_formats = std::collections::BTreeMap::new();
    let mut comment_anchors = Vec::new();
    let mut hyperlink_spans = Vec::new();
    let mut bookmarks: Vec<(String, u64)> = Vec::new();
    // Relationship targets resolve once per import, not per paragraph.
    let hyperlink_rels = archive
        .and_then(|archive| archive.get("word/_rels/document.xml.rels"))
        .map(|bytes| parse_rels(&String::from_utf8_lossy(bytes)))
        .unwrap_or_default();
    let mut cursor = 0usize;
    let mut next_id = 1u64;
    // Absolute offset of the next `w:tbl` at or after the cursor, `None`
    // when the body has no table left. Searching the whole remainder on
    // every paragraph made table-free bodies quadratic (issue #195).
    let mut next_table: Option<Option<usize>> = None;

    while cursor < body_xml.len() {
        let rest = &body_xml[cursor..];
        let p_pos = find_tag_start(rest, "w:p");
        let tbl_pos = match next_table {
            Some(found) if found.is_none_or(|absolute| absolute >= cursor) => {
                found.map(|absolute| absolute - cursor)
            }
            _ => {
                let found = find_tag_start(rest, "w:tbl").map(|relative| cursor + relative);
                next_table = Some(found);
                found.map(|absolute| absolute - cursor)
            }
        };

        match (p_pos, tbl_pos) {
            (Some(p_rel), Some(tbl_rel)) if tbl_rel < p_rel => {
                let tbl_abs = cursor + tbl_rel;
                if let Some((block, next_cursor, table_references, table_revisions)) =
                    parse_table(body_xml, tbl_abs, next_id, root_tag)?
                {
                    if table_revisions
                        .iter()
                        .any(|revision| revisions.iter().any(|existing| existing.id == revision.id))
                    {
                        return Err("DOCX revision ID is reused across document blocks".into());
                    }
                    revisions.extend(table_revisions);
                    blocks.push(block);
                    references.extend(table_references);
                    next_id += 1;
                    cursor = next_cursor;
                } else {
                    cursor = tbl_abs + "<w:tbl".len();
                }
            }
            (Some(_), Some(_)) | (Some(_), None) => {
                let p_rel = p_pos.unwrap();
                let p_abs = cursor + p_rel;
                let mut local_references = Vec::new();
                let mut local_revisions = Vec::new();
                let mut local_paragraph_formats = Vec::new();
                let mut local_hyperlinks = Vec::new();
                if let Some((block_opt, next_cursor)) = parse_paragraph(
                    body_xml,
                    p_abs,
                    next_id,
                    archive,
                    &hyperlink_rels,
                    root_tag,
                    ParagraphOutput {
                        footnotes: &mut local_references,
                        revisions: &mut local_revisions,
                        paragraph_formats: &mut local_paragraph_formats,
                        comment_anchors: &mut comment_anchors,
                        hyperlinks: &mut local_hyperlinks,
                        extract_objects: true,
                    },
                )? {
                    if let Some(block) = block_opt {
                        hyperlink_spans.extend(local_hyperlinks);
                        references.extend(local_references.into_iter().map(|reference| {
                            FootnoteReference {
                                ooxml_id: reference.ooxml_id,
                                block_id: block.id,
                                offset: reference.offset,
                            }
                        }));
                        if local_revisions.iter().any(|revision| {
                            block_formats.contains_key(&revision.id)
                                || local_paragraph_formats
                                    .iter()
                                    .any(|change| change.id == revision.id)
                        }) {
                            return Err(
                                "DOCX revision ID collides between inline and paragraph formatting"
                                    .into(),
                            );
                        }
                        for revision in local_revisions {
                            if let Some(existing) = revisions
                                .iter_mut()
                                .find(|existing| existing.id == revision.id)
                            {
                                let previous = blocks.last().ok_or_else(|| {
                                    "DOCX revision ID cannot span an empty document".to_string()
                                })?;
                                WriterDocument::merge_docx_paragraph_revision(
                                    existing, revision, previous, &block,
                                )?;
                            } else {
                                revisions.push(revision);
                            }
                        }
                        for change in local_paragraph_formats {
                            if revisions.iter().any(|revision| revision.id == change.id)
                                || block_formats.contains_key(&change.id)
                            {
                                return Err(
                                    "DOCX reuses a revision ID for paragraph formatting".into()
                                );
                            }
                            let payload = RevisionPayload {
                                text: block.text.as_str().to_owned(),
                                runs: block.runs.clone(),
                            };
                            revisions.push(RevisionRecord {
                                id: change.id,
                                author: change.author,
                                anchor: RevisionAnchor {
                                    block_id: block.id,
                                    start: 0,
                                    end: block.text.len_bytes(),
                                    end_block_id: None,
                                    prefix_sha256: crate::zip::sha256(&[]),
                                },
                                kind: RevisionKind::Formatting,
                                boundary_kind: RevisionBoundaryKind::Unknown,
                                before: Some(payload.clone()),
                                after: Some(payload),
                            });
                            block_formats.insert(
                                change.id,
                                RevisionBlockFormatChange {
                                    before: change.before,
                                    after: change.after,
                                },
                            );
                        }
                        // Bookmark destinations: user bookmarks starting
                        // in this paragraph target the paragraph's block
                        // (the model has block granularity). Internal
                        // underscore bookmarks are producer state.
                        {
                            let slice = &body_xml[p_abs..next_cursor];
                            let mut mark_at = 0usize;
                            while let Some(rel) = slice[mark_at..].find("<w:bookmarkStart") {
                                let mstart = mark_at + rel;
                                let mend = slice[mstart..]
                                    .find('>')
                                    .map_or(slice.len(), |e| mstart + e + 1);
                                if let Some(name) =
                                    extract_attribute_value(&slice[mstart..mend], "w:name")
                                        .filter(|name| !name.starts_with('_'))
                                {
                                    bookmarks.push((name, block.id));
                                }
                                mark_at = mend;
                            }
                        }
                        let object = block.is_image() || block.kind == crate::CHART_BLOCK_KIND;
                        blocks.push(block);
                        next_id += 1;
                        // A picture or chart block holds no prose, so words sharing
                        // its paragraph become a paragraph of their own.
                        if object {
                            let mut text_hyperlinks = Vec::new();
                            let text = parse_paragraph(
                                body_xml,
                                p_abs,
                                next_id,
                                archive,
                                &hyperlink_rels,
                                root_tag,
                                ParagraphOutput {
                                    footnotes: &mut Vec::new(),
                                    revisions: &mut Vec::new(),
                                    paragraph_formats: &mut Vec::new(),
                                    comment_anchors: &mut Vec::new(),
                                    hyperlinks: &mut text_hyperlinks,
                                    extract_objects: false,
                                },
                            )?
                            .and_then(|(block, _)| block)
                            .filter(|block| !block.text.as_str().trim().is_empty());
                            if let Some(block) = text {
                                hyperlink_spans.extend(text_hyperlinks);
                                blocks.push(block);
                                next_id += 1;
                            }
                        }
                    } else if !local_references.is_empty() {
                        return Err("DOCX footnote reference has no paragraph block".into());
                    } else if !local_revisions.is_empty() {
                        return Err("DOCX tracked change has no paragraph block".into());
                    }
                    cursor = next_cursor;
                } else {
                    cursor = p_abs + "<w:p".len();
                }
            }
            (None, Some(tbl_rel)) => {
                let tbl_abs = cursor + tbl_rel;
                if let Some((block, next_cursor, table_references, table_revisions)) =
                    parse_table(body_xml, tbl_abs, next_id, root_tag)?
                {
                    if table_revisions
                        .iter()
                        .any(|revision| revisions.iter().any(|existing| existing.id == revision.id))
                    {
                        return Err("DOCX revision ID is reused across document blocks".into());
                    }
                    revisions.extend(table_revisions);
                    blocks.push(block);
                    references.extend(table_references);
                    next_id += 1;
                    cursor = next_cursor;
                } else {
                    cursor = tbl_abs + "<w:tbl".len();
                }
            }
            (None, None) => break,
        }
    }

    table::normalize_paragraph_mark_revisions(
        &mut blocks,
        &references,
        &mut revisions,
        &comment_anchors,
        &mut hyperlink_spans,
    )?;
    super::comments_import::validate_document_markers(xml, &comment_anchors)?;
    Ok((
        blocks,
        references,
        revisions,
        block_formats,
        comment_anchors,
        hyperlink_spans,
        bookmarks,
    ))
}

fn find_tag_start(xml: &str, tag_name: &str) -> Option<usize> {
    let mut offset = 0;
    let needle = format!("<{tag_name}");
    while let Some(pos) = xml[offset..].find(&needle) {
        let candidate = offset + pos;
        let after = candidate + needle.len();
        if after < xml.len() {
            let next_byte = xml.as_bytes()[after];
            if next_byte == b'>'
                || next_byte == b' '
                || next_byte == b'/'
                || next_byte == b'\n'
                || next_byte == b'\r'
                || next_byte == b'\t'
            {
                return Some(candidate);
            }
        }
        offset = candidate + needle.len();
    }
    None
}

/// Index just past the `</w:p>` matching the `<w:p…>` opening at `start`,
/// counting nested paragraphs. A VML text box (`w:pict/v:textbox/
/// w:txbxContent/w:p`) nests a paragraph inside the outer one; slicing
/// at the first close truncated the outer paragraph mid-shape and the
/// wrapped reparse rejected the whole document (issue #136). Comments
/// are skipped so markup inside them cannot skew the count.
fn matching_paragraph_end(xml: &str, start: usize) -> Option<usize> {
    let mut depth = 0usize;
    let mut cursor = start;
    while let Some(relative) = xml[cursor..].find('<') {
        let pos = cursor + relative;
        match namespace::special_markup_end(xml, pos) {
            Ok(Some(end)) => {
                cursor = end;
                continue;
            }
            Ok(None) => {}
            Err(()) => return None,
        }
        let tag_end = namespace::scan_tag_end(xml, pos)?;
        let tag = &xml[pos..=tag_end];
        if let Some(after_slash) = tag.strip_prefix("</") {
            let inner = after_slash.strip_suffix('>')?;
            let name_end = inner
                .find(|c: char| c.is_ascii_whitespace())
                .unwrap_or(inner.len());
            if inner[name_end..].chars().all(|c| c.is_ascii_whitespace())
                && &inner[..name_end] == "w:p"
            {
                if depth <= 1 {
                    return Some(tag_end + 1);
                }
                depth -= 1;
            }
        } else {
            let inner = &tag[1..tag.len() - 1];
            let self_closing = inner.ends_with('/');
            let name_end = inner
                .find(|c: char| c.is_ascii_whitespace() || c == '/')
                .unwrap_or(inner.len());
            if &inner[..name_end] == "w:p" {
                if self_closing {
                    if depth == 0 {
                        return Some(tag_end + 1);
                    }
                } else {
                    depth += 1;
                }
            }
        }
        cursor = tag_end + 1;
    }
    None
}

/// A paragraph holding one inline picture as a picture block. `None` when
/// the paragraph has no picture, or its picture is not a PNG or JPEG the
/// package carries (the paragraph then imports as text, as before).
fn parse_picture(p_xml: &str, id: u64, archive: &PackageArchive) -> Option<RichBlock> {
    let drawing = &p_xml[p_xml.find("<w:drawing")?..];
    if drawing.contains("<c:chart") {
        return None;
    }
    let blip = &drawing[drawing.find("<a:blip")?..];
    let rid = extract_attribute_value(blip, "r:embed")?;
    let rels_xml = archive
        .get("word/_rels/document.xml.rels")
        .map(|b| String::from_utf8_lossy(b).to_string())
        .unwrap_or_default();
    let target = parse_rels(&rels_xml).get(&rid)?.clone();
    let path = super::part_path::resolve_relationship_target(&target).ok()?;
    let name = extract_attribute_value(drawing, "descr")
        .filter(|descr| !descr.trim().is_empty())
        .or_else(|| path.rsplit('/').next().map(str::to_string))
        .unwrap_or_else(|| "picture".to_string());
    let mut image = crate::InlineImage::from_bytes(&name, archive.get(&path)?.to_vec()).ok()?;
    // The size Word shows it at, in English Metric Units.
    if let Some(extent) = drawing.find("<wp:extent") {
        let extent = &drawing[extent..];
        let emu = |attr: &str| {
            extract_attribute_value(extent, attr)
                .and_then(|v| v.parse::<f32>().ok())
                .filter(|v| *v > 0.0)
        };
        if let (Some(cx), Some(cy)) = (emu("cx"), emu("cy")) {
            image.width_pt = cx / 12_700.0;
            image.height_pt = cy / 12_700.0;
        }
    }
    crate::image_wrap::apply_docx_anchor(&mut image, drawing, extract_attribute_value);
    let text = crate::images::picture_text(id as u32);
    let mut block = RichBlock::new(id, crate::IMAGE_BLOCK_KIND, &text);
    block.image = Some(image);
    Some(block)
}

fn document_root_tag(xml: &str) -> Result<&str, String> {
    let start = xml
        .find("<w:document")
        .ok_or_else(|| "DOCX is missing its w:document root".to_string())?;
    let end = xml[start..]
        .find('>')
        .map(|relative| start + relative + 1)
        .ok_or_else(|| "malformed DOCX w:document tag".to_string())?;
    Ok(&xml[start..end])
}

fn import_track_revisions(archive: &PackageArchive) -> Result<bool, String> {
    let Some(bytes) = archive.get("word/settings.xml") else {
        return Ok(false);
    };
    let settings = std::str::from_utf8(bytes)
        .map_err(|_| "DOCX settings.xml is not valid UTF-8".to_string())?;
    let document = roxmltree::Document::parse(settings)
        .map_err(|error| format!("invalid DOCX settings.xml: {error}"))?;
    let mut nodes = document
        .descendants()
        .filter(|node| node.has_tag_name((W_NS, "trackRevisions")));
    let Some(node) = nodes.next() else {
        return Ok(false);
    };
    if nodes.next().is_some() {
        return Err("DOCX settings contain duplicate trackRevisions elements".into());
    }
    match node.attribute((W_NS, "val")) {
        None | Some("1" | "true" | "on") => Ok(true),
        Some("0" | "false" | "off") => Ok(false),
        Some(value) => Err(format!("DOCX trackRevisions has invalid value {value:?}")),
    }
}

fn parse_run_properties(properties: Node<'_, '_>) -> Result<CharacterStyle, String> {
    let mut style = CharacterStyle::default();
    // Explicit `w:b`/`w:i` presence (even `w:val="0"`) wins over a
    // Pages-style font-name suffix such as "Cambria Bold"; see `run_style`.
    let mut has_bold_flag = false;
    let mut has_italic_flag = false;
    let elements = properties.children().filter(Node::is_element);
    for property in elements {
        if property.tag_name().namespace() != Some(W_NS) {
            continue;
        }
        match property.tag_name().name() {
            "b" => {
                has_bold_flag = true;
                if xml_property_is_enabled(property) {
                    style.weight = FontWeight::Bold;
                }
            }
            "i" => {
                has_italic_flag = true;
                if xml_property_is_enabled(property) {
                    style.italic = true;
                }
            }
            "u" if xml_property_is_enabled(property) => style.underline = true,
            "strike" if xml_property_is_enabled(property) => style.strikethrough = true,
            // The *Cs suffixes style complex scripts. They are modeled on
            // their own fields (never the Latin axes above, which would
            // wrongly restyle Latin text) and dropped again for runs whose
            // text is not complex-script; see `complex_script`.
            "bCs" => style.cs_bold = Some(xml_property_is_enabled(property)),
            "iCs" => style.cs_italic = Some(xml_property_is_enabled(property)),
            "sz" => {
                if let Some(value) = property.attribute((W_NS, "val")) {
                    if let Ok(half_points) = value.parse::<f32>() {
                        style.font_size = half_points / 2.0;
                        style.explicit_size = true;
                    }
                }
            }
            "szCs" => {
                if let Some(value) = property.attribute((W_NS, "val")) {
                    if let Ok(half_points) = value.parse::<f32>() {
                        style.cs_font_size = Some(half_points / 2.0);
                    }
                }
            }
            // `w:kernCs` (the complex-script kerning threshold) has no
            // modeled counterpart; the warning scanner reports it.
            "kernCs" => {}
            "color" => {
                if let Some(value) = property.attribute((W_NS, "val")) {
                    style.color = if value == "auto" {
                        None
                    } else {
                        Some(writer_color(value).ok_or_else(|| {
                            "DOCX color value must be six hexadecimal digits".to_string()
                        })?)
                    };
                }
            }
            "rFonts" => {
                if let Some(value) = property.attribute((W_NS, "ascii")) {
                    if !value.is_empty() {
                        style.font_family = value.to_owned();
                    }
                }
                if let Some(value) = property.attribute((W_NS, "cs")) {
                    if !value.is_empty() {
                        style.cs_font_family = Some(value.to_owned());
                    }
                }
            }
            "vertAlign" => {
                if let Some(value) = property.attribute((W_NS, "val")) {
                    style.superscript = value == "superscript";
                    style.subscript = value == "subscript";
                }
            }
            _ => {}
        }
    }
    run_style::apply_font_name_style_cues(&mut style, has_bold_flag, has_italic_flag);
    Ok(style)
}

fn xml_property_is_enabled(property: Node<'_, '_>) -> bool {
    !matches!(
        property.attribute((W_NS, "val")),
        Some("0" | "false" | "off" | "none")
    )
}

fn parse_run_style(run: Node<'_, '_>) -> Result<CharacterStyle, String> {
    let Some(properties) = run.children().find(|node| node.has_tag_name((W_NS, "rPr"))) else {
        return Ok(CharacterStyle::default());
    };
    let mut style = parse_run_properties(properties)?;
    complex_script::retain_complex_script_axes(&mut style, run);
    Ok(style)
}

fn validate_tracked_run_properties(
    properties: Node<'_, '_>,
    allow_change: bool,
) -> Result<(), String> {
    for property in properties.children().filter(Node::is_element) {
        if property.tag_name().namespace() != Some(W_NS) {
            continue;
        }
        let name = property.tag_name().name();
        // Proofing language and "no proofing" change nothing that is drawn.
        if matches!(name, "lang" | "noProof") || allow_change && name == "rPrChange" {
            continue;
        }
        if !matches!(
            name,
            "b" | "bCs"
                | "i"
                | "iCs"
                | "u"
                | "strike"
                | "sz"
                | "szCs"
                | "kernCs"
                | "color"
                | "rFonts"
                | "vertAlign"
        ) {
            return Err(format!(
                "DOCX tracked formatting property w:{name} is not supported"
            ));
        }
        if name == "u"
            && !matches!(
                property.attribute((W_NS, "val")),
                None | Some("single" | "none")
            )
        {
            return Err("DOCX tracked underline style is not supported".into());
        }
        if name == "rFonts" {
            // The `w:cs` font is modeled now; `w:hAnsi`/`w:eastAsia`
            // differences still have no representation.
            let ascii = property.attribute((W_NS, "ascii"));
            if ["hAnsi", "eastAsia"].into_iter().any(|slot| {
                property
                    .attribute((W_NS, slot))
                    .is_some_and(|value| Some(value) != ascii)
            }) {
                return Err("DOCX tracked script-specific fonts are not supported".into());
            }
        }
    }
    Ok(())
}

fn parse_run_format_revision(
    run: Node<'_, '_>,
) -> Result<Option<(RevisionMarkup, CharacterStyle)>, String> {
    let Some(properties) = run.children().find(|node| node.has_tag_name((W_NS, "rPr"))) else {
        return Ok(None);
    };
    let mut changes = properties
        .children()
        .filter(|node| node.has_tag_name((W_NS, "rPrChange")));
    let Some(change) = changes.next() else {
        return Ok(None);
    };
    if changes.next().is_some() {
        return Err("DOCX run has multiple formatting revisions".into());
    }
    validate_tracked_run_properties(properties, true)?;
    let mut old_properties = change
        .children()
        .filter(|node| node.has_tag_name((W_NS, "rPr")));
    let markup = revision_markup(change, RevisionKind::Formatting)?;
    // LibreOffice omits the previous `w:rPr` when the pre-change run had
    // no properties at all; that is an empty previous style, not a
    // malformed revision. A change carrying other elements still fails.
    let Some(old) = old_properties.next() else {
        if change.children().any(|child| child.is_element()) {
            return Err("DOCX nested or duplicate formatting revisions are unsupported".into());
        }
        return Ok(Some((markup, CharacterStyle::default())));
    };
    if old_properties.next().is_some()
        || old
            .children()
            .any(|node| node.has_tag_name((W_NS, "rPrChange")))
    {
        return Err("DOCX nested or duplicate formatting revisions are unsupported".into());
    }
    validate_tracked_run_properties(old, false)?;
    let mut old_style = parse_run_properties(old)?;
    complex_script::retain_complex_script_axes(&mut old_style, run);
    Ok(Some((markup, old_style)))
}

fn payload_piece(text: &str, style: &CharacterStyle) -> RevisionPayload {
    let runs = if text.is_empty() || *style == CharacterStyle::default() {
        Vec::new()
    } else {
        vec![StyleRun {
            start: 0,
            end: text.len(),
            style: style.clone(),
        }]
    };
    RevisionPayload {
        text: text.to_owned(),
        runs,
    }
}

fn append_payload(target: &mut RevisionPayload, piece: RevisionPayload) {
    let offset = target.text.len();
    target.runs.extend(piece.runs.into_iter().map(|mut run| {
        run.start += offset;
        run.end += offset;
        run
    }));
    target.text.push_str(&piece.text);
}

fn append_local_revision(
    revisions: &mut Vec<LocalRevision>,
    markup: &RevisionMarkup,
    start: usize,
    end: usize,
    text: &str,
    before_style: Option<&CharacterStyle>,
    after_style: Option<&CharacterStyle>,
) -> Result<(), String> {
    if text.is_empty() {
        return Err("DOCX tracked change has no supported text".into());
    }
    let before = before_style.map(|style| payload_piece(text, style));
    let after = after_style.map(|style| payload_piece(text, style));
    let boundary_kind = match markup.kind {
        // A formatting revision is not a boundary in the text stream.
        RevisionKind::Formatting => RevisionBoundaryKind::Unknown,
        _ if text.contains('\u{b}') => RevisionBoundaryKind::SoftBreak,
        _ => RevisionBoundaryKind::Text,
    };
    if let Some(existing) = revisions
        .iter_mut()
        .find(|revision| revision.id == markup.id)
    {
        if existing.kind != markup.kind || existing.author != markup.author {
            return Err("DOCX revision ID has conflicting kind or author".into());
        }
        let contiguous = match markup.kind {
            RevisionKind::Deletion => existing.start == start && existing.end == end,
            RevisionKind::Insertion | RevisionKind::Formatting => existing.end == start,
        };
        if !contiguous {
            return Err("DOCX revision ID describes disjoint text ranges".into());
        }
        match (&mut existing.before, before) {
            (Some(target), Some(piece)) => append_payload(target, piece),
            (None, None) => {}
            _ => return Err("DOCX revision payload is inconsistent".into()),
        }
        match (&mut existing.after, after) {
            (Some(target), Some(piece)) => append_payload(target, piece),
            (None, None) => {}
            _ => return Err("DOCX revision payload is inconsistent".into()),
        }
        if existing.boundary_kind != RevisionBoundaryKind::ParagraphMark {
            existing.boundary_kind = if existing.boundary_kind == RevisionBoundaryKind::SoftBreak
                && boundary_kind == RevisionBoundaryKind::SoftBreak
            {
                RevisionBoundaryKind::SoftBreak
            } else if existing.boundary_kind == RevisionBoundaryKind::SoftBreak
                || boundary_kind == RevisionBoundaryKind::SoftBreak
            {
                RevisionBoundaryKind::Mixed
            } else {
                RevisionBoundaryKind::Text
            };
        }
        if markup.kind != RevisionKind::Deletion {
            existing.end = end;
        }
        return Ok(());
    }
    revisions.push(LocalRevision {
        id: markup.id,
        author: markup.author.clone(),
        kind: markup.kind,
        boundary_kind,
        start,
        end,
        before,
        after,
    });
    Ok(())
}

/// The accumulated outputs of `parse_paragraph_runs`.
struct ParagraphRunOutput<'a> {
    text: &'a mut String,
    runs: &'a mut Vec<StyleRun>,
    footnotes: &'a mut Vec<LocalFootnoteReference>,
    revisions: &'a mut Vec<LocalRevision>,
    hyperlinks: &'a mut Vec<crate::hyperlinks::HyperlinkSpan>,
}

fn parse_paragraph_runs(
    paragraph_xml: &str,
    root_tag: &str,
    kind: &str,
    block_id: u64,
    rels: &std::collections::BTreeMap<String, String>,
    output: ParagraphRunOutput<'_>,
) -> Result<(), String> {
    let ParagraphRunOutput {
        text,
        runs,
        footnotes,
        revisions,
        hyperlinks,
    } = output;
    let wrapped = format!("{root_tag}<w:body>{paragraph_xml}</w:body></w:document>");
    let document = roxmltree::Document::parse(&wrapped)
        .map_err(|error| format!("invalid DOCX paragraph XML: {error}"))?;
    let paragraph = document
        .root_element()
        .descendants()
        .find(|node| node.has_tag_name((W_NS, "p")))
        .ok_or_else(|| "DOCX paragraph element is missing".to_string())?;
    let mut revision_runs = Vec::new();
    collect_revision_runs(paragraph, None, None, &mut revision_runs)?;
    let prefix_len = root_tag.len() + "<w:body>".len();
    for (run, context, hyperlink_context) in revision_runs {
        let range = run.range();
        let start = range
            .start
            .checked_sub(prefix_len)
            .ok_or_else(|| "invalid DOCX run location".to_string())?;
        let end = range
            .end
            .checked_sub(prefix_len)
            .ok_or_else(|| "invalid DOCX run location".to_string())?;
        let run_xml = paragraph_xml
            .get(start..end)
            .ok_or_else(|| "invalid DOCX run boundary".to_string())?;
        let mut current_style = parse_run_style(run)?;
        run_style::normalize(&mut current_style, kind);
        let format_revision = parse_run_format_revision(run)?;
        if run_xml.contains("<w:delText")
            && context
                .as_ref()
                .is_none_or(|markup| markup.kind != RevisionKind::Deletion)
        {
            return Err("DOCX delText appears outside a deletion revision".into());
        }
        let (run_text, references) = run_content::parse_run_content(run_xml)?;
        if !references.is_empty() && (context.is_some() || format_revision.is_some()) {
            return Err("tracked DOCX footnote references are not supported".into());
        }
        if let Some(markup) = context
            .as_ref()
            .filter(|markup| markup.kind == RevisionKind::Deletion)
        {
            if format_revision.is_some() {
                return Err("formatting changes inside DOCX deletions are unsupported".into());
            }
            let offset = text.len();
            append_local_revision(
                revisions,
                markup,
                offset,
                offset,
                &run_text,
                Some(&current_style),
                None,
            )?;
            continue;
        }
        let start = text.len();
        footnotes.extend(
            references
                .into_iter()
                .map(|reference| LocalFootnoteReference {
                    ooxml_id: reference.ooxml_id,
                    offset: start + reference.offset,
                }),
        );
        text.push_str(&run_text);
        let end = text.len();
        if end > start {
            if let Some(local) = hyperlink_context.as_ref() {
                if let Some(span) = local.resolve(block_id, start..end, rels) {
                    hyperlink::push_span(hyperlinks, span);
                }
            }
        }
        if end > start && current_style != CharacterStyle::default() {
            runs.push(StyleRun {
                start,
                end,
                style: current_style.clone(),
            });
        }
        if let Some(markup) = context.as_ref() {
            append_local_revision(
                revisions,
                markup,
                start,
                end,
                &run_text,
                None,
                Some(&current_style),
            )?;
        }
        if let Some((markup, old_style)) = format_revision {
            append_local_revision(
                revisions,
                &markup,
                start,
                end,
                &run_text,
                Some(&old_style),
                Some(&current_style),
            )?;
        }
    }
    Ok(())
}

fn local_revision_records(
    block_id: u64,
    text: &str,
    revisions: Vec<LocalRevision>,
) -> Result<Vec<RevisionRecord>, String> {
    revisions
        .into_iter()
        .map(|revision| {
            let prefix = text
                .get(..revision.start)
                .ok_or_else(|| "DOCX revision anchor is outside its paragraph".to_string())?;
            Ok(RevisionRecord {
                id: revision.id,
                author: revision.author,
                anchor: RevisionAnchor {
                    block_id,
                    start: revision.start,
                    end: revision.end,
                    end_block_id: None,
                    prefix_sha256: crate::zip::sha256(prefix.as_bytes()),
                },
                kind: revision.kind,
                boundary_kind: revision.boundary_kind,
                before: revision.before,
                after: revision.after,
            })
        })
        .collect()
}

struct ParagraphOutput<'a> {
    footnotes: &'a mut Vec<LocalFootnoteReference>,
    revisions: &'a mut Vec<RevisionRecord>,
    paragraph_formats: &'a mut Vec<LocalParagraphFormatChange>,
    comment_anchors: &'a mut Vec<super::comments_import::CommentAnchor>,
    hyperlinks: &'a mut Vec<crate::hyperlinks::HyperlinkSpan>,
    /// Whether a paragraph holding a picture or chart becomes that object.
    /// The text pass over an object paragraph turns this off, and keeps the
    /// archive so numbering still resolves.
    extract_objects: bool,
}

/// Parses a single `<w:p>...</w:p>` block.
fn parse_paragraph(
    xml: &str,
    start: usize,
    id: u64,
    archive: Option<&PackageArchive>,
    hyperlink_rels: &std::collections::BTreeMap<String, String>,
    root_tag: &str,
    output: ParagraphOutput<'_>,
) -> Result<Option<(Option<RichBlock>, usize)>, String> {
    let ParagraphOutput {
        footnotes,
        revisions,
        paragraph_formats,
        comment_anchors,
        hyperlinks,
        extract_objects,
    } = output;
    let Some(tag_open_end) = namespace::scan_tag_end(xml, start) else {
        return Ok(None);
    };
    let tag_open_end = tag_open_end + 1;
    let tag_str = &xml[start..tag_open_end];
    if tag_str.ends_with("/>") {
        return Ok(Some((None, tag_open_end)));
    }

    let Some(paragraph_end) = matching_paragraph_end(xml, start) else {
        return Ok(None);
    };
    let p_xml = &xml[start..paragraph_end];
    let next_cursor = paragraph_end;
    let has_revision_markup = [
        "<w:ins",
        "<w:del",
        "<w:rPrChange",
        "<w:pPrChange",
        "<w:moveFrom",
        "<w:moveTo",
    ]
    .iter()
    .any(|tag| p_xml.contains(tag));
    let paragraph_properties =
        super::paragraph_style_import::extract_paragraph_properties(p_xml, root_tag)?;
    let paragraph_style = super::paragraph_style_import::paragraph_style_from_docx(
        &paragraph_properties.current_xml,
    )?;
    let local_comment_anchors = super::comments_import::paragraph_anchors(p_xml, root_tag, id)?;

    // A picture: `<a:blip r:embed>` in a drawing, bytes from the package.
    if let Some(archive) = archive.filter(|_| extract_objects) {
        if let Some(mut block) = parse_picture(p_xml, id, archive) {
            block.style = paragraph_style.clone();
            if !local_comment_anchors.is_empty() {
                return Err("DOCX comments anchored to pictures are not supported".into());
            }
            if has_revision_markup {
                return Err("tracked changes to DOCX pictures are unsupported".into());
            }
            if find_tag_start(p_xml, "w:footnoteReference").is_some() {
                return Err("DOCX footnote reference on a picture paragraph is unsupported".into());
            }
            return Ok(Some((Some(block), next_cursor)));
        }
    }

    // Check for DrawingML chart in <w:drawing>
    if let Some(archive) = archive.filter(|_| extract_objects) {
        if let Some(drawing_pos) = p_xml.find("<w:drawing") {
            let drawing_xml = &p_xml[drawing_pos..];
            if drawing_xml.contains("<c:chart") {
                if !local_comment_anchors.is_empty() {
                    return Err("DOCX comments anchored to charts are not supported".into());
                }
                if has_revision_markup {
                    return Err("tracked changes to DOCX charts are unsupported".into());
                }
                if let Some(rid) = extract_attribute_value(drawing_xml, "r:id") {
                    let rels_xml = archive
                        .get("word/_rels/document.xml.rels")
                        .map(|b| String::from_utf8_lossy(b).to_string())
                        .unwrap_or_default();
                    let rels = parse_rels(&rels_xml);
                    if let Some(target) = rels.get(&rid) {
                        let chart_path = super::part_path::resolve_relationship_target(target);
                        if let Some(chart_bytes) =
                            chart_path.ok().and_then(|path| archive.get(path.as_str()))
                        {
                            if let Ok(chart_xml) = std::str::from_utf8(chart_bytes) {
                                if let Ok(chart) = loom_objects::chart_ooxml::c_chart_xml_to_chart(
                                    chart_xml,
                                    format!("chart-{id}"),
                                ) {
                                    if let Ok(json) = chart.to_json() {
                                        let text = crate::images::picture_text(id as u32);
                                        let mut block = RichBlock::chart_block(id, &text, json);
                                        block.style = paragraph_style.clone();
                                        if find_tag_start(p_xml, "w:footnoteReference").is_some() {
                                            return Err("DOCX footnote reference on a chart paragraph is unsupported".into());
                                        }
                                        return Ok(Some((Some(block), next_cursor)));
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    // The live paragraph properties exclude the nested previous pPr in pPrChange.
    let mut kind = super::paragraph_style_import::paragraph_kind_from_docx(
        &paragraph_properties.current_xml,
        archive,
        false,
    )?;
    let mut paragraph_style = paragraph_style;
    // Read the live properties only: `w:pPrChange` and textboxes carry old or
    // unrelated levels.
    let direct_ilvl = num_pr_level(&paragraph_properties.current_xml)
        .map(|value| crate::list_levels::parse_list_level(&value));
    let direct_num_id = paragraph_properties
        .current_xml
        .find("<w:numPr")
        .and_then(|num_start| {
            let num_end = paragraph_properties.current_xml[num_start..]
                .find("</w:numPr>")
                .unwrap_or(paragraph_properties.current_xml.len() - num_start);
            let num_snippet = &paragraph_properties.current_xml[num_start..num_start + num_end];
            let num_id_pos = num_snippet.find("<w:numId")?;
            extract_attribute_value(&num_snippet[num_id_pos..], "w:val")
        });
    let paragraph_style_id =
        paragraph_properties
            .current_xml
            .find("<w:pStyle")
            .and_then(|pstyle_pos| {
                extract_attribute_value(&paragraph_properties.current_xml[pstyle_pos..], "w:val")
            });
    // Builtin level styles (ListBullet2, "List Bullet 2", ...) carry their
    // nesting in the suffix; a direct ilvl of 0 against their single-level
    // numId would flatten it, so a positive suffix level wins over 0.
    let style_list_level = paragraph_style_id
        .as_deref()
        .and_then(super::numbering::list_level_from_style_id);
    let resolved_num_pr = match direct_num_id.as_deref() {
        Some("0") => {
            if crate::list_levels::is_list_kind(&kind) {
                kind = "paragraph".to_string();
            }
            paragraph_style.list_marker = loom_text::ListMarkerStyle::Default;
            paragraph_style.list_level = 0;
            None
        }
        // An explicit direct ilvl wins, including 0, unless a producer
        // encoding applies: every level of the abstract shares one format
        // and the style suffix carries the nesting (direct ilvl is then
        // 0 at every nesting level).
        Some(num_id) => Some((
            num_id.to_string(),
            match direct_ilvl {
                Some(0)
                    if style_list_level.is_some()
                        && super::numbering::abstract_suffix_safe(archive, num_id) =>
                {
                    style_list_level.unwrap_or(0)
                }
                Some(ilvl) => ilvl,
                None => style_list_level.unwrap_or(0),
            },
        )),
        None => paragraph_style_id
            .as_deref()
            .and_then(|style_id| {
                archive.and_then(|arch| super::numbering::resolve_style_num_pr(arch, style_id))
            })
            .map(|(num_id, style_ilvl)| (num_id, direct_ilvl.unwrap_or(style_ilvl))),
    };
    let num_pr_resolved = resolved_num_pr.is_some();
    if let Some((num_id_val, ilvl)) = resolved_num_pr {
        if let Some((resolved_kind, marker)) =
            super::numbering::resolve_num_id_list_style(archive, &num_id_val, ilvl)
        {
            kind = resolved_kind.to_string();
            paragraph_style.list_marker = marker;
            paragraph_style.list_level = ilvl.min(crate::list_levels::MAX_LIST_LEVEL);
        }
    }

    // A list item's nesting is the numbering level Word stores as `w:ilvl`;
    // a style-suffix level already resolved above is never flattened back
    // to a direct ilvl of 0.
    if crate::list_levels::is_list_kind(&kind) {
        if let Some(ilvl) = direct_ilvl.filter(|ilvl| *ilvl > 0) {
            paragraph_style.list_level = ilvl;
        } else if paragraph_style.list_level == 0 && direct_ilvl.is_none() && !num_pr_resolved {
            // No explicit level anywhere: the style suffix may carry the
            // nesting. A resolved style numPr already decided the level.
            if let Some(ilvl) = style_list_level {
                paragraph_style.list_level = ilvl;
            }
        }
    }

    let mut text = String::new();
    let mut runs = Vec::new();
    let mut local_revisions = Vec::new();
    parse_paragraph_runs(
        p_xml,
        root_tag,
        &kind,
        id,
        hyperlink_rels,
        ParagraphRunOutput {
            text: &mut text,
            runs: &mut runs,
            footnotes,
            revisions: &mut local_revisions,
            hyperlinks,
        },
    )?;
    table::append_paragraph_mark_revisions(root_tag, p_xml, &text, &mut local_revisions)?;

    let local_paragraph_format =
        super::paragraph_style_import::parse_tracked_paragraph_format_change(
            &paragraph_properties,
            root_tag,
            archive,
            &kind,
            &paragraph_style,
        )?;
    if local_paragraph_format.as_ref().is_some_and(|change| {
        local_revisions
            .iter()
            .any(|revision| revision.id == change.id)
    }) {
        return Err("DOCX paragraph-format revision ID collides with an inline revision".into());
    }

    if text.trim().is_empty()
        && footnotes.is_empty()
        && local_revisions.is_empty()
        && local_paragraph_format.is_none()
        && local_comment_anchors.is_empty()
    {
        return Ok(Some((None, next_cursor)));
    }
    if local_comment_anchors
        .iter()
        .any(|anchor| anchor.end > text.len())
    {
        return Err("DOCX comment range exceeds its paragraph text".into());
    }
    comment_anchors.extend(local_comment_anchors);

    let mut block = RichBlock::new(id, &kind, &text);
    block.style = paragraph_style;
    block.runs = runs;
    revisions.extend(local_revision_records(id, &text, local_revisions)?);
    if let Some(change) = local_paragraph_format {
        paragraph_formats.push(change);
    }
    Ok(Some((Some(block), next_cursor)))
}

fn paragraph_text_runs(block: &RichBlock) -> Vec<TextRun> {
    let text = block.text.as_str();
    let mut out = Vec::with_capacity(block.runs.len() * 2 + 1);
    let mut cursor = 0;
    for run in &block.runs {
        let start = run.start.max(cursor).min(text.len());
        let end = run.end.min(text.len());
        if start > cursor {
            out.push(TextRun::plain(&text[cursor..start]));
        }
        if end > start {
            let style = &run.style;
            let mut piece = TextRun::plain(&text[start..end]);
            piece.bold = style.weight.numeric() >= FontWeight::Bold.numeric();
            piece.italic = style.italic;
            piece.underline = style.underline;
            piece.strikethrough = style.strikethrough;
            piece.superscript = style.superscript;
            piece.subscript = style.subscript;
            piece.font_size_pt = style.has_own_size().then_some(style.font_size);
            piece.font_family = (!style.font_family.is_empty()).then(|| style.font_family.clone());
            piece.color = style.color.clone();
            piece.cs_font_family = style.cs_font_family.clone();
            piece.cs_bold = style.cs_bold;
            piece.cs_italic = style.cs_italic;
            piece.cs_font_size = style.cs_font_size;
            out.push(piece);
            cursor = end;
        }
    }
    if cursor < text.len() {
        out.push(TextRun::plain(&text[cursor..]));
    }
    out
}

fn trim_text_runs(runs: Vec<TextRun>) -> Vec<TextRun> {
    let text: String = runs.iter().map(|run| run.text.as_str()).collect();
    let start = text.len() - text.trim_start().len();
    let end = text.trim_end().len();
    if start >= end {
        return Vec::new();
    }

    let mut out = Vec::with_capacity(runs.len());
    let mut offset = 0;
    for run in runs {
        let run_start = offset;
        let run_end = run_start + run.text.len();
        offset = run_end;
        let from = start.saturating_sub(run_start).min(run.text.len());
        let to = end.saturating_sub(run_start).min(run.text.len());
        if from < to {
            let mut piece = run;
            piece.text = piece.text[from..to].to_owned();
            out.push(piece);
        }
    }
    out
}

pub(super) fn extract_attribute_value(tag_snippet: &str, attr_name: &str) -> Option<String> {
    attribute_value(tag_snippet, attr_name)
}

fn extract_core_title(xml: &str) -> Option<String> {
    let start_tag = "<dc:title";
    let start_idx = xml.find(start_tag)?;
    let after_start = start_idx + start_tag.len();
    let tag_close = xml[after_start..].find('>')?;
    let content_start = after_start + tag_close + 1;
    let end_idx = xml[content_start..].find("</dc:title>")?;
    let raw = &xml[content_start..content_start + end_idx];
    let title = xml_unescape(raw).trim().to_string();
    if title.is_empty() {
        None
    } else {
        Some(title)
    }
}

fn parse_rels(rels_xml: &str) -> std::collections::BTreeMap<String, String> {
    let mut map = std::collections::BTreeMap::new();
    let mut offset = 0;
    while let Some((rel_pos, tag_str)) =
        property_tag_with_start(&rels_xml[offset..], "Relationship")
    {
        if let (Some(id), Some(target)) = (
            extract_attribute_value(tag_str, "Id"),
            extract_attribute_value(tag_str, "Target"),
        ) {
            map.insert(id, target);
        }
        offset += rel_pos + tag_str.len();
    }
    map
}

pub(super) fn resolve_num_id_list_kind(
    archive: Option<&PackageArchive>,
    num_id: &str,
) -> Option<&'static str> {
    super::numbering::resolve_num_id_list_style(archive, num_id, 0).map(|(kind, _)| kind)
}
