//! Loss warnings for constructs the DOCX importer degrades instead of
//! rejecting (#103): odd/even headers, collapsed multiple sections,
//! table-cell paragraph spacing, and custom first-page headers/footers.
//! Each approximation is disclosed here so nothing is dropped silently;
//! body text always imports.

use loom_package::zip::PackageArchive;

use super::{parse_rels, W_NS};

/// Appends the degradation warnings for `archive`/`document` to `warnings`.
pub(super) fn degradation_warnings(
    archive: &PackageArchive,
    document: Option<&roxmltree::Document<'_>>,
    header_footer_parts: &[String],
    warnings: &mut Vec<String>,
) {
    // Constructs the importer now degrades instead of rejecting (issue
    // #103): each approximation is disclosed here so nothing is dropped
    // silently. Body text always imports.
    let warn_once = |needle: &str, message: &str, warnings: &mut Vec<String>| {
        if !warnings.iter().any(|warning| warning.contains(needle)) {
            warnings.push(message.to_string());
        }
    };
    let even_headers = archive
        .get("word/settings.xml")
        .and_then(|bytes| std::str::from_utf8(bytes).ok())
        .is_some_and(|settings| {
            settings.contains("<w:evenAndOddHeaders")
                && !settings.contains("evenAndOddHeaders w:val=\"0\"")
                && !settings.contains("evenAndOddHeaders w:val=\"false\"")
                && !settings.contains("evenAndOddHeaders w:val=\"off\"")
        })
        || document.as_ref().is_some_and(|doc| {
            doc.descendants().any(|node| {
                !node
                    .ancestors()
                    .any(|a| a.has_tag_name((W_NS, "sectPrChange")))
                    && (node.has_tag_name((W_NS, "headerReference"))
                        || node.has_tag_name((W_NS, "footerReference")))
                    && node.attribute((W_NS, "type")) == Some("even")
            })
        });
    if even_headers {
        warn_once(
            "odd and even",
            "Different odd and even page headers/footers are not supported; the default (odd) header/footer is used.",
            warnings,
        );
    }
    // The comments importer reads the part the relationship selects, and it
    // drops every run property, so any property inside a run's `rPr` is loss.
    let comments_xml = super::super::comments_import::related_part_text(
        archive,
        super::super::comments_import::COMMENTS_REL,
        "word/comments.xml",
    )
    .ok()
    .flatten();
    let formatted_comments = comments_xml
        .as_deref()
        .and_then(|xml| roxmltree::Document::parse(xml).ok())
        .is_some_and(|part| {
            part.descendants().any(|node| {
                matches!(
                    node.tag_name().name(),
                    "b" | "i"
                        | "u"
                        | "strike"
                        | "color"
                        | "sz"
                        | "rFonts"
                        | "vertAlign"
                        | "highlight"
                ) || (node.is_element()
                    && node.tag_name().namespace() == Some(W_NS)
                    && !is_comment_marker_style(node)
                    // `ancestors()` starts at the node itself, so skip it: the
                    // property element `rPr` is not a property inside itself.
                    && node
                        .ancestors()
                        .skip(1)
                        .any(|ancestor| ancestor.has_tag_name((W_NS, "rPr"))))
            })
        });
    if formatted_comments {
        warn_once(
            "Comment formatting",
            "Comment formatting is not supported; comment text is imported as plain text.",
            warnings,
        );
    }
    let deleted_header_text = header_footer_parts.iter().any(|path| {
        archive
            .get(path)
            .and_then(|bytes| std::str::from_utf8(bytes).ok())
            .and_then(|xml| roxmltree::Document::parse(xml).ok())
            .is_some_and(|part| {
                part.descendants().any(|node| {
                    node.has_tag_name((W_NS, "delText"))
                        || node.has_tag_name((W_NS, "delInstrText"))
                })
            })
    });
    if deleted_header_text {
        warn_once(
            "header or footer deletions",
            "Tracked deletions in headers and footers are removed from the imported header/footer text; the deleted words are not kept.",
            warnings,
        );
    }
    if let Some(doc) = document.as_ref() {
        let section_count = doc
            .descendants()
            .filter(|node| {
                node.has_tag_name((W_NS, "sectPr"))
                    && !node
                        .ancestors()
                        .any(|a| a.has_tag_name((W_NS, "sectPrChange")))
            })
            .count();
        if section_count > 1 {
            warn_once(
                "multiple sections",
                "The document has multiple sections; only the last section's page setup and headers/footers are used.",
                warnings,
            );
        }
        let table_cell_spacing = doc.descendants().any(|cell| {
            cell.has_tag_name((W_NS, "tc"))
                && cell.descendants().any(|node| {
                    node.has_tag_name((W_NS, "spacing")) || node.has_tag_name((W_NS, "ind"))
                })
        });
        if table_cell_spacing {
            warn_once(
                "table cells",
                "Paragraph spacing and indents in table cells are not supported and will be ignored; the cell text is imported.",
                warnings,
            );
        }
        let first_page_text = {
            let rels = archive
                .get("word/_rels/document.xml.rels")
                .map(|bytes| String::from_utf8_lossy(bytes).into_owned())
                .unwrap_or_default();
            let rel_map = parse_rels(&rels);
            doc.descendants().any(|node| {
                !node
                    .ancestors()
                    .any(|a| a.has_tag_name((W_NS, "sectPrChange")))
                    && (node.has_tag_name((W_NS, "headerReference"))
                        || node.has_tag_name((W_NS, "footerReference")))
                    && node.attribute((W_NS, "type")) == Some("first")
                    && node
                        .attribute((
                            "http://schemas.openxmlformats.org/officeDocument/2006/relationships",
                            "id",
                        ))
                        .and_then(|id| rel_map.get(id))
                        .and_then(|target| {
                            let path = if let Some(stripped) = target.strip_prefix('/') {
                                stripped.to_string()
                            } else {
                                format!("word/{target}")
                            };
                            archive.get(&path)
                        })
                        .and_then(|bytes| std::str::from_utf8(bytes).ok())
                        .and_then(|xml| roxmltree::Document::parse(xml).ok())
                        .is_some_and(|part| {
                            part.descendants().any(|node| {
                                node.has_tag_name((W_NS, "t"))
                                    && node.text().is_some_and(|text| !text.trim().is_empty())
                            })
                        })
            })
        };
        if first_page_text {
            warn_once(
                "first page",
                "Custom first-page headers/footers are not supported; the default header/footer is used on the first page too.",
                warnings,
            );
        }
        // Revision kinds the importer accepts without a revision record
        // (issue #133): disclosure keeps the drop visible instead of
        // silent. Moved text is recorded as a deletion at its source
        // and an insertion at its destination; table/section property
        // changes and empty table/numbering markers keep the current
        // structure and lose only their revision history.
        let dropped_revision = doc.descendants().any(|node| {
            (matches!(
                node.tag_name().name(),
                "sectPrChange"
                    | "tblPrChange"
                    | "tblGridChange"
                    | "trPrChange"
                    | "tcPrChange"
                    | "numberingChange"
                    | "cellIns"
                    | "cellDel"
                    | "cellMerge"
            ) && node.tag_name().namespace() == Some(W_NS))
                || super::revision_markup::is_empty_structure_revision_marker(node)
        });
        if dropped_revision {
            warn_once(
                "tracked-change revision history",
                "Some tracked table, section, and numbering changes are imported with their current structure; their revision history is not preserved.",
                warnings,
            );
        }
        let moved_text = doc.descendants().any(|node| {
            matches!(
                node.tag_name().name(),
                "moveFrom" | "moveTo" | "customXmlMoveFrom" | "customXmlMoveTo"
            ) && node.tag_name().namespace() == Some(W_NS)
        });
        if moved_text {
            warn_once(
                "Moved text",
                "Moved text is imported as a deletion at its original location and an insertion at its new location.",
                warnings,
            );
        }
    }
}

/// The run style Writer's export gives every comment's annotation marker. It
/// is generated, not formatting the user applied to the comment text.
fn is_comment_marker_style(node: roxmltree::Node<'_, '_>) -> bool {
    node.has_tag_name((W_NS, "rStyle")) && node.attribute((W_NS, "val")) == Some("CommentReference")
}
