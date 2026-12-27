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
            // A list naming one slide many times must not multiply the deck.
            if let Some(part) = parts.iter().find(|(_, path)| path == target) {
                if !ordered.contains(part) {
                    ordered.push(part.clone());
                }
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
    let from_fill = &block[block.find("<a:solidFill>")?..];
    // Only the fill's own element: a colour in a later effect is not the background.
    let fill = &from_fill[..from_fill.find("</a:solidFill>")?];
    first_srgb(fill).map(|color| color.to_ascii_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_slide_listed_twice_is_imported_once() {
        let rels = br#"<Relationships><Relationship Id="rId1" Type="slide" Target="slides/slide1.xml"/></Relationships>"#;
        let mut archive = PackageArchive::new();
        let list = br#"<p:sldId r:id="rId1"/><p:sldId r:id="rId1"/>"#;
        archive
            .add("ppt/presentation.xml", list.to_vec())
            .expect("presentation");
        archive
            .add("ppt/_rels/presentation.xml.rels", rels.to_vec())
            .expect("rels");
        let mut parts = vec![(1, "ppt/slides/slide1.xml".to_string())];
        order_by_presentation(&archive, &mut parts);
        assert_eq!(parts.len(), 1);
    }

    #[test]
    fn a_background_colour_comes_only_from_its_own_fill() {
        let slide =
            "<p:sld><p:cSld><p:bg><p:bgPr><a:solidFill><a:schemeClr val=\"bg1\"/></a:solidFill>\
            <a:effectLst><a:outerShdw><a:srgbClr val=\"000000\"/></a:outerShdw></a:effectLst>\
            </p:bgPr></p:bg></p:cSld></p:sld>";
        assert_eq!(slide_background(slide), None);
    }

    #[test]
    fn a_background_colour_in_its_own_fill_is_read() {
        let slide =
            "<p:sld><p:cSld><p:bg><p:bgPr><a:solidFill><a:srgbClr val=\"102030\"/></a:solidFill>\
            <a:effectLst><a:outerShdw><a:srgbClr val=\"000000\"/></a:outerShdw></a:effectLst>\
            </p:bgPr></p:bg></p:cSld></p:sld>";
        assert_eq!(slide_background(slide).as_deref(), Some("#102030"));
    }
}
