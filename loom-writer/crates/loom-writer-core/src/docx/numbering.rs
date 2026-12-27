//! `word/numbering.xml` generation and import resolution for all Writer
//! `ListMarkerStyle` variants.

use loom_package::zip::PackageArchive;
use loom_text::ListMarkerStyle;

use super::package::SANS_FAMILY;
use super::xml::{W_NS, XML_DECLARATION};

/// First `w:numId` allocated to a numbered list run. `1..=5` are reserved for
/// the shared bullet definitions (`Default`, `Disc`, `Circle`, `Square`, `Dash`).
pub(super) const FIRST_NUMBERED_NUM_ID: usize = 6;

/// Definition of a single exported numbered list run, including any nested
/// levels whose marker style differs from the level-0 base style.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct NumberedListDef {
    pub(super) base: ListMarkerStyle,
    pub(super) level_overrides: Vec<(u8, ListMarkerStyle, u32)>,
    pub(super) start_override: Option<(u8, u32)>,
}

fn ordered_num_fmt(marker: ListMarkerStyle) -> Option<&'static str> {
    match marker {
        ListMarkerStyle::Decimal => Some("decimal"),
        ListMarkerStyle::LowerAlpha => Some("lowerLetter"),
        ListMarkerStyle::UpperAlpha => Some("upperLetter"),
        ListMarkerStyle::LowerRoman => Some("lowerRoman"),
        ListMarkerStyle::UpperRoman => Some("upperRoman"),
        _ => None,
    }
}

pub(super) fn bullet_num_id(marker: ListMarkerStyle) -> usize {
    match marker {
        ListMarkerStyle::Disc => 2,
        ListMarkerStyle::Circle => 3,
        ListMarkerStyle::Square => 4,
        ListMarkerStyle::Dash => 5,
        _ => 1,
    }
}

fn numbered_abstract_num_id(marker: ListMarkerStyle) -> usize {
    match marker {
        ListMarkerStyle::Decimal => 6,
        ListMarkerStyle::LowerAlpha => 7,
        ListMarkerStyle::UpperAlpha => 8,
        ListMarkerStyle::LowerRoman => 9,
        ListMarkerStyle::UpperRoman => 10,
        _ => 1,
    }
}

fn write_bullet_abstract_num(out: &mut String, abs_id: usize, glyph: Option<&str>) {
    let family = SANS_FAMILY;
    out.push_str(&format!(
        "<w:abstractNum w:abstractNumId=\"{abs_id}\"><w:multiLevelType w:val=\"hybridMultilevel\"/>"
    ));
    for level in 0..9u32 {
        let level_glyph = glyph.unwrap_or(if level % 2 == 0 {
            "\u{2022}"
        } else {
            "\u{2013}"
        });
        out.push_str(&format!(
            "<w:lvl w:ilvl=\"{level}\"><w:start w:val=\"1\"/><w:numFmt w:val=\"bullet\"/>\
             <w:lvlText w:val=\"{level_glyph}\"/><w:lvlJc w:val=\"left\"/>\
             <w:pPr><w:ind w:left=\"{}\" w:hanging=\"360\"/></w:pPr>\
             <w:rPr><w:rFonts w:ascii=\"{family}\" w:hAnsi=\"{family}\" w:cs=\"{family}\" w:hint=\"default\"/></w:rPr></w:lvl>",
            720 * (level + 1)
        ));
    }
    out.push_str("</w:abstractNum>");
}

fn write_ordered_abstract_num(out: &mut String, abs_id: usize, fixed_format: Option<&str>) {
    out.push_str(&format!(
        "<w:abstractNum w:abstractNumId=\"{abs_id}\"><w:multiLevelType w:val=\"hybridMultilevel\"/>"
    ));
    for level in 0..9u32 {
        let format = fixed_format
            .unwrap_or_else(|| ["decimal", "lowerLetter", "lowerRoman"][(level % 3) as usize]);
        out.push_str(&format!(
            "<w:lvl w:ilvl=\"{level}\"><w:start w:val=\"1\"/><w:numFmt w:val=\"{format}\"/>\
             <w:lvlText w:val=\"%{}.\"/><w:lvlJc w:val=\"left\"/>\
             <w:pPr><w:ind w:left=\"{}\" w:hanging=\"360\"/></w:pPr></w:lvl>",
            level + 1,
            720 * (level + 1)
        ));
    }
    out.push_str("</w:abstractNum>");
}

/// Generates `word/numbering.xml` with distinct `<w:abstractNum>` definitions for
/// every supported bullet and ordered `ListMarkerStyle`, plus `<w:num>` entries
/// for each bullet style and each numbered list run.
pub(super) fn numbering_xml(numbered_lists: &[NumberedListDef]) -> String {
    let mut out = String::from(XML_DECLARATION);
    out.push_str(&format!("<w:numbering xmlns:w=\"{W_NS}\">"));

    write_bullet_abstract_num(&mut out, 0, None);
    write_ordered_abstract_num(&mut out, 1, None);
    write_bullet_abstract_num(&mut out, 2, Some("\u{2022}"));
    write_bullet_abstract_num(&mut out, 3, Some("\u{25e6}"));
    write_bullet_abstract_num(&mut out, 4, Some("\u{25aa}"));
    write_bullet_abstract_num(&mut out, 5, Some("\u{2013}"));
    write_ordered_abstract_num(&mut out, 6, Some("decimal"));
    write_ordered_abstract_num(&mut out, 7, Some("lowerLetter"));
    write_ordered_abstract_num(&mut out, 8, Some("upperLetter"));
    write_ordered_abstract_num(&mut out, 9, Some("lowerRoman"));
    write_ordered_abstract_num(&mut out, 10, Some("upperRoman"));

    out.push_str("<w:num w:numId=\"1\"><w:abstractNumId w:val=\"0\"/></w:num>");
    out.push_str("<w:num w:numId=\"2\"><w:abstractNumId w:val=\"2\"/></w:num>");
    out.push_str("<w:num w:numId=\"3\"><w:abstractNumId w:val=\"3\"/></w:num>");
    out.push_str("<w:num w:numId=\"4\"><w:abstractNumId w:val=\"4\"/></w:num>");
    out.push_str("<w:num w:numId=\"5\"><w:abstractNumId w:val=\"5\"/></w:num>");

    for (index, def) in numbered_lists.iter().enumerate() {
        let num_id = FIRST_NUMBERED_NUM_ID + index;
        let abs_id = numbered_abstract_num_id(def.base);
        let top_start = def
            .start_override
            .and_then(|(lvl, s)| (lvl == 0).then_some(s))
            .unwrap_or(1);
        out.push_str(&format!(
            "<w:num w:numId=\"{num_id}\"><w:abstractNumId w:val=\"{abs_id}\"/>\
             <w:lvlOverride w:ilvl=\"0\"><w:startOverride w:val=\"{top_start}\"/></w:lvlOverride>"
        ));
        for &(lvl, marker, start) in &def.level_overrides {
            if let Some(fmt) = ordered_num_fmt(marker) {
                let start_override = if start > 1 {
                    format!("<w:startOverride w:val=\"{start}\"/>")
                } else {
                    String::new()
                };
                out.push_str(&format!(
                    "<w:lvlOverride w:ilvl=\"{lvl}\">{start_override}\
                     <w:lvl w:ilvl=\"{lvl}\"><w:start w:val=\"{start}\"/>\
                     <w:numFmt w:val=\"{fmt}\"/><w:lvlText w:val=\"%{}.\"/><w:lvlJc w:val=\"left\"/>\
                     <w:pPr><w:ind w:left=\"{}\" w:hanging=\"360\"/></w:pPr></w:lvl></w:lvlOverride>",
                    u32::from(lvl) + 1,
                    720 * (u32::from(lvl) + 1)
                ));
            }
        }
        if let Some((lvl, start)) = def.start_override {
            if lvl > 0 && start > 1 && !def.level_overrides.iter().any(|(l, _, _)| *l == lvl) {
                out.push_str(&format!(
                    "<w:lvlOverride w:ilvl=\"{lvl}\"><w:startOverride w:val=\"{start}\"/></w:lvlOverride>"
                ));
            }
        }
        out.push_str("</w:num>");
    }

    out.push_str("</w:numbering>");
    out
}

/// Start of the first `element` whose `attribute` equals `value`, wherever the
/// attribute sits among the others.
fn find_element(xml: &str, element: &str, attribute: &str, value: &str) -> Option<usize> {
    let open = format!("<{element} ");
    xml.match_indices(&open).map(|(at, _)| at).find(|&at| {
        let tag = &xml[at..xml[at..].find('>').map_or(xml.len(), |end| at + end + 1)];
        super::import::extract_attribute_value(tag, attribute).as_deref() == Some(value)
    })
}

fn find_lvl_block(xml: &str, ilvl: u8) -> Option<&str> {
    let start = find_element(xml, "w:lvl", "w:ilvl", &ilvl.to_string())?;
    let rest = &xml[start..];
    let end = rest.find("</w:lvl>").unwrap_or(rest.len());
    Some(&rest[..end])
}

fn find_lvl_override_block(num_block: &str, ilvl: u8) -> Option<&str> {
    let start = find_element(num_block, "w:lvlOverride", "w:ilvl", &ilvl.to_string())?;
    let rest = &num_block[start..];
    let end = rest.find("</w:lvlOverride>").unwrap_or(rest.len());
    Some(&rest[..end])
}

fn is_canonical_default_bullet(abs_block: &str) -> bool {
    let lvl0 = find_lvl_block(abs_block, 0).and_then(|b| {
        b.find("<w:lvlText")
            .and_then(|p| super::import::extract_attribute_value(&b[p..], "w:val"))
    });
    let lvl1 = find_lvl_block(abs_block, 1).and_then(|b| {
        b.find("<w:lvlText")
            .and_then(|p| super::import::extract_attribute_value(&b[p..], "w:val"))
    });
    lvl0.as_deref() == Some("\u{2022}") && lvl1.as_deref() == Some("\u{2013}")
}

fn is_canonical_default_ordered(abs_block: &str) -> bool {
    let fmt = |lvl: u8| {
        find_lvl_block(abs_block, lvl).and_then(|b| {
            b.find("<w:numFmt")
                .and_then(|p| super::import::extract_attribute_value(&b[p..], "w:val"))
        })
    };
    fmt(0).as_deref() == Some("decimal")
        && fmt(1).as_deref() == Some("lowerLetter")
        && fmt(2).as_deref() == Some("lowerRoman")
}

/// Resolves a `w:numId` (and paragraph `w:ilvl`) from `word/numbering.xml` to
/// `(block_kind, ListMarkerStyle)`.
pub(super) fn resolve_num_id_list_style(
    archive: Option<&PackageArchive>,
    num_id: &str,
    ilvl: u8,
) -> Option<(&'static str, ListMarkerStyle)> {
    if let Some(num_xml) = archive
        .and_then(|a| a.get("word/numbering.xml"))
        .and_then(|b| std::str::from_utf8(b).ok())
    {
        if let Some(num_pos) = find_element(num_xml, "w:num", "w:numId", num_id) {
            let num_rest = &num_xml[num_pos..];
            let num_end = num_rest.find("</w:num>").unwrap_or(num_rest.len());
            let num_block = &num_rest[..num_end];
            let override_block = find_lvl_override_block(num_block, ilvl);
            if let Some(abs_pos) = num_block.find("<w:abstractNumId") {
                if let Some(abs_id) =
                    super::import::extract_attribute_value(&num_block[abs_pos..], "w:val")
                {
                    if let Some(abs_start) =
                        find_element(num_xml, "w:abstractNum", "w:abstractNumId", &abs_id)
                    {
                        let abs_rest = &num_xml[abs_start..];
                        let abs_end = abs_rest.find("</w:abstractNum>").unwrap_or(abs_rest.len());
                        let abs_block = &abs_rest[..abs_end];
                        let override_lvl = override_block.and_then(|ov| find_lvl_block(ov, ilvl));
                        let target_block = override_lvl
                            .or_else(|| find_lvl_block(abs_block, ilvl))
                            .unwrap_or(abs_block);
                        if let Some(fmt_pos) = target_block.find("<w:numFmt") {
                            if let Some(fmt_val) = super::import::extract_attribute_value(
                                &target_block[fmt_pos..],
                                "w:val",
                            ) {
                                return match fmt_val.as_str() {
                                    "none" => None,
                                    "bullet" => {
                                        let marker = if override_lvl.is_none()
                                            && is_canonical_default_bullet(abs_block)
                                        {
                                            ListMarkerStyle::Default
                                        } else {
                                            target_block
                                                .find("<w:lvlText")
                                                .and_then(|p| {
                                                    super::import::extract_attribute_value(
                                                        &target_block[p..],
                                                        "w:val",
                                                    )
                                                })
                                                .map(|t| match t.as_str() {
                                                    "\u{2022}" => ListMarkerStyle::Disc,
                                                    "\u{25e6}" => ListMarkerStyle::Circle,
                                                    "\u{25aa}" => ListMarkerStyle::Square,
                                                    "\u{2013}" | "-" => ListMarkerStyle::Dash,
                                                    _ => ListMarkerStyle::Default,
                                                })
                                                .unwrap_or(ListMarkerStyle::Default)
                                        };
                                        Some(("list-bulleted", marker))
                                    }
                                    _ if override_lvl.is_none()
                                        && is_canonical_default_ordered(abs_block) =>
                                    {
                                        Some(("list-numbered", ListMarkerStyle::Default))
                                    }
                                    "decimal" => Some(("list-numbered", ListMarkerStyle::Decimal)),
                                    "lowerLetter" => {
                                        Some(("list-numbered", ListMarkerStyle::LowerAlpha))
                                    }
                                    "upperLetter" => {
                                        Some(("list-numbered", ListMarkerStyle::UpperAlpha))
                                    }
                                    "lowerRoman" => {
                                        Some(("list-numbered", ListMarkerStyle::LowerRoman))
                                    }
                                    "upperRoman" => {
                                        Some(("list-numbered", ListMarkerStyle::UpperRoman))
                                    }
                                    _ => Some(("list-numbered", ListMarkerStyle::Default)),
                                };
                            }
                        }
                    }
                }
            }
        }
    }
    if num_id == "1" {
        Some(("list-bulleted", ListMarkerStyle::Default))
    } else {
        Some(("list-numbered", ListMarkerStyle::Default))
    }
}

/// The nesting level a builtin list style name carries: `ListBullet` and
/// `ListNumber` are level 0, `ListBullet2`/`List Number 2` level 1, and so
/// on. python-docx and Pages encode nesting this way (a distinct
/// single-level `numId` per level, paragraph `w:ilvl` still 0), so the
/// suffix is the level the style-linked numbering resolves to. `None` for
/// styles that carry no level (`ListParagraph` and everything else).
pub(super) fn list_level_from_style_id(style_id: &str) -> Option<u8> {
    let normalized: String = style_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .flat_map(|c| c.to_lowercase())
        .collect();
    let rest = normalized
        .strip_prefix("listbullet")
        .or_else(|| normalized.strip_prefix("listnumber"))?;
    if rest.is_empty() {
        return Some(0);
    }
    let level = rest.parse::<u32>().ok()?;
    if level == 0 {
        return None;
    }
    Some((level - 1).min(u32::from(crate::list_levels::MAX_LIST_LEVEL)) as u8)
}

/// Resolves `<w:numPr>` inherited from a paragraph style (`word/styles.xml`),
/// following `<w:basedOn>` chains up to 16 hops.
pub(super) fn resolve_style_num_pr(
    archive: &PackageArchive,
    style_id: &str,
) -> Option<(String, u8)> {
    let styles_bytes = archive.get("word/styles.xml")?;
    let styles_xml = std::str::from_utf8(styles_bytes).ok()?;
    let mut current_id = style_id.to_string();
    for _ in 0..16 {
        let mut cursor = 0usize;
        let mut matched_block: Option<&str> = None;
        while let Some(rel) = styles_xml[cursor..].find("<w:style ") {
            let start = cursor + rel;
            let end = styles_xml[start..]
                .find("</w:style>")
                .map_or(styles_xml.len(), |e| start + e + "</w:style>".len());
            let block = &styles_xml[start..end];
            if super::import::extract_attribute_value(block, "w:styleId").as_deref()
                == Some(current_id.as_str())
            {
                matched_block = Some(block);
                break;
            }
            cursor = end;
        }
        let block = matched_block?;
        if let Some(num_start) = block.find("<w:numPr") {
            let num_end = block[num_start..]
                .find("</w:numPr>")
                .map_or(block.len(), |e| num_start + e);
            let snippet = &block[num_start..num_end];
            if let Some(id_pos) = snippet.find("<w:numId") {
                if let Some(num_id) =
                    super::import::extract_attribute_value(&snippet[id_pos..], "w:val")
                {
                    if num_id == "0" {
                        return None;
                    }
                    let explicit_ilvl = snippet
                        .find("<w:ilvl")
                        .and_then(|p| {
                            super::import::extract_attribute_value(&snippet[p..], "w:val")
                        })
                        .map(|v| crate::list_levels::parse_list_level(&v));
                    let ilvl = explicit_ilvl
                        .or_else(|| {
                            resolve_abstract_level_for_pstyle(archive, &num_id, &current_id)
                        })
                        .unwrap_or(0);
                    // A format-uniform abstract resolves to ilvl 0 for
                    // every builtin level (ListBullet2 included); the
                    // style suffix carries the nesting in that producer
                    // encoding. An explicit ilvl (even 0) in a
                    // mixed-format definition is authoritative.
                    let ilvl = if ilvl == 0
                        && explicit_ilvl.is_none()
                        && abstract_suffix_safe(Some(archive), &num_id)
                    {
                        list_level_from_style_id(&current_id).unwrap_or(0)
                    } else {
                        ilvl
                    };
                    return Some((num_id, ilvl));
                }
            }
        }
        let based_pos = block.find("<w:basedOn")?;
        current_id = super::import::extract_attribute_value(&block[based_pos..], "w:val")?;
    }
    None
}

fn find_tag_block_by_attr<'a>(
    xml: &'a str,
    open_prefix: &str,
    close_tag: &str,
    attr_name: &str,
    attr_val: &str,
) -> Option<&'a str> {
    let mut cursor = 0usize;
    while let Some(rel) = xml[cursor..].find(open_prefix) {
        let start = cursor + rel;
        let end = xml[start..]
            .find(close_tag)
            .map_or(xml.len(), |e| start + e + close_tag.len());
        let block = &xml[start..end];
        if super::import::extract_attribute_value(block, attr_name).as_deref() == Some(attr_val) {
            return Some(block);
        }
        cursor = end;
    }
    None
}

/// Whether a builtin style suffix may carry the nesting level for
/// `num_id`: the producer encodings where every level of the abstract
/// definition shares one number format (a single-level abstract, or
/// Pages' all-bullet hybrid), so taking the suffix level can never change
/// the list kind. In a mixed-format definition (bullet at level 0,
/// decimal at level 1) an explicit ilvl is authoritative instead. With
/// no archive (table-cell paragraphs parse without one) the suffix
/// behaviour is kept, since the definition cannot be inspected.
pub(super) fn abstract_suffix_safe(archive: Option<&PackageArchive>, num_id: &str) -> bool {
    let Some(archive) = archive else {
        return true;
    };
    let Some(numbering_xml) = archive
        .get("word/numbering.xml")
        .and_then(|bytes| std::str::from_utf8(bytes).ok())
    else {
        return false;
    };
    let Some(num_block) =
        find_tag_block_by_attr(numbering_xml, "<w:num ", "</w:num>", "w:numId", num_id)
    else {
        return false;
    };
    let Some(abs_pos) = num_block.find("<w:abstractNumId") else {
        return false;
    };
    let Some(abs_id) = super::import::extract_attribute_value(&num_block[abs_pos..], "w:val")
    else {
        return false;
    };
    let Some(abs_block) = find_tag_block_by_attr(
        numbering_xml,
        "<w:abstractNum ",
        "</w:abstractNum>",
        "w:abstractNumId",
        &abs_id,
    ) else {
        return false;
    };
    let mut formats = abs_block
        .split("<w:lvl ")
        .skip(1)
        .filter_map(|chunk| chunk.split("</w:lvl>").next())
        .filter_map(|lvl| {
            let pos = lvl.find("<w:numFmt")?;
            super::import::extract_attribute_value(&lvl[pos..], "w:val")
        });
    let Some(first) = formats.next() else {
        return false;
    };
    formats.all(|format| format == first)
}

fn resolve_abstract_level_for_pstyle(
    archive: &PackageArchive,
    num_id: &str,
    style_id: &str,
) -> Option<u8> {
    let numbering_xml = std::str::from_utf8(archive.get("word/numbering.xml")?).ok()?;
    let num_block =
        find_tag_block_by_attr(numbering_xml, "<w:num ", "</w:num>", "w:numId", num_id)?;
    let abs_pos = num_block.find("<w:abstractNumId")?;
    let abs_id = super::import::extract_attribute_value(&num_block[abs_pos..], "w:val")?;
    let abs_block = find_tag_block_by_attr(
        numbering_xml,
        "<w:abstractNum ",
        "</w:abstractNum>",
        "w:abstractNumId",
        &abs_id,
    )?;
    for lvl in 0..=crate::list_levels::MAX_LIST_LEVEL {
        if let Some(lvl_block) = find_lvl_block(abs_block, lvl) {
            if let Some(ps_pos) = lvl_block.find("<w:pStyle") {
                if super::import::extract_attribute_value(&lvl_block[ps_pos..], "w:val").as_deref()
                    == Some(style_id)
                {
                    return Some(lvl);
                }
            }
        }
    }
    None
}
