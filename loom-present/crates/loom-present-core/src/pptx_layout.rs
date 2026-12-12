//! Slide-layout placeholder geometry for the `.pptx` importer.
//!
//! A slide placeholder without geometry of its own inherits its box from
//! the slide layout, falling back to the slide master (as PowerPoint
//! does). Extracted from `pptx_import` verbatim; the small XML helpers it
//! depends on stay there and are shared within the crate.

use std::collections::BTreeMap;

use loom_package::zip::PackageArchive;

use crate::pptx_import::{extract_attr, find_tag_start, parse_rels_typed, parse_xfrm_if_present};
use crate::ElementType;

/// Resolves `.` and `..` segments in a package part path, as OPC target URI
/// resolution requires before the exact archive lookup.
pub(crate) fn normalize_package_path(path: &str) -> String {
    let mut segments: Vec<&str> = Vec::new();
    for piece in path.split('/') {
        match piece {
            "" | "." => {}
            ".." => {
                segments.pop();
            }
            other => segments.push(other),
        }
    }
    segments.join("/")
}


/// Where a placeholder with no geometry of its own goes, in slide units.
pub(crate) fn placeholder_box(kind: &ElementType) -> PlaceholderBox {
    match kind {
        ElementType::Title => (60.0, 40.0, 880.0, 110.0),
        ElementType::Subtitle => (60.0, 170.0, 880.0, 80.0),
        _ => (60.0, 170.0, 880.0, 330.0),
    }
}

/// A placeholder's identity: its `type` and `idx` (`<p:ph type="body" idx="1"/>`).
pub(crate) type PlaceholderKey = (String, u32);

/// A placeholder box `(x, y, width, height)` in slide units.
pub(crate) type PlaceholderBox = (f32, f32, f32, f32);

/// Layout geometry cache, keyed first by layout path, then placeholder.
pub(crate) type LayoutGeometryCache = BTreeMap<String, BTreeMap<PlaceholderKey, PlaceholderBox>>;

/// The placeholder key a shape declares, if it is a placeholder at all.
pub(crate) fn placeholder_key(sp_xml: &str) -> Option<PlaceholderKey> {
    let pos = find_tag_start(sp_xml, "p:ph")?;
    let tag_end = sp_xml[pos..].find('>').map_or(sp_xml.len(), |e| pos + e);
    let tag = &sp_xml[pos..tag_end];
    let kind = extract_attr(tag, "type").unwrap_or_else(|| "body".to_string());
    let idx = extract_attr(tag, "idx")
        .and_then(|value| value.parse::<u32>().ok())
        .unwrap_or(0);
    Some((kind, idx))
}

/// Placeholder geometry keyed by (type, idx), from a layout or master part.
/// Only shapes that carry their own `<a:off>` describe a box.
fn parse_placeholder_geometry(part_xml: &str) -> BTreeMap<PlaceholderKey, PlaceholderBox> {
    let mut geometry = BTreeMap::new();
    let mut cursor = 0usize;
    while let Some(rel) = find_tag_start(&part_xml[cursor..], "p:sp") {
        let start = cursor + rel;
        let Some(close) = part_xml[start..].find("</p:sp>") else {
            break;
        };
        let sp_xml = &part_xml[start..start + close + "</p:sp>".len()];
        cursor = start + close + "</p:sp>".len();
        let (Some(key), Some((x, y, width, height, _))) =
            (placeholder_key(sp_xml), parse_xfrm_if_present(sp_xml))
        else {
            continue;
        };
        geometry.insert(key, (x, y, width, height));
    }
    geometry
}

/// Layout placeholder geometry for a slide, falling back to the master the
/// layout points at. Keys are (type, idx); a `ctrTitle` lookup also tries
/// `title` and vice versa, since layouts name the title box both ways.
pub(crate) fn layout_placeholder_geometry(
    archive: &PackageArchive,
    slide_rels: &BTreeMap<String, (String, String)>,
    cache: &mut LayoutGeometryCache,
) -> BTreeMap<PlaceholderKey, PlaceholderBox> {
    let Some(layout_path) = slide_rels
        .values()
        .find(|(_, kind)| kind.ends_with("/slideLayout"))
        .map(|(target, _)| target.clone())
    else {
        return BTreeMap::new();
    };
    if let Some(cached) = cache.get(&layout_path) {
        return cached.clone();
    }
    let mut geometry = BTreeMap::new();
    if let Some(layout_xml) = archive
        .get(&layout_path)
        .map(|bytes| String::from_utf8_lossy(bytes).into_owned())
    {
        geometry = parse_placeholder_geometry(&layout_xml);
        // The master supplies whatever the layout leaves undescribed.
        let layout_rels_path = format!(
            "{}/_rels/{}.rels",
            layout_path.rsplit_once('/').map_or("", |(dir, _)| dir),
            layout_path.rsplit('/').next().unwrap_or("")
        );
        if let Some(master_path) = archive
            .get(&layout_rels_path)
            .and_then(|bytes| {
                parse_rels_typed(&String::from_utf8_lossy(bytes))
                    .values()
                    .find_map(|(target, kind)| {
                        kind.ends_with("/slideMaster").then(|| target.clone())
                    })
            })
            .and_then(|path| {
                archive
                    .get(&path)
                    .map(|bytes| String::from_utf8_lossy(bytes).into_owned())
            })
        {
            for (key, value) in parse_placeholder_geometry(&master_path) {
                geometry.entry(key).or_insert(value);
            }
        }
    }
    cache.insert(layout_path, geometry.clone());
    geometry
}

/// The layout/master box for a slide placeholder, if either part describes it.
pub(crate) fn layout_box_for(
    geometry: &BTreeMap<PlaceholderKey, PlaceholderBox>,
    key: &PlaceholderKey,
) -> Option<PlaceholderBox> {
    if let Some(found) = geometry.get(key) {
        return Some(*found);
    }
    let alias = match key.0.as_str() {
        "ctrTitle" => "title",
        "title" => "ctrTitle",
        other => other,
    };
    geometry.get(&(alias.to_string(), key.1)).copied()
}

#[cfg(test)]
mod normalize_tests {
    use super::normalize_package_path;

    #[test]
    fn dot_segments_resolve_before_lookup() {
        assert_eq!(
            normalize_package_path("ppt/notesSlides/./notesSlide1.xml"),
            "ppt/notesSlides/notesSlide1.xml"
        );
        assert_eq!(
            normalize_package_path("ppt/slides/../notesSlides/./notesSlide1.xml"),
            "ppt/notesSlides/notesSlide1.xml"
        );
        assert_eq!(
            normalize_package_path("ppt/media/image1.png"),
            "ppt/media/image1.png"
        );
    }
}
