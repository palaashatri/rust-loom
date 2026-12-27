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
const CANONICAL_PREFIXES: [(&str, &str); 5] = [
    (
        "http://schemas.openxmlformats.org/presentationml/2006/main",
        "p",
    ),
    ("http://schemas.openxmlformats.org/drawingml/2006/main", "a"),
    (
        "http://schemas.openxmlformats.org/officeDocument/2006/relationships",
        "r",
    ),
    (
        "http://schemas.openxmlformats.org/drawingml/2006/chart",
        "c",
    ),
    ("http://purl.org/dc/elements/1.1/", "dc"),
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
    let renames = discover_prefix_renames(xml);
    let renamed = if renames.is_empty() {
        Cow::Borrowed(xml)
    } else {
        Cow::Owned(rewrite_pptx_prefixes(xml, &renames))
    };
    let canonical = crate::pptx_xml::canonicalize(&renamed);
    if canonical == xml {
        Cow::Borrowed(xml)
    } else {
        Cow::Owned(canonical)
    }
}

fn find_special_markup_end(xml: &str, pos: usize) -> Option<usize> {
    let rest = &xml[pos..];
    if let Some(after) = rest.strip_prefix("<!--") {
        after.find("-->").map(|e| pos + 4 + e + 3)
    } else if let Some(after) = rest.strip_prefix("<![CDATA[") {
        after.find("]]>").map(|e| pos + 9 + e + 3)
    } else if let Some(after) = rest.strip_prefix("<?") {
        after.find("?>").map(|e| pos + 2 + e + 2)
    } else if let Some(after) = rest.strip_prefix("<!") {
        after.find('>').map(|e| pos + 2 + e + 1)
    } else {
        None
    }
}

fn find_tag_close(xml: &str, start: usize) -> Option<usize> {
    let bytes = xml.as_bytes();
    let mut i = start;
    let mut quote: Option<u8> = None;
    while i < bytes.len() {
        let b = bytes[i];
        match quote {
            Some(q) if b == q => quote = None,
            Some(_) => {}
            None if b == b'"' || b == b'\'' => quote = Some(b),
            None if b == b'>' => return Some(i),
            None => {}
        }
        i += 1;
    }
    None
}

fn discover_prefix_renames(xml: &str) -> Vec<(String, &'static str)> {
    let mut renames: Vec<(String, &'static str)> = Vec::new();
    let bytes = xml.as_bytes();
    let mut i = 0usize;
    while let Some(rel) = xml[i..].find('<') {
        let pos = i + rel;
        if xml[pos..].starts_with("<!--")
            || xml[pos..].starts_with("<![CDATA[")
            || xml[pos..].starts_with("<?")
            || xml[pos..].starts_with("<!")
        {
            match find_special_markup_end(xml, pos) {
                Some(end) => {
                    i = end;
                    continue;
                }
                None => break,
            }
        }
        let Some(tag_end) = find_tag_close(xml, pos + 1) else {
            break;
        };
        if bytes.get(pos + 1) == Some(&b'/') {
            i = tag_end + 1;
            continue;
        }
        let mut cursor = pos + 1;
        while cursor < tag_end && !bytes[cursor].is_ascii_whitespace() && bytes[cursor] != b'/' {
            cursor += xml[cursor..].chars().next().map_or(1, char::len_utf8);
        }
        while cursor < tag_end {
            while cursor < tag_end && (bytes[cursor].is_ascii_whitespace() || bytes[cursor] == b'/')
            {
                cursor += xml[cursor..].chars().next().map_or(1, char::len_utf8);
            }
            if cursor >= tag_end {
                break;
            }
            let name_start = cursor;
            while cursor < tag_end
                && !bytes[cursor].is_ascii_whitespace()
                && bytes[cursor] != b'='
                && bytes[cursor] != b'/'
            {
                cursor += xml[cursor..].chars().next().map_or(1, char::len_utf8);
            }
            let attr_name = &xml[name_start..cursor];
            while cursor < tag_end && bytes[cursor].is_ascii_whitespace() {
                cursor += xml[cursor..].chars().next().map_or(1, char::len_utf8);
            }
            if cursor < tag_end && bytes[cursor] == b'=' {
                cursor += xml[cursor..].chars().next().map_or(1, char::len_utf8);
                while cursor < tag_end && bytes[cursor].is_ascii_whitespace() {
                    cursor += xml[cursor..].chars().next().map_or(1, char::len_utf8);
                }
                if cursor < tag_end && (bytes[cursor] == b'"' || bytes[cursor] == b'\'') {
                    let q = bytes[cursor];
                    let val_start = cursor + 1;
                    if let Some(rel_end) = xml[val_start..tag_end].find(q as char) {
                        let uri = &xml[val_start..val_start + rel_end];
                        if let Some(prefix) = attr_name.strip_prefix("xmlns:") {
                            if !prefix.is_empty() {
                                if let Some((_, canonical)) =
                                    CANONICAL_PREFIXES.iter().find(|(u, _)| *u == uri)
                                {
                                    if prefix != *canonical
                                        && !renames.iter().any(|(seen, _)| seen.as_str() == prefix)
                                    {
                                        renames.push((prefix.to_string(), canonical));
                                    }
                                }
                            }
                        }
                        cursor = val_start + rel_end + 1;
                        continue;
                    }
                }
            }
            cursor += xml[cursor..].chars().next().map_or(1, char::len_utf8);
        }
        i = tag_end + 1;
    }
    renames
}

fn rewrite_qname<'a>(
    qname: &'a str,
    renames: &[(String, &'static str)],
) -> Option<(&'static str, &'a str)> {
    let (prefix, local) = qname.split_once(':')?;
    let (_, canonical) = renames.iter().find(|(p, _)| p.as_str() == prefix)?;
    Some((*canonical, local))
}

fn rewrite_pptx_prefixes(xml: &str, renames: &[(String, &'static str)]) -> String {
    let mut out = String::with_capacity(xml.len());
    let bytes = xml.as_bytes();
    let mut i = 0usize;
    while let Some(rel) = xml[i..].find('<') {
        let pos = i + rel;
        out.push_str(&xml[i..pos]);
        if xml[pos..].starts_with("<!--")
            || xml[pos..].starts_with("<![CDATA[")
            || xml[pos..].starts_with("<?")
            || xml[pos..].starts_with("<!")
        {
            match find_special_markup_end(xml, pos) {
                Some(end) => {
                    out.push_str(&xml[pos..end]);
                    i = end;
                    continue;
                }
                None => {
                    out.push_str(&xml[pos..]);
                    return out;
                }
            }
        }
        let Some(tag_end) = find_tag_close(xml, pos + 1) else {
            out.push_str(&xml[pos..]);
            return out;
        };
        if bytes.get(pos + 1) == Some(&b'/') {
            out.push_str("</");
            let mut cursor = pos + 2;
            let name_start = cursor;
            while cursor < tag_end && !bytes[cursor].is_ascii_whitespace() {
                cursor += xml[cursor..].chars().next().map_or(1, char::len_utf8);
            }
            let qname = &xml[name_start..cursor];
            if let Some((canonical, local)) = rewrite_qname(qname, renames) {
                out.push_str(canonical);
                out.push(':');
                out.push_str(local);
            } else {
                out.push_str(qname);
            }
            out.push_str(&xml[cursor..=tag_end]);
            i = tag_end + 1;
            continue;
        }
        out.push('<');
        let mut cursor = pos + 1;
        let name_start = cursor;
        while cursor < tag_end && !bytes[cursor].is_ascii_whitespace() && bytes[cursor] != b'/' {
            cursor += xml[cursor..].chars().next().map_or(1, char::len_utf8);
        }
        let qname = &xml[name_start..cursor];
        if let Some((canonical, local)) = rewrite_qname(qname, renames) {
            out.push_str(canonical);
            out.push(':');
            out.push_str(local);
        } else {
            out.push_str(qname);
        }
        while cursor < tag_end {
            let ws_start = cursor;
            while cursor < tag_end && (bytes[cursor].is_ascii_whitespace() || bytes[cursor] == b'/')
            {
                cursor += xml[cursor..].chars().next().map_or(1, char::len_utf8);
            }
            out.push_str(&xml[ws_start..cursor]);
            if cursor >= tag_end {
                break;
            }
            let attr_start = cursor;
            while cursor < tag_end
                && !bytes[cursor].is_ascii_whitespace()
                && bytes[cursor] != b'='
                && bytes[cursor] != b'/'
            {
                cursor += xml[cursor..].chars().next().map_or(1, char::len_utf8);
            }
            let attr_name = &xml[attr_start..cursor];
            if let Some(prefix) = attr_name.strip_prefix("xmlns:") {
                if let Some((_, canonical)) = renames.iter().find(|(p, _)| p.as_str() == prefix) {
                    out.push_str("xmlns:");
                    out.push_str(canonical);
                } else {
                    out.push_str(attr_name);
                }
            } else if let Some((canonical, local)) = rewrite_qname(attr_name, renames) {
                out.push_str(canonical);
                out.push(':');
                out.push_str(local);
            } else {
                out.push_str(attr_name);
            }
            let eq_start = cursor;
            while cursor < tag_end && bytes[cursor].is_ascii_whitespace() {
                cursor += xml[cursor..].chars().next().map_or(1, char::len_utf8);
            }
            if cursor < tag_end && bytes[cursor] == b'=' {
                cursor += xml[cursor..].chars().next().map_or(1, char::len_utf8);
                while cursor < tag_end && bytes[cursor].is_ascii_whitespace() {
                    cursor += xml[cursor..].chars().next().map_or(1, char::len_utf8);
                }
                if cursor < tag_end && (bytes[cursor] == b'"' || bytes[cursor] == b'\'') {
                    let q = bytes[cursor];
                    let val_start = cursor + 1;
                    if let Some(rel_end) = xml[val_start..tag_end].find(q as char) {
                        let val_end = val_start + rel_end + 1;
                        out.push_str(&xml[eq_start..val_end]);
                        cursor = val_end;
                        continue;
                    }
                }
            }
            out.push_str(&xml[eq_start..cursor]);
        }
        out.push('>');
        i = tag_end + 1;
    }
    out.push_str(&xml[i..]);
    out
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
        let Some(rel) = tail.as_bytes()[1..]
            .iter()
            .position(|&b| b == b';' || b == b'&')
        else {
            out.push_str(tail);
            return out;
        };
        let end = 1 + rel;
        if tail.as_bytes()[end] == b'&' {
            out.push_str(&tail[..end]);
            rest = &tail[end..];
            continue;
        }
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
            Some(ch) => out.push(ch),
            None => out.push_str(&tail[..=end]),
        }
        rest = &tail[end + 1..];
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
                parse_rels_typed(&String::from_utf8_lossy(bytes), "ppt/slideLayouts")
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
            let layout_keys: Vec<PlaceholderKey> = geometry.keys().cloned().collect();
            for (key, value) in parse_placeholder_geometry(&master_path) {
                let shadowed = layout_keys.contains(&key)
                    || title_alias_key(&key).is_some_and(|alias| layout_keys.contains(&alias));
                if !shadowed {
                    geometry.entry(key).or_insert(value);
                }
            }
        }
    }
    cache.insert(layout_path, geometry.clone());
    geometry
}

fn title_alias_key(key: &PlaceholderKey) -> Option<PlaceholderKey> {
    let alias = match key.0.as_str() {
        "ctrTitle" => "title",
        "title" => "ctrTitle",
        _ => return None,
    };
    Some((alias.to_string(), key.1))
}

/// The layout/master box for a slide placeholder, if either part describes it.
pub(crate) fn layout_box_for(
    geometry: &BTreeMap<PlaceholderKey, PlaceholderBox>,
    key: &PlaceholderKey,
) -> Option<PlaceholderBox> {
    if let Some(found) = geometry.get(key) {
        return Some(*found);
    }
    title_alias_key(key).and_then(|alias| geometry.get(&alias).copied())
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
    if let Some(pos) = find_tag_start(sp_xml, "a:pPr") {
        let tag_end = sp_xml[pos..].find('>').map_or(sp_xml.len(), |e| pos + e);
        if let Some(align) =
            extract_attr(&sp_xml[pos..tag_end], "algn").and_then(|v| align_from_value(&v))
        {
            return Some(align);
        }
    }
    let pos = find_tag_start(sp_xml, "a:lstStyle")?;
    let tag_end = sp_xml[pos..].find('>').map_or(sp_xml.len(), |e| pos + e);
    if sp_xml[pos..=tag_end.min(sp_xml.len().saturating_sub(1))].ends_with("/>") {
        return None;
    }
    let end = sp_xml[pos..]
        .find("</a:lstStyle>")
        .map_or(sp_xml.len(), |e| pos + e);
    first_algn(&sp_xml[pos..end])
}

/// Placeholder alignments keyed by (type, idx), from a layout or master part.
fn parse_placeholder_alignments(part_xml: &str) -> BTreeMap<PlaceholderKey, TextAlign> {
    let part_xml = normalize_pptx_prefixes(part_xml);
    // A master also sets title and body alignment for all its placeholders.
    let style_algn = |style: &str| {
        let open = format!("<p:{style}>");
        let start = part_xml.find(&open)? + open.len();
        let body = &part_xml[start..];
        // Only this style's own block: a later style's level must not leak in.
        let block = &body[..body.find(&format!("</p:{style}>"))?];
        let level = &block[block.find("<a:lvl1pPr")?..];
        first_algn(&level[..level.find('>')?])
    };
    let (title, body) = (style_algn("titleStyle"), style_algn("bodyStyle"));
    let mut alignments = BTreeMap::new();
    let mut cursor = 0usize;
    while let Some(rel) = find_tag_start(&part_xml[cursor..], "p:sp") {
        let start = cursor + rel;
        let Some(close) = part_xml[start..].find("</p:sp>") else {
            break;
        };
        let sp_xml = &part_xml[start..start + close + "</p:sp>".len()];
        cursor = start + close + "</p:sp>".len();
        if let Some(key) = placeholder_key(sp_xml) {
            let inherited = match key.0.as_str() {
                "title" | "ctrTitle" => title,
                "body" => body,
                _ => None,
            };
            if let Some(align) = placeholder_alignment(sp_xml).or(inherited) {
                alignments.insert(key, align);
            }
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
                parse_rels_typed(&String::from_utf8_lossy(bytes), "ppt/slideLayouts")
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
            let layout_keys: Vec<PlaceholderKey> = alignments.keys().cloned().collect();
            for (key, value) in parse_placeholder_alignments(&master_path) {
                let shadowed = layout_keys.contains(&key)
                    || title_alias_key(&key).is_some_and(|alias| layout_keys.contains(&alias));
                if !shadowed {
                    alignments.entry(key).or_insert(value);
                }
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
    title_alias_key(key).and_then(|alias| alignments.get(&alias).copied())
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

    #[test]
    fn swapped_prefixes_and_text_nodes_are_preserved() {
        let swapped = "<a:sld xmlns:a=\"http://schemas.openxmlformats.org/presentationml/2006/main\" \
            xmlns:p=\"http://schemas.openxmlformats.org/drawingml/2006/main\" \
            xmlns:rel=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\">\
            <a:sp name=\"a:id=1\"><p:txBody><p:p><p:r><p:t>use rel:id=example &lt;a:sp&gt;</p:t></p:r></p:p></p:txBody></a:sp>\
            <!-- rel:embed=1 --><p:blip rel:embed=\"rId2\"/></a:sld>";
        let normalized = normalize_pptx_prefixes(swapped);
        assert!(
            normalized.contains("<p:sp name=\"a:id=1\">"),
            "{normalized}"
        );
        assert!(normalized.contains("</p:sp>"), "{normalized}");
        assert!(
            normalized.contains("<a:t>use rel:id=example &lt;a:sp&gt;</a:t>"),
            "{normalized}"
        );
        // Comments are dropped so their contents are never read as elements.
        assert!(!normalized.contains("rel:embed=1"), "{normalized}");
        assert!(
            normalized.contains("<a:blip r:embed=\"rId2\"/>"),
            "{normalized}"
        );
    }

    #[test]
    fn paragraph_alignment_overrides_list_style_default() {
        let layout =
            "<p:sldLayout xmlns:p=\"http://schemas.openxmlformats.org/presentationml/2006/main\" \
            xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\"><p:cSld><p:spTree>\
            <p:sp><p:nvSpPr><p:nvPr><p:ph type=\"subTitle\" idx=\"1\"/></p:nvPr></p:nvSpPr>\
            <p:txBody><a:lstStyle><a:lvl1pPr algn=\"l\"/></a:lstStyle>\
            <a:p><a:pPr algn=\"ctr\"/><a:r><a:t>Centered</a:t></a:r></a:p></p:txBody></p:sp>\
            </p:spTree></p:cSld></p:sldLayout>";
        let alignments = parse_placeholder_alignments(layout);
        assert_eq!(
            inherited_alignment(&alignments, &("subTitle".to_string(), 1)),
            Some(TextAlign::Center)
        );
    }

    #[test]
    fn layout_title_alias_takes_priority_over_master_fallback() {
        use super::{layout_placeholder_alignments, LayoutAlignmentCache};
        use loom_package::PackageArchive;

        let mut archive = PackageArchive::new();
        archive
            .add(
                "ppt/slideLayouts/_rels/slideLayout1.xml.rels",
                br#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideMaster" Target="../slideMasters/slideMaster1.xml"/></Relationships>"#.to_vec(),
            )
            .unwrap();
        archive
            .add(
                "ppt/slideLayouts/slideLayout1.xml",
                br#"<p:sldLayout xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"><p:cSld><p:spTree><p:sp><p:nvSpPr><p:nvPr><p:ph type="ctrTitle"/></p:nvPr></p:nvSpPr><p:txBody><a:p><a:pPr algn="ctr"/></a:p></p:txBody></p:sp></p:spTree></p:cSld></p:sldLayout>"#.to_vec(),
            )
            .unwrap();
        archive
            .add(
                "ppt/slideMasters/slideMaster1.xml",
                br#"<p:sldMaster xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"><p:cSld><p:spTree><p:sp><p:nvSpPr><p:nvPr><p:ph type="title"/></p:nvPr></p:nvSpPr><p:txBody><a:p><a:pPr algn="r"/></a:p></p:txBody></p:sp></p:spTree></p:cSld></p:sldMaster>"#.to_vec(),
            )
            .unwrap();

        let mut slide_rels = std::collections::BTreeMap::new();
        slide_rels.insert(
            "rId1".to_string(),
            (
                "ppt/slideLayouts/slideLayout1.xml".to_string(),
                "http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideLayout"
                    .to_string(),
            ),
        );
        let mut cache = LayoutAlignmentCache::new();
        let alignments = layout_placeholder_alignments(&archive, &slide_rels, &mut cache);
        assert_eq!(
            inherited_alignment(&alignments, &("title".to_string(), 0)),
            Some(TextAlign::Center)
        );
    }

    #[test]
    fn xml_unescape_handles_malformed_ampersands_linearly() {
        use super::xml_unescape;
        let amps = "&".repeat(100_000);
        assert_eq!(xml_unescape(&amps), amps);
        let amps_semi = format!("{amps};");
        assert_eq!(xml_unescape(&amps_semi), amps_semi);
        assert_eq!(xml_unescape("&bad&amp;"), "&bad&");
    }

    #[test]
    fn a_style_block_takes_no_alignment_from_the_block_after_it() {
        let master =
            "<p:sldMaster xmlns:p=\"http://schemas.openxmlformats.org/presentationml/2006/main\" \
            xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\"><p:cSld><p:spTree>\
            <p:sp><p:nvSpPr><p:nvPr><p:ph type=\"title\"/></p:nvPr></p:nvSpPr>\
            <p:txBody><a:p><a:r><a:t>Title</a:t></a:r></a:p></p:txBody></p:sp>\
            </p:spTree></p:cSld><p:txStyles><p:titleStyle><a:lvl2pPr/></p:titleStyle>\
            <p:bodyStyle><a:lvl1pPr algn=\"r\"/></p:bodyStyle></p:txStyles></p:sldMaster>";
        let alignments = parse_placeholder_alignments(master);
        assert_eq!(
            inherited_alignment(&alignments, &("title".to_string(), 0)),
            None
        );
    }
}

#[cfg(test)]
mod master_style_tests {
    use super::{inherited_alignment, parse_placeholder_alignments};
    use crate::TextAlign;

    #[test]
    fn master_title_and_body_styles_supply_inherited_alignment() {
        let master =
            "<p:sldMaster xmlns:p=\"http://schemas.openxmlformats.org/presentationml/2006/main\" \
            xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\"><p:cSld><p:spTree>\
            <p:sp><p:nvSpPr><p:nvPr><p:ph type=\"title\"/></p:nvPr></p:nvSpPr>\
            <p:txBody><a:p><a:r><a:t>Title</a:t></a:r></a:p></p:txBody></p:sp>\
            <p:sp><p:nvSpPr><p:nvPr><p:ph type=\"body\" idx=\"1\"/></p:nvPr></p:nvSpPr>\
            <p:txBody><a:p><a:r><a:t>Body</a:t></a:r></a:p></p:txBody></p:sp>\
            </p:spTree></p:cSld><p:txStyles><p:titleStyle><a:lvl1pPr algn=\"ctr\"/></p:titleStyle>\
            <p:bodyStyle><a:lvl1pPr algn=\"r\"/></p:bodyStyle></p:txStyles></p:sldMaster>";
        let alignments = parse_placeholder_alignments(master);
        assert_eq!(
            inherited_alignment(&alignments, &("title".to_string(), 0)),
            Some(TextAlign::Center)
        );
        assert_eq!(
            inherited_alignment(&alignments, &("body".to_string(), 1)),
            Some(TextAlign::Right)
        );
    }
}
