//! Deck-level reading: slide order and backgrounds.

use loom_package::zip::PackageArchive;

use crate::pptx_import::{extract_attr, find_tag_start, first_srgb, parse_rels_typed};
use crate::pptx_layout::normalize_pptx_prefixes;

/// Puts the slides in `<p:sldIdLst>` order and drops the parts it omits. A
/// deck without a readable list keeps part-number order.
pub(crate) fn order_by_presentation(archive: &PackageArchive, parts: &mut Vec<(u64, String)>) {
    let text = |path: &str| {
        archive
            .get(path)
            .map(|bytes| String::from_utf8_lossy(bytes).into_owned())
    };
    let (Some(presentation), Some(rels)) = (
        text("ppt/presentation.xml"),
        text("ppt/_rels/presentation.xml.rels"),
    ) else {
        return;
    };
    let presentation = normalize_pptx_prefixes(&presentation);
    let rels = parse_rels_typed(&rels, "ppt");
    let mut ordered = Vec::new();
    let mut cursor = 0usize;
    while let Some(rel) = find_tag_start(&presentation[cursor..], "p:sldId") {
        let start = cursor + rel;
        let Some(end) = presentation[start..].find('>') else {
            break;
        };
        cursor = start + end + 1;
        let target =
            extract_attr(&presentation[start..cursor], "r:id").and_then(|id| rels.get(&id));
        if let Some((target, _)) = target {
            if let Some(part) = parts.iter().find(|(_, path)| path == target) {
                ordered.push(part.clone());
            }
        }
    }
    if !ordered.is_empty() {
        *parts = ordered;
    }
}

/// A solid `<p:bg>` colour, as `#rrggbb`.
pub(crate) fn slide_background(slide_xml: &str) -> Option<String> {
    let start = slide_xml.find("<p:bgPr")?;
    let block = &slide_xml[start..start + slide_xml[start..].find("</p:bgPr>")?];
    let fill = &block[block.find("<a:solidFill>")?..];
    first_srgb(fill).map(|color| color.to_ascii_lowercase())
}
