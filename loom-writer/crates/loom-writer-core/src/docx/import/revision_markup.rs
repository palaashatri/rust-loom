//! Tracked-change (`w:ins`/`w:del`/property-change) markup scope checks
//! and run collection for DOCX import.
//!
//! Revision elements carry `w:id`, `w:author` and `w:date` (the
//! `CT_Revision` attribute set Word and LibreOffice write); `w:date` is
//! metadata the model does not carry, so it is accepted and dropped --
//! `inspect_docx_unsupported` discloses revision kinds that are imported
//! without a revision record. Run-level moves import as a deletion at
//! the source and an insertion at the destination, which is exactly the
//! payload pair the revision model stores. Empty table/numbering
//! revision markers (`w:ins` in `w:trPr`/`w:numPr`) accept the structure
//! they mark. Constructs that would carry document text with no model
//! home (block-level revision wrappers, moves outside a paragraph)
//! still fail closed.

use roxmltree::Node;

use super::hyperlink;
use super::namespace::MAX_XML_DEPTH;
use super::W_NS;
use crate::{RevisionKind, TrackedChanges};

#[derive(Clone)]
pub(super) struct RevisionMarkup {
    pub(super) id: u64,
    pub(super) author: String,
    pub(super) kind: RevisionKind,
}

pub(super) fn validate_revision_markup_scope(xml: &str) -> Result<(), String> {
    let document = roxmltree::Document::parse(xml)
        .map_err(|error| format!("invalid DOCX document.xml: {error}"))?;
    let body = document
        .root_element()
        .descendants()
        .find(|node| node.has_tag_name((W_NS, "body")))
        .ok_or_else(|| "docx missing <w:body>".to_string())?;

    for node in body
        .descendants()
        .filter(|node| node.is_element() && node.tag_name().namespace() == Some(W_NS))
    {
        let name = node.tag_name().name();
        let has_ancestor = |tag| {
            node.ancestors()
                .any(|ancestor| ancestor.has_tag_name((W_NS, tag)))
        };
        // Run-level moves import as deletion+insertion (see module doc);
        // their range markers are empty. Moves outside a paragraph would
        // carry whole blocks with no model home and still fail closed.
        if matches!(
            name,
            "moveFrom" | "moveTo" | "customXmlMoveFrom" | "customXmlMoveTo"
        ) {
            if has_ancestor("p") && !has_ancestor("r") {
                continue;
            }
            return Err(format!(
                "DOCX move revision element w:{name} is not supported"
            ));
        }
        if matches!(
            name,
            "moveFromRangeStart"
                | "moveFromRangeEnd"
                | "moveToRangeStart"
                | "moveToRangeEnd"
                | "customXmlMoveFromRangeStart"
                | "customXmlMoveFromRangeEnd"
                | "customXmlMoveToRangeStart"
                | "customXmlMoveToRangeEnd"
        ) {
            if has_ancestor("p") {
                continue;
            }
            return Err(format!(
                "DOCX move revision element w:{name} is not supported"
            ));
        }
        if name.starts_with("customXmlIns") || name.starts_with("customXmlDel") {
            return Err(format!("DOCX revision element w:{name} is not supported"));
        }
        // `w:cellIns`/`w:cellDel` are empty markers inside `w:tcPr`: the
        // cell imports as written and the marker is dropped (disclosed
        // by the inspector warnings).
        if matches!(name, "cellIns" | "cellDel") {
            continue;
        }
        if name == "ins" || name == "del" {
            // Empty revision markers in table-row properties (`w:trPr`)
            // and numbering properties (`w:numPr`) accept the structure
            // they mark: the row/list paragraph imports as written.
            if is_empty_structure_revision_marker(node) {
                continue;
            }
            if has_ancestor("pPr") {
                let in_paragraph_mark_properties =
                    has_ancestor("p") && has_ancestor("rPr") && !has_ancestor("r");
                if !in_paragraph_mark_properties {
                    return Err(format!(
                        "DOCX paragraph-mark revision w:{name} is outside w:pPr/w:rPr"
                    ));
                }
                continue;
            }
            if !has_ancestor("p") || has_ancestor("r") {
                return Err(format!(
                    "block-level DOCX revision wrapper w:{name} is not supported"
                ));
            }
            continue;
        }
        if name == "pPrChange" {
            let is_paragraph_property_change = node.parent().is_some_and(|ppr| {
                ppr.has_tag_name((W_NS, "pPr"))
                    && ppr
                        .parent()
                        .is_some_and(|paragraph| paragraph.has_tag_name((W_NS, "p")))
            });
            if !is_paragraph_property_change {
                return Err("DOCX pPrChange is outside a paragraph's direct w:pPr".into());
            }
            if has_ancestor("tbl") {
                return Err(
                    "tracked paragraph formatting inside DOCX tables is unsupported".into(),
                );
            }
            continue;
        }
        if name == "rPrChange" {
            if !has_ancestor("r") || has_ancestor("pPr") {
                return Err("DOCX run-property revision is outside a supported run".into());
            }
            continue;
        }
        // Property-change revisions for section/table structure and
        // numbering (`w:sectPrChange`, `w:trPrChange`, …) plus
        // `w:cellMerge` carry previous properties, not document text:
        // the current structure imports and the revision record is
        // dropped (disclosed by the inspector warnings).
        if matches!(
            name,
            "sectPrChange"
                | "tblPrChange"
                | "tblGridChange"
                | "trPrChange"
                | "tcPrChange"
                | "numberingChange"
                | "cellMerge"
        ) {
            continue;
        }
    }
    Ok(())
}

pub(super) fn is_empty_structure_revision_marker(node: Node<'_, '_>) -> bool {
    node.tag_name().namespace() == Some(W_NS)
        && matches!(node.tag_name().name(), "ins" | "del")
        && node.parent().is_some_and(|parent| {
            parent.has_tag_name((W_NS, "trPr")) || parent.has_tag_name((W_NS, "numPr"))
        })
        && !node.children().any(|child| child.is_element())
}

pub(super) fn is_ignorable_extension_attribute(
    node: Node<'_, '_>,
    attribute: roxmltree::Attribute<'_, '_>,
) -> bool {
    let Some(attr_ns) = attribute.namespace() else {
        return false;
    };
    if attr_ns == W_NS {
        return false;
    }
    node.ancestors().any(|ancestor| {
        ancestor
            .attribute((super::super::xml::MC_NS, "Ignorable"))
            .is_some_and(|ignorable| {
                ignorable
                    .split_whitespace()
                    .any(|prefix| ancestor.lookup_namespace_uri(Some(prefix)) == Some(attr_ns))
            })
    })
}

pub(super) fn revision_markup(
    node: Node<'_, '_>,
    kind: RevisionKind,
) -> Result<RevisionMarkup, String> {
    // The revision attribute set Word/LibreOffice write is
    // `w:id`/`w:author`/`w:date`; `w:date` is accepted and dropped.
    for attribute in node.attributes() {
        let is_word_attr = attribute.namespace() == Some(W_NS)
            && matches!(attribute.name(), "id" | "author" | "date");
        if !is_word_attr && !is_ignorable_extension_attribute(node, attribute) {
            return Err(format!(
                "DOCX tracked change w:{} has an unsupported attribute",
                node.tag_name().name()
            ));
        }
    }
    let raw_id = node
        .attribute((W_NS, "id"))
        .ok_or_else(|| "DOCX tracked change is missing w:id".to_string())?;
    let id = raw_id
        .parse::<u64>()
        .map_err(|_| format!("DOCX tracked change has invalid w:id {raw_id:?}"))?;
    let author = node
        .attribute((W_NS, "author"))
        .ok_or_else(|| "DOCX tracked change is missing w:author".to_string())?
        .to_owned();
    let mut settings = TrackedChanges::default();
    settings
        .set_author(author.clone())
        .map_err(|error| format!("invalid DOCX tracked-change author: {error}"))?;
    Ok(RevisionMarkup { id, author, kind })
}

pub(super) fn collect_revision_runs<'a, 'input>(
    node: Node<'a, 'input>,
    context: Option<RevisionMarkup>,
    hyperlink_context: Option<hyperlink::LocalHyperlink>,
    runs: &mut Vec<(
        Node<'a, 'input>,
        Option<RevisionMarkup>,
        Option<hyperlink::LocalHyperlink>,
    )>,
) -> Result<(), String> {
    collect_revision_runs_at_depth(node, context, hyperlink_context, runs, 0)
}

#[allow(clippy::too_many_arguments)]
fn collect_revision_runs_at_depth<'a, 'input>(
    node: Node<'a, 'input>,
    context: Option<RevisionMarkup>,
    hyperlink_context: Option<hyperlink::LocalHyperlink>,
    runs: &mut Vec<(
        Node<'a, 'input>,
        Option<RevisionMarkup>,
        Option<hyperlink::LocalHyperlink>,
    )>,
    depth: usize,
) -> Result<(), String> {
    // Defense in depth: the part-level nesting bound already rejects
    // hostile depth before parsing, but the recursive walk stays
    // bounded on its own (issue #134).
    if depth > MAX_XML_DEPTH {
        return Err(format!(
            "DOCX paragraph nesting depth exceeds the {MAX_XML_DEPTH}-element import limit"
        ));
    }
    if node.is_element() && node.tag_name().namespace() == Some(W_NS) {
        let name = node.tag_name().name();
        if name == "r" {
            runs.push((node, context, hyperlink_context));
            return Ok(());
        }
        if name == "hyperlink" {
            let linked = hyperlink::LocalHyperlink::from_node(node);
            for child in node.children() {
                if child.is_element() {
                    collect_revision_runs_at_depth(
                        child,
                        context.clone(),
                        Some(linked.clone()),
                        runs,
                        depth + 1,
                    )?;
                }
            }
            return Ok(());
        }
        // Empty move range markers carry no runs.
        if matches!(
            name,
            "moveFromRangeStart"
                | "moveFromRangeEnd"
                | "moveToRangeStart"
                | "moveToRangeEnd"
                | "customXmlMoveFromRangeStart"
                | "customXmlMoveFromRangeEnd"
                | "customXmlMoveToRangeStart"
                | "customXmlMoveToRangeEnd"
        ) {
            return Ok(());
        }
        let revision_kind = match name {
            "ins" | "moveTo" | "customXmlMoveTo" => Some(RevisionKind::Insertion),
            "del" | "moveFrom" | "customXmlMoveFrom" => Some(RevisionKind::Deletion),
            _ => None,
        };
        if let Some(kind) = revision_kind {
            if has_paragraph_properties_ancestor(node) {
                return Ok(());
            }
            // Word writes a deletion inside an insertion when a second
            // reviewer removes text the first one inserted. That text is in
            // neither the original nor the current document, so it is left
            // out: importing it as a deletion would let Reject All add text
            // the original never had. Any other nesting still fails.
            if let Some(outer) = &context {
                if outer.kind == RevisionKind::Insertion && kind == RevisionKind::Deletion {
                    return Ok(());
                }
                return Err("nested DOCX insertion/deletion revisions are unsupported".into());
            }
            let markup = revision_markup(node, kind)?;
            let count = runs.len();
            for child in node.children() {
                collect_revision_runs_at_depth(
                    child,
                    Some(markup.clone()),
                    hyperlink_context.clone(),
                    runs,
                    depth + 1,
                )?;
            }
            // An empty wrapper tracks nothing and is skipped; one holding
            // content we cannot read still fails rather than losing it.
            let unread = node.children().any(|child| {
                child.is_element()
                    && !(kind == RevisionKind::Insertion && child.has_tag_name((W_NS, "del")))
            });
            if runs.len() == count && unread {
                return Err("DOCX tracked change has no supported text runs".into());
            }
            return Ok(());
        }
        if name == "pPrChange" {
            return Ok(());
        }
        if name == "rPrChange" && has_paragraph_properties_ancestor(node) {
            return Err("paragraph-mark formatting revisions are not supported".into());
        }
        // Other property-change elements inside paragraph properties
        // carry previous properties only; their runs (none) contribute
        // nothing and the current properties stand.
        if name.ends_with("Change")
            && name != "rPrChange"
            && has_paragraph_properties_ancestor(node)
        {
            return Ok(());
        }
        if (name.ends_with("Change") && name != "rPrChange")
            || name.starts_with("move")
            || name.starts_with("customXmlMove")
        {
            return Err(format!("DOCX revision element w:{name} is not supported"));
        }
    }
    for child in node.children() {
        if child.is_element() {
            collect_revision_runs_at_depth(
                child,
                context.clone(),
                hyperlink_context.clone(),
                runs,
                depth + 1,
            )?;
        }
    }
    Ok(())
}

pub(super) fn has_paragraph_properties_ancestor(node: Node<'_, '_>) -> bool {
    let mut parent = node.parent();
    while let Some(ancestor) = parent {
        if ancestor.has_tag_name((W_NS, "pPr")) {
            return true;
        }
        parent = ancestor.parent();
    }
    false
}
