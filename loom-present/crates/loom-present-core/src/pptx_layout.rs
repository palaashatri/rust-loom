//! Slide-layout placeholder geometry for the `.pptx` importer.
//!
//! A slide placeholder without geometry of its own inherits its box from
//! the slide layout, falling back to the slide master (as PowerPoint
//! does). Extracted from `pptx_import` verbatim; the small XML helpers it
//! depends on stay there and are shared within the crate.

use std::borrow::Cow;
use std::collections::BTreeMap;

use loom_package::zip::PackageArchive;

use crate::pptx_import::{extract_attr, find_tag_start, parse_rels_typed, parse_xfrm_if_present};
use crate::{ElementType, TextAlign};

/// The namespace URIs the string scanners below match on, with the
/// conventional prefix each is rewritten to.
const CANONICAL_PREFIXES: [(&str, &str); 3] = [
    (
        "http://schemas.openxmlformats.org/presentationml/2006/main",
        "p",
    ),
    ("http://schemas.openxmlformats.org/drawingml/2006/main", "a"),
    (
        "http://schemas.openxmlformats.org/officeDocument/2006/relationships",
        "r",
    ),
];

/// Rewrites non-canonical prefixes bound to the presentationml, drawingml or
/// relationships namespace URIs to the conventional `p:`/`a:`/`r:` prefixes,
/// so a producer that renamed its prefixes (the XML infoset is unchanged)
/// imports identically to one using the conventional spelling. Declarations
/// are read from `xmlns:pre="URI"` attributes anywhere in the part; the
/// rewrite covers element names and the `r:id`/`r:embed`/`r:link` attributes.
/// A part using only canonical prefixes (or none we recognise) is returned
/// unchanged. Prefixes are assumed declared consistently, as producers do.
pub(crate) fn normalize_pptx_prefixes(xml: &str) -> Cow<'_, str> {
    let mut renames: Vec<(String, &'static str)> = Vec::new();
    let mut cursor = 0usize;
    while let Some(rel) = xml[cursor..].find("xmlns:") {
        let after = cursor + rel + "xmlns:".len();
        let Some(eq_rel) = xml[after..].find('=') else {
            break;
        };
        let prefix = &xml[after..after + eq_rel];
        let quote_at = after + eq_rel + 1;
        let Some(&quote) = xml.as_bytes().get(quote_at) else {
            break;
        };
        if quote != b'"' && quote != b'\'' {
            cursor = quote_at;
            continue;
        }
        let Some(end_rel) = xml[quote_at + 1..].find(quote as char) else {
            break;
        };
        let uri = &xml[quote_at + 1..quote_at + 1 + end_rel];
        if let Some((_, canonical)) = CANONICAL_PREFIXES.iter().find(|(u, _)| *u == uri) {
            if prefix != *canonical && !renames.iter().any(|(seen, _)| seen.as_str() == prefix) {
                renames.push((prefix.to_string(), canonical));
            }
        }
        cursor = quote_at + 1 + end_rel + 1;
    }
    if renames.is_empty() {
        return Cow::Borrowed(xml);
    }
    let mut out = xml.to_string();
    for (prefix, canonical) in &renames {
        out = out.replace(&format!("<{prefix}:"), &format!("<{canonical}:"));
        out = out.replace(&format!("</{prefix}:"), &format!("</{canonical}:"));
        for attr in ["id", "embed", "link"] {
            for ws in [' ', '\t', '\n', '\r'] {
                out = out.replace(
                    &format!("{ws}{prefix}:{attr}="),
                    &format!("{ws}{canonical}:{attr}="),
                );
            }
        }
        out = out.replace(&format!("xmlns:{prefix}="), &format!("xmlns:{canonical}="));
    }
    Cow::Owned(out)
}

/// Unescapes XML entities, including decimal and hexadecimal character
/// references (`&#71;` and `&#x47;`), which are legal in typeface names and
/// slide text. Decoding is a single left-to-right pass, so `&amp;#71;`
/// decodes to the literal `&#71;`, never double-decoded.
pub(crate) fn xml_unescape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut rest = value;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let tail = &rest[amp..];
        let Some(end) = tail.find(';') else {
            out.push('&');
            rest = &tail[1..];
            continue;
        };
        let entity = &tail[1..end];
        let decoded = match entity {
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            "amp" => Some('&'),
            _ if entity.starts_with("#x") || entity.starts_with("#X") => {
                u32::from_str_radix(&entity[2..], 16)
                    .ok()
                    .and_then(char::from_u32)
            }
            _ if entity.starts_with('#') => {
                entity[1..].parse::<u32>().ok().and_then(char::from_u32)
            }
            _ => None,
        };
        match decoded {
            Some(ch) => {
                out.push(ch);
                rest = &tail[end + 1..];
            }
            None => {
                out.push('&');
                rest = &tail[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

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
    let part_xml = normalize_pptx_prefixes(part_xml);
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

/// Layout paragraph alignments cache, keyed first by layout path, then placeholder.
pub(crate) type LayoutAlignmentCache = BTreeMap<String, BTreeMap<PlaceholderKey, TextAlign>>;

fn align_from_value(value: &str) -> Option<TextAlign> {
    match value {
        "l" => Some(TextAlign::Left),
        "ctr" => Some(TextAlign::Center),
        "r" => Some(TextAlign::Right),
        _ => None,
    }
}

/// The first `algn` set in `xml` (a list style's earliest level that sets one).
fn first_algn(xml: &str) -> Option<TextAlign> {
    let mut cursor = 0usize;
    while let Some(rel) = xml[cursor..].find("algn=\"") {
        let start = cursor + rel + "algn=\"".len();
        let end_rel = xml[start..].find('"')?;
        if let Some(align) = align_from_value(&xml[start..start + end_rel]) {
            return Some(align);
        }
        cursor = start + end_rel + 1;
    }
    None
}

/// A layout placeholder's paragraph alignment: its list style's first `algn`,
/// or its first paragraph's `<a:pPr algn>`. Slide placeholders commonly set
/// no alignment of their own and inherit this (a title slide's subtitle is
/// centred by its layout, #137).
fn placeholder_alignment(sp_xml: &str) -> Option<TextAlign> {
    if let Some(pos) = find_tag_start(sp_xml, "a:lstStyle") {
        let end = sp_xml[pos..]
            .find("</a:lstStyle>")
            .map_or(sp_xml.len(), |e| pos + e);
        if let Some(align) = first_algn(&sp_xml[pos..end]) {
            return Some(align);
        }
    }
    let pos = find_tag_start(sp_xml, "a:pPr")?;
    let tag_end = sp_xml[pos..].find('>').map_or(sp_xml.len(), |e| pos + e);
    extract_attr(&sp_xml[pos..tag_end], "algn").and_then(|v| align_from_value(&v))
}

/// Placeholder alignments keyed by (type, idx), from a layout or master part.
fn parse_placeholder_alignments(part_xml: &str) -> BTreeMap<PlaceholderKey, TextAlign> {
    let part_xml = normalize_pptx_prefixes(part_xml);
    let mut alignments = BTreeMap::new();
    let mut cursor = 0usize;
    while let Some(rel) = find_tag_start(&part_xml[cursor..], "p:sp") {
        let start = cursor + rel;
        let Some(close) = part_xml[start..].find("</p:sp>") else {
            break;
        };
        let sp_xml = &part_xml[start..start + close + "</p:sp>".len()];
        cursor = start + close + "</p:sp>".len();
        if let (Some(key), Some(align)) = (placeholder_key(sp_xml), placeholder_alignment(sp_xml)) {
            alignments.insert(key, align);
        }
    }
    alignments
}

/// Layout placeholder alignments for a slide, falling back to the master the
/// layout points at, mirroring [`layout_placeholder_geometry`].
pub(crate) fn layout_placeholder_alignments(
    archive: &PackageArchive,
    slide_rels: &BTreeMap<String, (String, String)>,
    cache: &mut LayoutAlignmentCache,
) -> BTreeMap<PlaceholderKey, TextAlign> {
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
    let mut alignments = BTreeMap::new();
    if let Some(layout_xml) = archive
        .get(&layout_path)
        .map(|bytes| String::from_utf8_lossy(bytes).into_owned())
    {
        alignments = parse_placeholder_alignments(&layout_xml);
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
            for (key, value) in parse_placeholder_alignments(&master_path) {
                alignments.entry(key).or_insert(value);
            }
        }
    }
    cache.insert(layout_path, alignments.clone());
    alignments
}

/// The inherited alignment for a slide placeholder, if its layout or master
/// describes one (`ctrTitle` and `title` alias, as for boxes).
pub(crate) fn inherited_alignment(
    alignments: &BTreeMap<PlaceholderKey, TextAlign>,
    key: &PlaceholderKey,
) -> Option<TextAlign> {
    if let Some(found) = alignments.get(key) {
        return Some(*found);
    }
    let alias = match key.0.as_str() {
        "ctrTitle" => "title",
        "title" => "ctrTitle",
        other => other,
    };
    alignments.get(&(alias.to_string(), key.1)).copied()
}

#[cfg(test)]
mod normalize_tests {
    use super::{
        inherited_alignment, normalize_package_path, normalize_pptx_prefixes,
        parse_placeholder_alignments,
    };
    use crate::TextAlign;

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

    #[test]
    fn renamed_prefixes_rewrite_to_canonical_spelling() {
        let renamed = "<pml:sld xmlns:pml=\"http://schemas.openxmlformats.org/presentationml/2006/main\" \
            xmlns:dml=\"http://schemas.openxmlformats.org/drawingml/2006/main\" \
            xmlns:rel=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\">\
            <pml:sp><dml:txBody><dml:p><dml:r><dml:t>Hi</dml:t></dml:r></dml:p></dml:txBody></pml:sp>\
            <dml:blip rel:embed=\"rId2\"/></pml:sld>";
        let normalized = normalize_pptx_prefixes(renamed);
        assert!(normalized.contains("<p:sp>"), "{normalized}");
        assert!(normalized.contains("</p:sp>"), "{normalized}");
        assert!(normalized.contains("<a:t>Hi</a:t>"), "{normalized}");
        assert!(normalized.contains(" r:embed=\"rId2\""), "{normalized}");
        assert!(normalized.contains("xmlns:p="), "{normalized}");
        // Canonical spelling is untouched (borrowed, no rewrite).
        let canonical =
            "<p:sld xmlns:p=\"http://schemas.openxmlformats.org/presentationml/2006/main\"/>";
        assert!(matches!(
            normalize_pptx_prefixes(canonical),
            std::borrow::Cow::Borrowed(_)
        ));
        // Single-quoted declarations rewrite too.
        let single = "<pml:sld xmlns:pml='http://schemas.openxmlformats.org/presentationml/2006/main'><pml:sp/></pml:sld>";
        assert!(normalize_pptx_prefixes(single).contains("<p:sp/>"));
    }

    #[test]
    fn layout_placeholder_list_style_alignment_is_inherited() {
        let layout = "<pml:sldLayout xmlns:pml=\"http://schemas.openxmlformats.org/presentationml/2006/main\" \
            xmlns:dml=\"http://schemas.openxmlformats.org/drawingml/2006/main\"><pml:cSld><pml:spTree>\
            <pml:sp><pml:nvSpPr><pml:nvPr><pml:ph type=\"subTitle\" idx=\"1\"/></pml:nvPr></pml:nvSpPr>\
            <pml:txBody><dml:lstStyle><dml:lvl1pPr algn=\"ctr\"><dml:defRPr sz=\"2400\"/></dml:lvl1pPr></dml:lstStyle>\
            <dml:p><dml:r><dml:t>Subtitle</dml:t></dml:r></dml:p></dml:txBody></pml:sp>\
            </pml:spTree></pml:cSld></pml:sldLayout>";
        let alignments = parse_placeholder_alignments(layout);
        assert_eq!(
            inherited_alignment(&alignments, &("subTitle".to_string(), 1)),
            Some(TextAlign::Center)
        );
        assert_eq!(
            inherited_alignment(&alignments, &("title".to_string(), 0)),
            None
        );
    }
}
