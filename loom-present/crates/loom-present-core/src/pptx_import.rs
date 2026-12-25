//! Complete PowerPoint (`.pptx`) deck importer for [`PresentationDocument`].
//!
//! Imports slides, titles, subtitles, body text, shapes (rectangles, circles),
//! tables (DrawingML `<a:tbl>`), charts (DrawingML `<c:chart>`), and embedded pictures
//! (`<p:pic>` with media assets).

use loom_package::zip::PackageArchive;
use std::collections::BTreeMap;

use crate::list_text::{format_list_paragraphs, ListParagraph, ListStyle};
use crate::pictures::ImageAsset;
use crate::pptx_deck::{order_by_presentation, slide_background};
use crate::pptx_layout::{
    inherited_alignment, layout_box_for, layout_placeholder_alignments,
    layout_placeholder_geometry, normalize_package_path, normalize_pptx_prefixes, placeholder_box,
    placeholder_key, xml_unescape, LayoutAlignmentCache, LayoutGeometryCache, PlaceholderBox,
    PlaceholderKey,
};
use crate::{
    ElementStyle, ElementType, PresentationDocument, Slide, SlideElement, TextAlign, VerticalAnchor,
};

const EMU_PER_UNIT: f32 = 12_192.0;
const PPTX_SLIDE_PART_PREFIX: &str = "ppt/slides/slide";

const MAX_SLIDE_XML_BYTES: usize = 32 * 1024 * 1024;
const OLE2_MAGIC: [u8; 8] = [0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1];

/// Imports a `.pptx` presentation package archive into a complete [`PresentationDocument`].
pub fn import_pptx(pptx_bytes: &[u8]) -> Result<PresentationDocument, String> {
    if pptx_bytes.starts_with(&OLE2_MAGIC) {
        return Err(
            "This presentation is encrypted or password-protected (OLE2 container); remove the password before importing."
                .to_string(),
        );
    }
    let archive = PackageArchive::from_bytes(pptx_bytes)
        .map_err(|err| format!("unreadable pptx archive: {err}"))?;

    if archive.get("ppt/presentation.xml").is_none() {
        return Err("pptx archive is missing ppt/presentation.xml".to_string());
    }

    for path in archive.paths() {
        if path.ends_with(".xml") {
            if let Some(bytes) = archive.get(path) {
                if bytes.len() > MAX_SLIDE_XML_BYTES {
                    return Err(format!(
                        "pptx XML part '{path}' exceeds maximum supported size ({MAX_SLIDE_XML_BYTES} bytes)"
                    ));
                }
            }
        }
    }

    let mut slide_parts: Vec<(u64, String)> = Vec::new();
    for path in archive.paths() {
        let Some(number) = path
            .strip_prefix(PPTX_SLIDE_PART_PREFIX)
            .and_then(|rest| rest.strip_suffix(".xml"))
        else {
            continue;
        };
        if number.is_empty() || !number.bytes().all(|byte| byte.is_ascii_digit()) {
            continue;
        }
        if let Ok(parsed) = number.parse::<u64>() {
            slide_parts.push((parsed, path.to_string()));
        }
    }

    if slide_parts.is_empty() {
        return Err(
            "pptx archive contains no slide parts (expected ppt/slides/slide<N>.xml)".to_string(),
        );
    }
    slide_parts.sort_unstable_by_key(|(number, _)| *number);
    order_by_presentation(&archive, &mut slide_parts);

    let title = archive
        .get("docProps/core.xml")
        .and_then(|bytes| std::str::from_utf8(bytes).ok())
        .and_then(|xml| extract_core_title(&normalize_pptx_prefixes(xml)))
        .unwrap_or_else(|| "Imported Presentation".to_string());

    let mut doc = PresentationDocument::new("imported-deck", title);
    let mut inv_sx = 1.0_f32;
    let mut inv_sy = 1.0_f32;
    if let Some(pres_bytes) = archive.get("ppt/presentation.xml") {
        let pres_raw = String::from_utf8_lossy(pres_bytes);
        let pres_xml = normalize_pptx_prefixes(&pres_raw);
        if let Some(pos) = find_tag_start(&pres_xml, "p:sldSz") {
            let tag_end = pres_xml[pos..]
                .find('>')
                .map_or(pres_xml.len(), |e| pos + e);
            let tag = &pres_xml[pos..tag_end];
            if let (Some(cx), Some(cy)) = (
                extract_attr(tag, "cx").and_then(|v| v.parse::<i64>().ok()),
                extract_attr(tag, "cy").and_then(|v| v.parse::<i64>().ok()),
            ) {
                if cx > 0 && cy > 0 {
                    doc.aspect_ratio_wide = (cx as f64 / cy as f64) > 1.5;
                    if !doc.aspect_ratio_wide {
                        inv_sx = crate::SLIDE_WIDTH / emu_to_units(cx).max(1.0);
                        inv_sy = crate::SLIDE_HEIGHT / emu_to_units(cy).max(1.0);
                    }
                }
            }
        }
    }
    doc.slides.clear();

    // Placeholder boxes that are already in Loom units (the fallback for a
    // placeholder no layout or master describes). The 4:3 rescale below is
    // EMU→Loom conversion and must not be applied to them a second time.
    let mut fallback_boxes: std::collections::BTreeSet<(usize, String)> =
        std::collections::BTreeSet::new();
    let mut layout_geometry_cache: LayoutGeometryCache = BTreeMap::new();
    let mut layout_alignment_cache: LayoutAlignmentCache = BTreeMap::new();

    for (index, (slide_num, path)) in slide_parts.iter().enumerate() {
        let data = archive
            .get(path)
            .ok_or_else(|| format!("missing slide part {path}"))?;
        let slide_raw = String::from_utf8_lossy(data);
        let slide_xml = normalize_pptx_prefixes(&slide_raw);

        // Slide title
        let title = crate::pptx_titles::pptx_slide_title(&slide_xml);
        let mut slide = Slide::new(format!("slide-{}", index + 1), title, "imported-pptx");

        // Parse slide relationship part for images, layout and notes.
        let rels_path = format!("ppt/slides/_rels/slide{slide_num}.xml.rels");
        let typed_rels = if let Some(rels_data) = archive.get(&rels_path) {
            parse_rels_typed(&String::from_utf8_lossy(rels_data), "ppt/slides")
        } else {
            BTreeMap::new()
        };
        let rids: BTreeMap<String, String> = typed_rels
            .iter()
            .map(|(id, (target, _))| (id.clone(), target.clone()))
            .collect();

        // Speaker notes live in the linked notes slide, not in the slide part.
        slide.speaker_notes = slide_notes_text(&archive, &typed_rels, *slide_num);

        // Placeholder geometry comes from the slide layout, then the master.
        let layout_geometry =
            layout_placeholder_geometry(&archive, &typed_rels, &mut layout_geometry_cache);
        let layout_alignments =
            layout_placeholder_alignments(&archive, &typed_rels, &mut layout_alignment_cache);

        if let Some(color) = slide_background(&slide_xml) {
            slide.bg_color = color;
        }

        // Extract shapes (title, subtitle, body text, rect, circle, stat card)
        let (shapes, emu_derived) =
            parse_slide_shapes(&slide_xml, &layout_geometry, &layout_alignments);
        for (element, derived) in shapes.iter().zip(&emu_derived) {
            if !derived {
                fallback_boxes.insert((index, element.id.clone()));
            }
        }
        slide.elements.extend(shapes);

        let tables = crate::tables::extract_pptx_slide_tables(&slide_xml);
        slide.elements.extend(tables);

        let charts =
            crate::charts::extract_pptx_slide_charts_with_rels(&slide_xml, &rids, &archive);
        slide.elements.extend(charts);

        // Extract pictures (<p:pic>)
        let pictures = parse_slide_pictures(&slide_xml, &rids, &archive, &mut doc);
        slide.elements.extend(pictures);

        doc.slides.push(slide);
    }

    if !doc.aspect_ratio_wide {
        for (slide_index, slide) in doc.slides.iter_mut().enumerate() {
            for elem in &mut slide.elements {
                // Fallback placeholder boxes are already in Loom units; only
                // EMU-derived geometry (the shape's own, or its layout's or
                // master's) takes the deck-size scale.
                if fallback_boxes.contains(&(slide_index, elem.id.clone())) {
                    continue;
                }
                elem.x *= inv_sx;
                elem.y *= inv_sy;
                elem.width *= inv_sx;
                elem.height *= inv_sy;
            }
        }
    }
    Ok(doc)
}

/// Inspects a `.pptx` package for unsupported constructs (SmartArt, media, macros, etc.).
pub fn inspect_pptx_unsupported(pptx_bytes: &[u8]) -> Result<Vec<String>, String> {
    let archive = PackageArchive::from_bytes(pptx_bytes)
        .map_err(|err| format!("unreadable pptx archive: {err}"))?;
    let mut warnings = Vec::new();

    // A native chart's data workbook sits under ppt/embeddings/ and is
    // referenced from the chart part's relationships. That is chart data,
    // not an OLE object, so it never earns the OLE warning. A real OLE
    // object shows up as an <p:oleObj> in a slide and/or an oleObject part.
    let chart_embeddings = chart_embedding_paths(&archive);
    let has_ole_object = archive.paths().iter().any(|path| {
        path.starts_with(PPTX_SLIDE_PART_PREFIX)
            && path.ends_with(".xml")
            && archive
                .get(path)
                .is_some_and(|bytes| String::from_utf8_lossy(bytes).contains("oleObj"))
    }) || archive.paths().iter().any(|path| {
        path.starts_with("ppt/embeddings/")
            && path.ends_with(".bin")
            && !chart_embeddings.contains(*path)
    });

    if crate::pptx_media::has_unimported_media(&archive) {
        warnings.push("Some embedded audio or video clips cannot be imported.".to_string());
    }

    for path in archive.paths() {
        if (path.starts_with("ppt/diagrams/") || path.contains("diagram"))
            && !warnings.iter().any(|w: &String| w.contains("SmartArt"))
        {
            warnings.push("SmartArt diagrams are not supported and will be omitted.".to_string());
        }
        if has_ole_object
            && !warnings.iter().any(|w: &String| w.contains("OLE"))
            && (path.starts_with("ppt/embeddings/") || path.starts_with(PPTX_SLIDE_PART_PREFIX))
        {
            warnings.push("Embedded OLE objects are not supported.".to_string());
        }
        if path.starts_with("ppt/slides/slide") && path.ends_with(".xml") {
            let has_transition = archive
                .get(path)
                .and_then(|bytes| std::str::from_utf8(bytes).ok())
                .is_some_and(|xml| normalize_pptx_prefixes(xml).contains("<p:transition"));
            if has_transition
                && !warnings
                    .iter()
                    .any(|warning: &String| warning.contains("slide transitions"))
            {
                warnings.push(
                    "PowerPoint slide transitions are not supported and will be omitted."
                        .to_string(),
                );
            }
        }
        if path.contains("vbaProject.bin") && !warnings.iter().any(|w: &String| w.contains("VBA")) {
            warnings.push("Macros and VBA code are not supported.".to_string());
        }
    }

    Ok(warnings)
}

pub(crate) fn extract_attr(tag_snippet: &str, attr_name: &str) -> Option<String> {
    // The space stops `x` matching inside `cx`.
    let needle = format!(" {attr_name}=\"");
    let pos = tag_snippet.find(&needle)?;
    let start = pos + needle.len();
    let end = tag_snippet[start..].find('"')?;
    Some(xml_unescape(&tag_snippet[start..start + end]))
}

fn emu_to_units(emu: i64) -> f32 {
    emu as f32 / EMU_PER_UNIT
}

/// The speaker-notes text linked from a slide, from its notes slide part.
fn slide_notes_text(
    archive: &PackageArchive,
    slide_rels: &BTreeMap<String, (String, String)>,
    _slide_num: u64,
) -> String {
    // Only the slide's own notesSlide relationship names its notes part.
    // Guessing `notesSlide{slide_num}.xml` assigns another slide's notes
    // whenever numbering is off by one (a notes-less first slide shifts
    // every later notes part), so an unlinked slide has no notes.
    let Some((target, _)) = slide_rels
        .values()
        .find(|(_, kind)| kind.ends_with("/notesSlide"))
    else {
        return String::new();
    };
    let Some(xml) = archive.get(target) else {
        return String::new();
    };
    let raw = String::from_utf8_lossy(xml);
    let xml = normalize_pptx_prefixes(&raw);
    // The notes placeholder is the body placeholder; the slide-image
    // placeholder beside it carries no notes text.
    let mut fallback = String::new();
    let mut cursor = 0usize;
    while let Some(rel) = find_tag_start(&xml[cursor..], "p:sp") {
        let start = cursor + rel;
        let Some(close) = xml[start..].find("</p:sp>") else {
            break;
        };
        let sp_xml = &xml[start..start + close + "</p:sp>".len()];
        cursor = start + close + "</p:sp>".len();
        let text = parse_txbody_text(sp_xml);
        if text.trim().is_empty() {
            continue;
        }
        let is_body = placeholder_key(sp_xml).is_some_and(|(kind, _)| kind == "body");
        let is_slide_image = placeholder_key(sp_xml).is_some_and(|(kind, _)| kind == "sldImg");
        if is_body {
            return text.trim_end().to_string();
        }
        if !is_slide_image && fallback.is_empty() {
            fallback = text;
        }
    }
    fallback.trim_end().to_string()
}

/// Embedding parts referenced as native-chart data (`c:externalData` workbooks).
fn chart_embedding_paths(archive: &PackageArchive) -> std::collections::BTreeSet<String> {
    let mut paths = std::collections::BTreeSet::new();
    for path in archive.paths() {
        if path.starts_with("ppt/charts/") && path.ends_with(".rels") {
            if let Some(bytes) = archive.get(path) {
                for (target, _) in
                    parse_rels_typed(&String::from_utf8_lossy(bytes), "ppt/charts").into_values()
                {
                    if target.starts_with("ppt/embeddings/") {
                        paths.insert(target);
                    }
                }
            }
        }
    }
    paths
}

/// Paragraphs of a shape with their list level/style, from `<a:pPr lvl>` and
/// the bullet elements (`buChar` / `buAutoNum` / `buNone`). A body placeholder
/// with no explicit bullet element inherits bullets from the layout list
/// style, as PowerPoint renders it; a plain text box does not.
fn parse_shape_paragraphs(sp_xml: &str, kind: &ElementType) -> Vec<ListParagraph> {
    let is_body_placeholder = placeholder_key(sp_xml).is_some_and(|(key, _)| key == "body");
    let mut paragraphs = Vec::new();
    let mut p_cursor = 0usize;
    while let Some(p_rel) = sp_xml[p_cursor..].find("<a:p>") {
        let p_start = p_cursor + p_rel;
        let Some(p_close) = sp_xml[p_start..].find("</a:p>") else {
            break;
        };
        let p_xml = &sp_xml[p_start..p_start + p_close + "</a:p>".len()];
        p_cursor = p_start + p_close + "</a:p>".len();

        let mut text = String::new();
        let mut t_cursor = 0usize;
        while let Some(t_rel) = p_xml[t_cursor..].find("<a:t>") {
            let t_start = t_cursor + t_rel + "<a:t>".len();
            let Some(close_rel) = p_xml[t_start..].find("</a:t>") else {
                break;
            };
            text.push_str(&xml_unescape(&p_xml[t_start..t_start + close_rel]));
            t_cursor = t_start + close_rel + "</a:t>".len();
        }

        let ppr = find_tag_start(p_xml, "a:pPr")
            .map(|pos| {
                let end = p_xml[pos..].find('>').map_or(p_xml.len(), |e| pos + e);
                &p_xml[pos..end]
            })
            .unwrap_or("");
        let indent_level = extract_attr(ppr, "lvl")
            .and_then(|value| value.parse::<u8>().ok())
            .unwrap_or(0)
            .min(4);
        let style = if p_xml.contains("<a:buChar") {
            ListStyle::Bullet
        } else if p_xml.contains("<a:buAutoNum") {
            ListStyle::Numbered
        } else if p_xml.contains("<a:buNone") {
            ListStyle::None
        } else if is_body_placeholder && *kind == ElementType::BodyText {
            ListStyle::Bullet
        } else {
            ListStyle::None
        };
        paragraphs.push(ListParagraph {
            text,
            style,
            indent_level,
        });
    }
    paragraphs
}

fn parse_xfrm(xml: &str) -> (f32, f32, f32, f32, f32) {
    let mut x = 40.0;
    let mut y = 40.0;
    let mut width = 200.0;
    let mut height = 100.0;
    let mut rot = 0.0;

    if let Some(xfrm_pos) = xml.find("<a:xfrm") {
        let xfrm_end = xml[xfrm_pos..]
            .find('>')
            .map(|e| xfrm_pos + e)
            .unwrap_or(xml.len());
        let xfrm_tag = &xml[xfrm_pos..=xfrm_end];
        if let Some(rot_str) = extract_attr(xfrm_tag, "rot") {
            if let Ok(rot_val) = rot_str.parse::<f32>() {
                rot = rot_val / 60_000.0;
            }
        }
        if let Some(off_pos) = xml[xfrm_pos..].find("<a:off") {
            let off_start = xfrm_pos + off_pos;
            let off_end = xml[off_start..]
                .find('>')
                .map(|e| off_start + e)
                .unwrap_or(xml.len());
            let off_tag = &xml[off_start..=off_end];
            if let Some(x_str) = extract_attr(off_tag, "x") {
                if let Ok(x_emu) = x_str.parse::<i64>() {
                    x = emu_to_units(x_emu);
                }
            }
            if let Some(y_str) = extract_attr(off_tag, "y") {
                if let Ok(y_emu) = y_str.parse::<i64>() {
                    y = emu_to_units(y_emu);
                }
            }
        }
        if let Some(ext_pos) = xml[xfrm_pos..].find("<a:ext") {
            let ext_start = xfrm_pos + ext_pos;
            let ext_end = xml[ext_start..]
                .find('>')
                .map(|e| ext_start + e)
                .unwrap_or(xml.len());
            let ext_tag = &xml[ext_start..=ext_end];
            if let Some(cx_str) = extract_attr(ext_tag, "cx") {
                if let Ok(cx_emu) = cx_str.parse::<i64>() {
                    width = emu_to_units(cx_emu);
                }
            }
            if let Some(cy_str) = extract_attr(ext_tag, "cy") {
                if let Ok(cy_emu) = cy_str.parse::<i64>() {
                    height = emu_to_units(cy_emu);
                }
            }
        }
    }
    (x, y, width, height, rot)
}

/// The shape's own EMU geometry, when it carries any (`<a:off>` present).
pub(crate) fn parse_xfrm_if_present(xml: &str) -> Option<(f32, f32, f32, f32, f32)> {
    xml.contains("<a:off").then(|| parse_xfrm(xml))
}

fn parse_txbody_text(xml: &str) -> String {
    let mut lines = Vec::new();
    let mut p_cursor = 0usize;
    while let Some(p_rel) = xml[p_cursor..].find("<a:p>") {
        let p_start = p_cursor + p_rel;
        let Some(p_close) = xml[p_start..].find("</a:p>") else {
            break;
        };
        let p_xml = &xml[p_start..p_start + p_close + "</a:p>".len()];
        p_cursor = p_start + p_close + "</a:p>".len();

        let mut line = String::new();
        let mut t_cursor = 0usize;
        while let Some(t_rel) = p_xml[t_cursor..].find("<a:t>") {
            let t_start = t_cursor + t_rel + "<a:t>".len();
            let Some(close_rel) = p_xml[t_start..].find("</a:t>") else {
                break;
            };
            let content = &p_xml[t_start..t_start + close_rel];
            line.push_str(&xml_unescape(content));
            t_cursor = t_start + close_rel + "</a:t>".len();
        }
        lines.push(line);
    }
    lines.join("\n")
}

pub(crate) fn find_tag_start(xml: &str, tag_name: &str) -> Option<usize> {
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

/// Parses `<p:sp>` shapes from slide XML into [`SlideElement`]s. The second
/// return value flags, per element, whether its box came from EMU geometry
/// (its own, or its layout's/master's) rather than the Loom-unit fallback.
fn parse_slide_shapes(
    slide_xml: &str,
    layout_geometry: &BTreeMap<PlaceholderKey, PlaceholderBox>,
    layout_alignments: &BTreeMap<PlaceholderKey, TextAlign>,
) -> (Vec<SlideElement>, Vec<bool>) {
    let mut elements = Vec::new();
    let mut emu_derived = Vec::new();
    let mut sp_cursor = 0usize;
    let mut elem_counter = 1u32;

    while let Some(sp_rel) = find_tag_start(&slide_xml[sp_cursor..], "p:sp") {
        let sp_start = sp_cursor + sp_rel;
        let Some(sp_close) = slide_xml[sp_start..].find("</p:sp>") else {
            break;
        };
        let sp_xml = &slide_xml[sp_start..sp_start + sp_close + "</p:sp>".len()];
        sp_cursor = sp_start + sp_close + "</p:sp>".len();

        let (x, y, width, height, rotation_deg) = parse_xfrm(sp_xml);
        let text = parse_txbody_text(sp_xml);

        let element_type =
            if sp_xml.contains("type=\"title\"") || sp_xml.contains("type=\"ctrTitle\"") {
                ElementType::Title
            } else if sp_xml.contains("type=\"subTitle\"") {
                ElementType::Subtitle
            } else if sp_xml.contains("prst=\"line\"") {
                ElementType::ShapeLine
            } else if sp_xml.contains("txBox=\"1\"") || sp_xml.contains("type=\"body\"") {
                ElementType::BodyText
            } else if sp_xml.contains("prst=\"ellipse\"") {
                ElementType::ShapeCircle
            } else if sp_xml.contains("prst=\"roundRect\"") {
                ElementType::ShapeRoundedRect
            } else if sp_xml.contains("prst=\"rightArrow\"") {
                ElementType::ShapeArrowRight
            } else if sp_xml.contains("prst=\"wedgeRoundRectCallout\"") {
                ElementType::ShapeCallout
            } else if sp_xml.contains("prst=\"rect\"") {
                if sp_xml.contains("name=\"Stat") || sp_xml.contains("stat-card") {
                    ElementType::StatCard
                } else {
                    ElementType::ShapeRectangle
                }
            } else {
                ElementType::BodyText
            };

        // A placeholder that takes its position from the slide layout carries
        // no geometry of its own: resolve it through the layout, then the
        // master, as PowerPoint does. Only a placeholder neither describes
        // falls back to the Loom-unit box, which must not take the deck-size
        // EMU scale a second time.
        let layout_box =
            placeholder_key(sp_xml).and_then(|key| layout_box_for(layout_geometry, &key));
        let (x, y, width, height, derived) = if sp_xml.contains("<a:off") {
            (x, y, width, height, true)
        } else if let Some((lx, ly, lw, lh)) = layout_box {
            (lx, ly, lw, lh, true)
        } else {
            let (bx, by, bw, bh) = placeholder_box(&element_type);
            (bx, by, bw, bh, false)
        };
        let id = extract_attr(sp_xml, "name").unwrap_or_else(|| format!("shape-{elem_counter}"));
        elem_counter += 1;
        // A placeholder with no alignment of its own inherits its layout's
        // (a title slide's subtitle is centred there, #137).
        let inherited_align =
            placeholder_key(sp_xml).and_then(|key| inherited_alignment(layout_alignments, &key));
        let mut style = parse_shape_style(sp_xml, &element_type, inherited_align);
        let mut runs = parse_shape_runs(sp_xml);
        if runs.len() > 1 {
            style.font_size_pt = None;
            style.bold = None;
            style.italic = false;
            style.underline = false;
            style.strikethrough = false;
            style.color = None;
            style.font_family = None;
        }

        // Bullet levels and glyphs: keep them in the structured paragraph
        // model, rendered as list text (`• ` with two-space indents). Runs
        // carry raw text, so prefix them to match, or drop them (list_text).
        let parsed_paragraphs = parse_shape_paragraphs(sp_xml, &element_type);
        let has_list = text.trim().is_empty()
            || parsed_paragraphs
                .iter()
                .any(|paragraph| paragraph.style != ListStyle::None || paragraph.indent_level > 0);
        let (content, paragraphs) = if has_list && !text.trim().is_empty() {
            let formatted = format_list_paragraphs(&parsed_paragraphs);
            if formatted != text {
                match crate::list_text::prefix_runs_for_paragraphs(&runs, &parsed_paragraphs) {
                    Some(prefixed) => runs = prefixed,
                    None => runs.clear(),
                }
                (formatted, parsed_paragraphs)
            } else {
                (text, parsed_paragraphs)
            }
        } else {
            (text, Vec::new())
        };

        emu_derived.push(derived);
        elements.push(SlideElement {
            id,
            element_type,
            content,
            x,
            y,
            width,
            height,
            rotation_deg,
            action: None,
            style,
            runs,
            effects: None,
            group_id: None,
            locked: false,
            flip_h: false,
            flip_v: false,
            paragraphs,
        });
    }
    (elements, emu_derived)
}

/// What the exporter draws for each element type when nothing overrides it:
/// `(size pt, bold, centred, fill, text colours)`. A value read from a file that
/// matches this is not a style, so a deck we exported imports unstyled.
fn type_defaults(
    kind: &ElementType,
) -> (
    f32,
    bool,
    bool,
    Option<&'static str>,
    &'static [&'static str],
) {
    match kind {
        ElementType::Title => (27.43, true, true, None, &["1D1D1F", "F5F5F7"]),
        ElementType::Subtitle => (16.0, false, false, None, &["6E6E73", "F5F5F7"]),
        ElementType::StatCard => (22.86, true, true, Some("0071E3"), &["FFFFFF"]),
        ElementType::ShapeRectangle => (16.0, false, false, Some("E6F0FC"), &["1D1D1F"]),
        ElementType::ShapeCircle => (16.0, false, false, Some("E3F6EF"), &["1D1D1F"]),
        ElementType::ShapeRoundedRect
        | ElementType::ShapeArrowRight
        | ElementType::ShapeCallout => (16.0, false, true, Some("E6F0FC"), &["1D1D1F"]),
        _ => (16.0, false, false, None, &["1D1D1F", "F5F5F7"]),
    }
}

/// The first `<a:srgbClr val=...>` inside `xml`, as `#RRGGBB`.
pub(crate) fn first_srgb(xml: &str) -> Option<String> {
    let pos = xml.find("<a:srgbClr")?;
    let tag = &xml[pos..pos + xml[pos..].find('>')?];
    let value = extract_attr(tag, "val")?;
    (value.len() == 6 && value.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| format!("#{}", value.to_ascii_uppercase()))
}

/// The first explicit latin typeface in a shape, skipping PowerPoint's theme
/// references (`+mj-lt`, `+mn-lt`, ...). The editor styles one element at a
/// time, so the first run/default that sets a family names it; this covers
/// `a:rPr`, `a:defRPr` and `a:endParaRPr`, so an empty text object keeps its
/// family too.
fn first_run_family(sp_xml: &str) -> Option<String> {
    let mut cursor = 0usize;
    while let Some(pos) = find_tag_start(&sp_xml[cursor..], "a:latin") {
        let start = cursor + pos;
        let Some(tag_end) = sp_xml[start..].find('>') else {
            break;
        };
        let tag = &sp_xml[start..=start + tag_end];
        if let Some(typeface) = extract_attr(tag, "typeface") {
            let typeface = xml_unescape(&typeface);
            if !typeface.trim_start().starts_with('+') {
                if let Ok(family) = crate::normalize_font_family(&typeface) {
                    return Some(family);
                }
            }
        }
        cursor = start + tag_end + 1;
    }
    None
}

/// Size, weight, italics, colours and alignment a shape sets itself, beyond
/// what its type already draws. `inherited_align` is the layout placeholder's
/// alignment, used only when the shape sets none of its own.
fn parse_shape_style(
    sp_xml: &str,
    kind: &ElementType,
    inherited_align: Option<TextAlign>,
) -> ElementStyle {
    let (default_pt, default_bold, default_centred, default_fill, default_inks) =
        type_defaults(kind);
    let mut style = ElementStyle::default();
    if let Some(pos) = find_tag_start(sp_xml, "a:rPr") {
        let end = sp_xml[pos..]
            .find("</a:rPr>")
            .map_or(sp_xml.len(), |e| pos + e);
        let tag_end = sp_xml[pos..].find('>').map_or(end, |e| pos + e);
        let tag = &sp_xml[pos..tag_end];
        if let Some(size) = extract_attr(tag, "sz").and_then(|v| v.parse::<f32>().ok()) {
            let pt = size / 100.0;
            if (pt - default_pt).abs() > 0.5 && (6.0..=200.0).contains(&pt) {
                style.font_size_pt = Some(pt);
            }
        }
        if let Some(bold) = extract_attr(tag, "b") {
            let on = bold == "1" || bold == "true";
            if on != default_bold {
                style.bold = Some(on);
            }
        }
        style.italic = matches!(extract_attr(tag, "i").as_deref(), Some("1" | "true"));
        style.underline = extract_attr(tag, "u").is_some_and(|v| v != "none");
        style.strikethrough = extract_attr(tag, "strike").is_some_and(|v| v != "noStrike");
        if let Some(color) = first_srgb(&sp_xml[pos..end]) {
            if !default_inks
                .iter()
                .any(|ink| color.trim_start_matches('#').eq_ignore_ascii_case(ink))
            {
                style.color = Some(color);
            }
        }
    }
    // The run's explicit latin typeface is the element's family. Theme
    // references (+mj-lt, +mn-lt, ...) describe the deck's theme instead, so an
    // element that never set a family stays unset.
    style.font_family = first_run_family(sp_xml);
    // The text body's vertical anchor; absent, `ctr` or an anchor this model
    // does not have (`just`, `dist`) keeps the centred default.
    if let Some(pos) = find_tag_start(sp_xml, "a:bodyPr") {
        let tag_end = sp_xml[pos..].find('>').map_or(sp_xml.len(), |e| pos + e);
        match extract_attr(&sp_xml[pos..tag_end], "anchor").as_deref() {
            Some("t") => style.vertical_anchor = VerticalAnchor::Top,
            Some("b") => style.vertical_anchor = VerticalAnchor::Bottom,
            _ => {}
        }
    }
    let explicit_align = find_tag_start(sp_xml, "a:pPr").and_then(|pos| {
        let tag_end = sp_xml[pos..].find('>').map_or(sp_xml.len(), |e| pos + e);
        match extract_attr(&sp_xml[pos..tag_end], "algn").as_deref() {
            Some("l") => Some(TextAlign::Left),
            Some("ctr") => Some(TextAlign::Center),
            Some("r") => Some(TextAlign::Right),
            _ => None,
        }
    });
    if let Some(align) = explicit_align.or(inherited_align) {
        if (align == TextAlign::Center) != default_centred || align == TextAlign::Right {
            style.align = Some(align);
        }
    }
    // The shape's own fill is the solid fill in its shape properties, before any outline.
    if let Some(start) = find_tag_start(sp_xml, "p:spPr") {
        let end = sp_xml[start..]
            .find("</p:spPr>")
            .map_or(sp_xml.len(), |e| start + e);
        let props = &sp_xml[start..end];
        let before_outline = props.find("<a:ln").map_or(props, |ln| &props[..ln]);
        if let Some(pos) = before_outline.find("<a:solidFill>") {
            if let Some(fill) = first_srgb(&before_outline[pos..]) {
                let is_default = default_fill
                    .is_some_and(|d| fill.trim_start_matches('#').eq_ignore_ascii_case(d));
                if !is_default {
                    style.fill = Some(fill);
                }
            }
        } else if *kind == ElementType::ShapeLine {
            if let Some(ln_pos) = props.find("<a:ln") {
                let ln_end = props[ln_pos..]
                    .find("</a:ln>")
                    .map_or(props.len(), |e| ln_pos + e);
                let ln_xml = &props[ln_pos..ln_end];
                if let Some(fill_pos) = ln_xml.find("<a:solidFill>") {
                    if let Some(stroke) = first_srgb(&ln_xml[fill_pos..]) {
                        style.fill = Some(stroke);
                    }
                }
            }
        } else if find_tag_start(before_outline, "a:noFill").is_some()
            && matches!(
                kind,
                ElementType::ShapeRectangle
                    | ElementType::ShapeCircle
                    | ElementType::StatCard
                    | ElementType::ShapeRoundedRect
                    | ElementType::ShapeArrowRight
                    | ElementType::ShapeCallout
            )
        {
            style.no_fill = true;
        }
    }
    style
}

fn parse_shape_runs(sp_xml: &str) -> Vec<crate::StyledTextRun> {
    let mut runs = Vec::new();
    let mut p_cursor = 0usize;
    let mut first_para = true;
    while let Some(p_start_rel) = sp_xml[p_cursor..].find("<a:p>") {
        let p_start = p_cursor + p_start_rel;
        let Some(p_end_rel) = sp_xml[p_start..].find("</a:p>") else {
            break;
        };
        let p_xml = &sp_xml[p_start..p_start + p_end_rel];
        p_cursor = p_start + p_end_rel + "</a:p>".len();

        if !first_para {
            runs.push(crate::StyledTextRun::plain("\n"));
        }
        first_para = false;

        let mut r_cursor = 0usize;
        loop {
            let next_r = p_xml[r_cursor..].find("<a:r>").map(|p| r_cursor + p);
            let next_fld = find_tag_start(&p_xml[r_cursor..], "a:fld").map(|p| r_cursor + p);
            let (is_fld, tag_start) = match (next_r, next_fld) {
                (Some(r), Some(f)) if f < r => (true, f),
                (Some(r), _) => (false, r),
                (None, Some(f)) => (true, f),
                (None, None) => break,
            };
            let close_tag = if is_fld { "</a:fld>" } else { "</a:r>" };
            let Some(end_rel) = p_xml[tag_start..].find(close_tag) else {
                break;
            };
            let r_xml = &p_xml[tag_start..tag_start + end_rel];
            r_cursor = tag_start + end_rel + close_tag.len();

            if is_fld {
                if let Some(ts) = r_xml.find("<a:t>") {
                    let after_open = ts + "<a:t>".len();
                    if let Some(te_rel) = r_xml[after_open..].find("</a:t>") {
                        let text = xml_unescape(&r_xml[after_open..after_open + te_rel]);
                        if !text.is_empty() {
                            runs.push(crate::StyledTextRun::plain(text));
                        }
                    }
                }
                continue;
            }

            let Some(t_start) = r_xml.find("<a:t>") else {
                continue;
            };
            let Some(t_end) = r_xml[t_start..].find("</a:t>") else {
                continue;
            };
            let raw_text = &r_xml[t_start + "<a:t>".len()..t_start + t_end];
            let text = xml_unescape(raw_text);
            if text.is_empty() {
                continue;
            }

            let rpr_xml = find_tag_start(r_xml, "a:rPr")
                .and_then(|pos| {
                    let slice = &r_xml[pos..];
                    slice
                        .find("</a:rPr>")
                        .or_else(|| slice.find("/>"))
                        .map(|end| &slice[..end])
                })
                .unwrap_or("");

            let font_size_pt = extract_attr(rpr_xml, "sz")
                .and_then(|v| v.parse::<f32>().ok())
                .map(|h| h / 100.0);
            let bold = extract_attr(rpr_xml, "b").map(|v| v == "1" || v == "true");
            let italic = extract_attr(rpr_xml, "i").map(|v| v == "1" || v == "true");
            let underline = extract_attr(rpr_xml, "u").map(|v| v != "none");
            let strikethrough = extract_attr(rpr_xml, "strike").map(|v| v != "noStrike");
            let color = extract_attr(rpr_xml, "val")
                .filter(|v| v.len() == 6 && v.bytes().all(|b| b.is_ascii_hexdigit()))
                .map(|v| format!("#{}", v.to_ascii_uppercase()));
            let font_family = extract_attr(rpr_xml, "typeface")
                .and_then(|raw| crate::normalize_font_family(&raw).ok());

            runs.push(crate::StyledTextRun {
                text,
                font_family,
                font_size_pt,
                bold,
                italic,
                underline,
                strikethrough,
                color,
            });
        }
    }
    let normalized = crate::rich_text::normalize_runs(runs);
    let joined: String = normalized.iter().map(|r| r.text.as_str()).collect();
    if joined.trim_end_matches('\n') != parse_txbody_text(sp_xml).trim_end_matches('\n') {
        return Vec::new();
    }
    if normalized.len() <= 1
        && normalized.first().map_or(true, |r| {
            !r.underline.unwrap_or(false) && !r.strikethrough.unwrap_or(false)
        })
    {
        return Vec::new();
    }
    normalized
}

#[cfg(test)]
pub(crate) fn parse_shape_style_for_tests(sp_xml: &str, kind: &ElementType) -> ElementStyle {
    parse_shape_style(sp_xml, kind, None)
}

/// Parses `.rels` XML mapping Relationship ID (`rId...`) to target archive path.
#[allow(dead_code)]
fn parse_rels(rels_xml: &str) -> BTreeMap<String, String> {
    parse_rels_typed(rels_xml, "ppt/slides")
        .into_iter()
        .map(|(id, (target, _))| (id, target))
        .collect()
}

/// Parses `.rels` XML mapping Relationship ID to (target archive path, type).
/// `base` is the folder of the part that owns the relationships.
pub(crate) fn parse_rels_typed(rels_xml: &str, base: &str) -> BTreeMap<String, (String, String)> {
    let rels_xml = normalize_pptx_prefixes(rels_xml);
    let mut map = BTreeMap::new();
    let mut cursor = 0usize;
    while let Some(rel_pos) = rels_xml[cursor..].find("<Relationship") {
        let start = cursor + rel_pos;
        let Some(end) = rels_xml[start..].find('>') else {
            break;
        };
        let tag = &rels_xml[start..=start + end];
        cursor = start + end + 1;

        if let (Some(id), Some(target)) = (extract_attr(tag, "Id"), extract_attr(tag, "Target")) {
            // Target is typically "../media/image1.png" -> normalize to "ppt/media/image1.png"
            let normalized = normalize_package_path(&if target.starts_with('/') {
                target.trim_start_matches('/').to_string()
            } else {
                format!("{base}/{target}")
            });
            let kind = extract_attr(tag, "Type").unwrap_or_default();
            map.insert(id, (normalized, kind));
        }
    }
    map
}

/// Parses `<p:pic>` shapes from slide XML into picture [`SlideElement`]s.
fn parse_slide_pictures(
    slide_xml: &str,
    rids: &BTreeMap<String, String>,
    archive: &PackageArchive,
    doc: &mut PresentationDocument,
) -> Vec<SlideElement> {
    let mut elements = Vec::new();
    let mut pic_cursor = 0usize;
    let mut pic_counter = 1u32;

    while let Some(pic_rel) = find_tag_start(&slide_xml[pic_cursor..], "p:pic") {
        let pic_start = pic_cursor + pic_rel;
        let Some(pic_close) = slide_xml[pic_start..].find("</p:pic>") else {
            break;
        };
        let pic_xml = &slide_xml[pic_start..pic_start + pic_close + "</p:pic>".len()];
        pic_cursor = pic_start + pic_close + "</p:pic>".len();

        let (x, y, width, height, rotation_deg) = parse_xfrm(pic_xml);

        // Find r:embed="rId..."
        // From the blip on: a clip's `p14:media` also has an `r:embed`.
        let blip = &pic_xml[pic_xml.find("<a:blip").unwrap_or(0)..];
        let Some(rid) = extract_attr(blip, "r:embed") else {
            continue;
        };
        let Some(target_path) = rids.get(&rid) else {
            continue;
        };

        // Read image bytes from archive
        let Some(img_bytes) = archive.get(target_path) else {
            continue;
        };
        let name = target_path
            .rsplit('/')
            .next()
            .unwrap_or("picture")
            .to_string();

        if let Ok(asset) = ImageAsset::from_bytes(&name, img_bytes.to_vec()) {
            let asset_id = asset.id.clone();
            doc.assets.insert(asset_id.clone(), asset);
            let effects = crate::pptx_media::clip_in(pic_xml, rids, archive).map(|clip| {
                let effects = crate::ElementEffects {
                    media: Some(clip.id.clone()),
                    ..Default::default()
                };
                doc.media.insert(clip.id.clone(), clip);
                effects
            });

            let id =
                extract_attr(pic_xml, "name").unwrap_or_else(|| format!("picture-{pic_counter}"));
            pic_counter += 1;

            elements.push(SlideElement {
                id,
                element_type: ElementType::Picture,
                content: asset_id,
                x,
                y,
                width,
                height,
                rotation_deg,
                action: None,

                style: Default::default(),
                runs: Vec::new(),
                effects,
                group_id: None,
                locked: false,
                flip_h: false,
                flip_v: false,
                paragraphs: Vec::new(),
            });
        }
    }
    elements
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::export_pptx;
    use loom_objects::chart::{Chart, ChartSeries, ChartType};
    use loom_objects::Table;

    #[test]
    fn numeric_character_references_and_paragraph_defaults_name_fonts() {
        assert_eq!(xml_unescape("&#71;eorgia"), "Georgia");
        assert_eq!(xml_unescape("&#x47;eorgia"), "Georgia");
        assert_eq!(xml_unescape("&amp;#71;"), "&#71;", "decode once only");
        assert_eq!(
            xml_unescape("&unknown;"),
            "&unknown;",
            "unknown stays literal"
        );

        let ending = r#"<p:sp><p:txBody><a:p><a:endParaRPr lang="en-US"><a:latin typeface="Georgia"/></a:endParaRPr></a:p></p:txBody></p:sp>"#;
        assert_eq!(
            first_run_family(ending).as_deref(),
            Some("Georgia"),
            "an empty object's end-paragraph properties name its family"
        );
        let default = r#"<p:sp><p:txBody><a:p><a:pPr algn="ctr"><a:defRPr sz="2400"><a:latin typeface="Aptos"/></a:defRPr></a:pPr></a:p></p:txBody></p:sp>"#;
        assert_eq!(
            first_run_family(default).as_deref(),
            Some("Aptos"),
            "a paragraph default run property names the element's family"
        );
        let numeric = r#"<a:r><a:rPr><a:latin typeface="&#71;eorgia"/></a:rPr></a:r>"#;
        assert_eq!(
            first_run_family(numeric).as_deref(),
            Some("Georgia"),
            "a numeric reference names the same font"
        );
    }

    #[test]
    fn morph_transition_is_reported_as_omitted() {
        let mut archive = PackageArchive::new();
        archive
            .add(
                "ppt/slides/slide1.xml",
                br#"<p:sld xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:p14="http://schemas.microsoft.com/office/powerpoint/2010/main"><p:transition><p14:morph/></p:transition></p:sld>"#.to_vec(),
            )
            .expect("slide part");

        let warnings =
            inspect_pptx_unsupported(&archive.to_bytes().expect("pptx archive")).expect("inspect");
        assert_eq!(
            warnings,
            vec!["PowerPoint slide transitions are not supported and will be omitted."]
        );
    }

    #[test]
    fn test_import_pptx_deck_with_tables_and_charts() {
        let mut doc = PresentationDocument::new("deck-test", "Comprehensive Deck");
        doc.slides.clear();

        // Slide 1: Title and body text
        let mut s1 = Slide::new("slide-1", "Executive Summary", "cover");
        s1.add_element(SlideElement {
            id: "title-1".to_string(),
            element_type: ElementType::Title,
            content: "Executive Summary".to_string(),
            x: 40.0,
            y: 20.0,
            width: 920.0,
            height: 60.0,
            rotation_deg: 0.0,
            action: None,

            style: Default::default(),
            runs: Vec::new(),
            effects: None,
            group_id: None,
            locked: false,
            flip_h: false,
            flip_v: false,
            paragraphs: Vec::new(),
        });
        s1.add_element(SlideElement {
            id: "body-1".to_string(),
            element_type: ElementType::BodyText,
            content: "Strong revenue growth in Q3".to_string(),
            x: 40.0,
            y: 120.0,
            width: 800.0,
            height: 200.0,
            rotation_deg: 0.0,
            action: None,

            style: Default::default(),
            runs: Vec::new(),
            effects: None,
            group_id: None,
            locked: false,
            flip_h: false,
            flip_v: false,
            paragraphs: Vec::new(),
        });
        doc.slides.push(s1);

        // Slide 2: Table
        let mut s2 = Slide::new("slide-2", "Financial Breakdown", "content");
        let mut table = Table::new(3, 2);
        table.set_cell_text(0, 0, "Quarter");
        table.set_cell_text(0, 1, "Revenue");
        table.set_cell_text(1, 0, "Q1");
        table.set_cell_text(1, 1, "$1.2M");
        table.set_cell_text(2, 0, "Q2");
        table.set_cell_text(2, 1, "$1.5M");
        let table_elem = SlideElement::new_table("tbl-1", 50.0, 80.0, 600.0, 300.0, table);
        s2.add_element(table_elem);
        doc.slides.push(s2);

        // Slide 3: Chart
        let mut s3 = Slide::new("slide-3", "Performance Chart", "content");
        let chart = Chart::from_data(
            "chart-perf",
            Some("Q3 Growth".to_string()),
            ChartType::Bar,
            vec!["Product A".to_string(), "Product B".to_string()],
            vec![ChartSeries {
                name: "Units".to_string(),
                values: vec![450.0, 600.0],
                color: None,
            }],
        );
        let chart_elem = SlideElement::new_chart("chart-1", 60.0, 90.0, 500.0, 320.0, chart);
        s3.add_element(chart_elem);
        doc.slides.push(s3);

        // Export to PPTX
        let session = crate::PresentationSession::new(doc);
        let pptx_bytes = export_pptx(&session).expect("export pptx");

        // Import back
        let imported = import_pptx(&pptx_bytes).expect("import pptx");
        assert_eq!(imported.slides.len(), 3);
        assert_eq!(imported.slides[0].title, "Executive Summary");
        assert_eq!(imported.slides[1].title, "Financial Breakdown");
        assert_eq!(imported.slides[2].title, "Performance Chart");

        // Verify table in slide 2
        let imp_tbl_elem = imported.slides[1]
            .elements
            .iter()
            .find(|e| e.element_type == ElementType::Table)
            .expect("table element must be present in slide 2");
        let imp_tbl = imp_tbl_elem.table().expect("table must deserialize");
        assert_eq!(imp_tbl.cell_text(0, 0).as_deref(), Some("Quarter"));
        assert_eq!(imp_tbl.cell_text(1, 1).as_deref(), Some("$1.2M"));

        // Verify chart in slide 3
        let imp_chart_elem = imported.slides[2]
            .elements
            .iter()
            .find(|e| e.element_type == ElementType::Chart)
            .expect("chart element must be present in slide 3");
        let imp_chart = imp_chart_elem.chart().expect("chart must deserialize");
        assert_eq!(imp_chart.title.as_deref(), Some("Q3 Growth"));
        assert_eq!(imp_chart.chart_type, ChartType::Bar);
        assert_eq!(imp_chart.series[0].values, vec![450.0, 600.0]);
    }

    #[test]
    fn test_import_pptx_with_picture() {
        let mut image = image::RgbaImage::new(10, 10);
        for pixel in image.pixels_mut() {
            *pixel = image::Rgba([100, 150, 200, 255]);
        }
        let mut png_bytes = Vec::new();
        image::DynamicImage::ImageRgba8(image)
            .write_to(
                &mut std::io::Cursor::new(&mut png_bytes),
                image::ImageFormat::Png,
            )
            .expect("encode png");

        let mut doc = PresentationDocument::new("deck-pic", "Picture Deck");
        doc.slides.clear();

        let asset = ImageAsset::from_bytes("test_thumb.png", png_bytes).expect("asset");
        let asset_id = asset.id.clone();
        doc.assets.insert(asset_id.clone(), asset);

        let mut s = Slide::new("slide-pic", "Visual Slide", "content");
        s.add_element(SlideElement {
            id: "pic-1".to_string(),
            element_type: ElementType::Picture,
            content: asset_id.clone(),
            x: 100.0,
            y: 100.0,
            width: 300.0,
            height: 200.0,
            rotation_deg: 0.0,
            action: None,

            style: Default::default(),
            runs: Vec::new(),
            effects: None,
            group_id: None,
            locked: false,
            flip_h: false,
            flip_v: false,
            paragraphs: Vec::new(),
        });
        doc.slides.push(s);

        let session = crate::PresentationSession::new(doc);
        let pptx_bytes = export_pptx(&session).expect("export pptx");
        let imported = import_pptx(&pptx_bytes).expect("import pptx");

        assert_eq!(imported.slides.len(), 1);
        let pic_elem = imported.slides[0]
            .elements
            .iter()
            .find(|e| e.element_type == ElementType::Picture)
            .expect("picture element must be present");
        assert!(imported.assets.contains_key(&pic_elem.content));
    }

    #[test]
    fn placeholders_without_geometry_do_not_collapse_into_one_box() {
        let slide = concat!(
            "<p:sld><p:cSld><p:spTree>",
            "<p:sp><p:nvSpPr><p:cNvPr id=\"2\" name=\"Title 1\"/><p:cNvSpPr/><p:nvPr><p:ph type=\"ctrTitle\"/></p:nvPr></p:nvSpPr>",
            "<p:spPr/><p:txBody><a:p><a:r><a:t>Quarterly review</a:t></a:r></a:p></p:txBody></p:sp>",
            "<p:sp><p:nvSpPr><p:cNvPr id=\"3\" name=\"Subtitle 2\"/><p:cNvSpPr/><p:nvPr><p:ph type=\"subTitle\" idx=\"1\"/></p:nvPr></p:nvSpPr>",
            "<p:spPr/><p:txBody><a:p><a:r><a:t>Prepared by the team</a:t></a:r></a:p></p:txBody></p:sp>",
            "</p:spTree></p:cSld></p:sld>"
        );
        let (elements, emu_derived) = parse_slide_shapes(slide, &BTreeMap::new(), &BTreeMap::new());
        assert_eq!(emu_derived, vec![false, false]);
        assert_eq!(elements.len(), 2);
        let (title, subtitle) = (&elements[0], &elements[1]);
        assert!(title.width > 600.0 && title.height > 60.0, "{title:?}");
        assert!(
            subtitle.y >= title.y + title.height,
            "the subtitle sits below the title, not on it"
        );
    }

    #[test]
    fn roundtrip_line_decorations_fld_and_aspect_ratio() {
        let mut doc = PresentationDocument::new("d", "Deck");
        doc.aspect_ratio_wide = false;
        doc.slides[0].elements.push(SlideElement {
            id: "line-1".to_string(),
            element_type: ElementType::ShapeLine,
            content: String::new(),
            x: 50.0,
            y: 50.0,
            width: 200.0,
            height: 4.0,
            rotation_deg: 0.0,
            action: None,
            style: ElementStyle::default(),
            runs: Vec::new(),
            effects: None,
            group_id: None,
            locked: false,
            flip_h: false,
            flip_v: false,
            paragraphs: Vec::new(),
        });
        doc.slides[0].elements.push(SlideElement {
            id: "deco-1".to_string(),
            element_type: ElementType::BodyText,
            content: "Decorated".to_string(),
            x: 50.0,
            y: 100.0,
            width: 200.0,
            height: 40.0,
            rotation_deg: 0.0,
            action: None,
            style: ElementStyle {
                underline: true,
                strikethrough: true,
                ..Default::default()
            },
            runs: Vec::new(),
            effects: None,
            group_id: None,
            locked: false,
            flip_h: false,
            flip_v: false,
            paragraphs: Vec::new(),
        });
        let session = crate::PresentationSession::new(doc);
        let bytes = crate::pptx_export::export_pptx(&session).expect("export");
        let imported = import_pptx(&bytes).expect("import");
        assert!(!imported.aspect_ratio_wide);
        assert!(imported.slides[0]
            .elements
            .iter()
            .any(|e| e.element_type == ElementType::ShapeLine));
        let deco = imported.slides[0]
            .elements
            .iter()
            .find(|e| e.content == "Decorated")
            .expect("deco");
        assert!(deco.style.underline && deco.style.strikethrough);

        // <a:fld> in document order between two styled <a:r> runs
        let sp = "<p:sp><p:txBody><a:p><a:r><a:rPr b=\"1\"/><a:t>A </a:t></a:r><a:fld><a:t>1</a:t></a:fld><a:r><a:rPr i=\"1\"/><a:t> B</a:t></a:r></a:p></p:txBody></p:sp>";
        let runs = parse_shape_runs(sp);
        let joined: String = runs.iter().map(|r| r.text.as_str()).collect();
        assert_eq!(joined, "A 1 B");

        // Malformed <a:fld> with inverted tags reaches parse_shape_runs and does not panic
        let malformed_fld =
            "<p:sp><p:txBody><a:p><a:fld></a:t><a:t>X</a:fld></a:p></p:txBody></p:sp>";
        assert!(parse_shape_runs(malformed_fld).is_empty());

        // Line stroke color survives export/import
        let mut doc2 = PresentationDocument::new("d2", "LineColor");
        doc2.slides[0].elements.push(SlideElement {
            id: "l-red".to_string(),
            element_type: ElementType::ShapeLine,
            content: String::new(),
            x: 100.0,
            y: 100.0,
            width: 300.0,
            height: 4.0,
            rotation_deg: 0.0,
            action: None,
            style: ElementStyle {
                fill: Some("#FF0000".to_string()),
                ..Default::default()
            },
            runs: Vec::new(),
            effects: None,
            group_id: None,
            locked: false,
            flip_h: false,
            flip_v: false,
            paragraphs: Vec::new(),
        });
        let s2 = crate::PresentationSession::new(doc2);
        let b2 = crate::pptx_export::export_pptx(&s2).expect("export2");
        let imp2 = import_pptx(&b2).expect("import2");
        let line = imp2.slides[0]
            .elements
            .iter()
            .find(|e| e.element_type == ElementType::ShapeLine)
            .expect("line");
        assert_eq!(line.style.fill.as_deref(), Some("#FF0000"));
    }

    fn pptx_archive(parts: &[(&str, &str)]) -> Vec<u8> {
        let mut archive = PackageArchive::new();
        for (path, xml) in parts {
            archive.add(path, xml.as_bytes().to_vec()).expect("part");
        }
        archive.to_bytes().expect("archive bytes")
    }

    const PRESENTATION_4X3: &str =
        "<p:presentation><p:sldSz cx=\"9144000\" cy=\"6858000\"/></p:presentation>";
    const PRESENTATION_16X9: &str =
        "<p:presentation><p:sldSz cx=\"12192000\" cy=\"6858000\"/></p:presentation>";

    /// A title+body slide whose placeholders carry no geometry of their own.
    const PLACEHOLDER_SLIDE: &str = concat!(
        "<p:sld><p:cSld><p:spTree>",
        "<p:sp><p:nvSpPr><p:cNvPr id=\"2\" name=\"Title 1\"/><p:nvPr><p:ph type=\"ctrTitle\"/></p:nvPr></p:nvSpPr>",
        "<p:spPr/><p:txBody><a:p><a:r><a:t>Hello</a:t></a:r></a:p></p:txBody></p:sp>",
        "<p:sp><p:nvSpPr><p:cNvPr id=\"3\" name=\"Body 2\"/><p:nvPr><p:ph type=\"body\" idx=\"1\"/></p:nvPr></p:nvSpPr>",
        "<p:spPr/><p:txBody>",
        "<a:p><a:pPr lvl=\"0\"><a:buChar char=\"\\u{2022}\"/></a:pPr><a:r><a:t>one</a:t></a:r></a:p>",
        "<a:p><a:pPr lvl=\"1\"><a:buChar char=\"\\u{2022}\"/></a:pPr><a:r><a:t>two</a:t></a:r></a:p>",
        "<a:p><a:pPr lvl=\"0\"><a:buChar char=\"\\u{2022}\"/></a:pPr><a:r><a:t>three</a:t></a:r></a:p>",
        "</p:txBody></p:sp>",
        "</p:spTree></p:cSld></p:sld>"
    );

    const SLIDE_RELS: &str = "<Relationships>\
        <Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideLayout\" Target=\"../slideLayouts/slideLayout1.xml\"/>\
        <Relationship Id=\"rId2\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/notesSlide\" Target=\"../notesSlides/./notesSlide1.xml\"/>\
        </Relationships>";

    /// Layout describes only the title; the master describes the body.
    /// 4:3 title (457200 EMU = 37.5 units, scaled by 1000/750) lands at x=50,
    /// w=900; the master body lands at x=75, w=850.
    const LAYOUT_4X3: &str = concat!(
        "<p:sldLayout><p:cSld><p:spTree>",
        "<p:sp><p:nvSpPr><p:nvPr><p:ph type=\"ctrTitle\"/></p:nvPr></p:nvSpPr>",
        "<p:spPr><a:xfrm><a:off x=\"457200\" y=\"274320\"/><a:ext cx=\"8229600\" cy=\"1143000\"/></a:xfrm></p:spPr></p:sp>",
        "</p:spTree></p:cSld></p:sldLayout>"
    );
    const MASTER_4X3: &str = concat!(
        "<p:sldMaster><p:cSld><p:spTree>",
        "<p:sp><p:nvSpPr><p:nvPr><p:ph type=\"body\" idx=\"1\"/></p:nvPr></p:nvSpPr>",
        "<p:spPr><a:xfrm><a:off x=\"685800\" y=\"1828800\"/><a:ext cx=\"7772400\" cy=\"3657600\"/></a:xfrm></p:spPr></p:sp>",
        "</p:spTree></p:cSld></p:sldMaster>"
    );
    const LAYOUT_RELS: &str = "<Relationships><Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideMaster\" Target=\"../slideMasters/slideMaster1.xml\"/></Relationships>";

    const NOTES_SLIDE: &str = concat!(
        "<p:notes><p:cSld><p:spTree>",
        "<p:sp><p:nvSpPr><p:nvPr><p:ph type=\"sldImg\"/></p:nvPr></p:nvSpPr><p:spPr/></p:sp>",
        "<p:sp><p:nvSpPr><p:nvPr><p:ph type=\"body\" idx=\"1\"/></p:nvPr></p:nvSpPr>",
        "<p:spPr/><p:txBody><a:p><a:r><a:t>Speaker notes here</a:t></a:r></a:p></p:txBody></p:sp>",
        "</p:spTree></p:cSld></p:notes>"
    );

    fn approx(actual: f32, expected: f32) -> bool {
        (actual - expected).abs() < 1.0
    }

    #[test]
    fn four_by_three_placeholders_take_layout_and_master_geometry_once_scaled() {
        let bytes = pptx_archive(&[
            ("ppt/presentation.xml", PRESENTATION_4X3),
            ("ppt/slides/slide1.xml", PLACEHOLDER_SLIDE),
            ("ppt/slides/_rels/slide1.xml.rels", SLIDE_RELS),
            ("ppt/slideLayouts/slideLayout1.xml", LAYOUT_4X3),
            ("ppt/slideLayouts/_rels/slideLayout1.xml.rels", LAYOUT_RELS),
            ("ppt/slideMasters/slideMaster1.xml", MASTER_4X3),
            ("ppt/notesSlides/notesSlide1.xml", NOTES_SLIDE),
        ]);
        let doc = import_pptx(&bytes).expect("import 4:3 deck");
        assert!(!doc.aspect_ratio_wide);
        let slide = &doc.slides[0];
        let title = slide
            .elements
            .iter()
            .find(|element| element.element_type == ElementType::Title)
            .expect("title element");
        assert!(
            approx(title.x, 50.0) && approx(title.width, 900.0),
            "4:3 layout title must land near x=50 w=900, not the double-scaled fallback x=80 w=1173; got x={} w={}",
            title.x,
            title.width
        );
        let body = slide
            .elements
            .iter()
            .find(|element| element.element_type == ElementType::BodyText)
            .expect("body element");
        assert!(
            approx(body.x, 75.0) && approx(body.width, 850.0),
            "body must take the master box scaled once (x=75 w=850); got x={} w={}",
            body.x,
            body.width
        );
        assert_eq!(slide.speaker_notes, "Speaker notes here");
        let levels: Vec<(u8, ListStyle)> = body
            .paragraphs
            .iter()
            .map(|paragraph| (paragraph.indent_level, paragraph.style))
            .collect();
        assert_eq!(
            levels,
            vec![
                (0, ListStyle::Bullet),
                (1, ListStyle::Bullet),
                (0, ListStyle::Bullet)
            ]
        );
        assert_eq!(body.content, "\u{2022} one\n  \u{2022} two\n\u{2022} three");
    }

    #[test]
    fn sixteen_by_nine_title_takes_layout_geometry() {
        // 16:9 layout title at 609600 EMU by 10972800 EMU is 50 by 900 units.
        let layout = concat!(
            "<p:sldLayout><p:cSld><p:spTree>",
            "<p:sp><p:nvSpPr><p:nvPr><p:ph type=\"title\"/></p:nvPr></p:nvSpPr>",
            "<p:spPr><a:xfrm><a:off x=\"609600\" y=\"274320\"/><a:ext cx=\"10972800\" cy=\"1143000\"/></a:xfrm></p:spPr></p:sp>",
            "</p:spTree></p:cSld></p:sldLayout>"
        );
        let slide = concat!(
            "<p:sld><p:cSld><p:spTree>",
            "<p:sp><p:nvSpPr><p:cNvPr id=\"2\" name=\"Title 1\"/><p:nvPr><p:ph type=\"ctrTitle\"/></p:nvPr></p:nvSpPr>",
            "<p:spPr/><p:txBody><a:p><a:r><a:t>Hello</a:t></a:r></a:p></p:txBody></p:sp>",
            "</p:spTree></p:cSld></p:sld>"
        );
        let bytes = pptx_archive(&[
            ("ppt/presentation.xml", PRESENTATION_16X9),
            ("ppt/slides/slide1.xml", slide),
            ("ppt/slides/_rels/slide1.xml.rels", SLIDE_RELS),
            ("ppt/slideLayouts/slideLayout1.xml", layout),
        ]);
        let doc = import_pptx(&bytes).expect("import 16:9 deck");
        assert!(doc.aspect_ratio_wide);
        let title = doc.slides[0]
            .elements
            .iter()
            .find(|element| element.element_type == ElementType::Title)
            .expect("title element");
        assert!(
            approx(title.x, 50.0) && approx(title.width, 900.0),
            "16:9 title must follow the layout (x=50 w=900), got x={} w={}",
            title.x,
            title.width
        );
    }

    #[test]
    fn four_by_three_fallback_placeholder_is_not_scaled_twice() {
        let bytes = pptx_archive(&[
            ("ppt/presentation.xml", PRESENTATION_4X3),
            ("ppt/slides/slide1.xml", PLACEHOLDER_SLIDE),
        ]);
        let doc = import_pptx(&bytes).expect("import 4:3 fallback deck");
        let title = doc.slides[0]
            .elements
            .iter()
            .find(|element| element.element_type == ElementType::Title)
            .expect("title element");
        assert_eq!(
            (title.x, title.y, title.width, title.height),
            (60.0, 40.0, 880.0, 110.0),
            "the Loom-unit fallback must stay exactly as placed, never x=80 w=1173"
        );
    }

    #[test]
    fn chart_workbook_embedding_is_not_an_ole_object_but_a_real_one_is() {
        let chart_bytes = pptx_archive(&[
            ("ppt/presentation.xml", PRESENTATION_16X9),
            (
                "ppt/charts/chart1.xml",
                "<c:chart><c:externalData r:id=\"rId1\"/></c:chart>",
            ),
            (
                "ppt/charts/_rels/chart1.xml.rels",
                "<Relationships><Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/package\" Target=\"../embeddings/Microsoft_Excel_Worksheet1.xlsx\"/></Relationships>",
            ),
            ("ppt/embeddings/Microsoft_Excel_Worksheet1.xlsx", "PK dummy"),
        ]);
        let warnings = inspect_pptx_unsupported(&chart_bytes).expect("inspect chart deck");
        assert!(
            !warnings.iter().any(|warning| warning.contains("OLE")),
            "chart-data embeddings must not warn about OLE: {warnings:?}"
        );

        let ole_bytes = pptx_archive(&[
            ("ppt/presentation.xml", PRESENTATION_16X9),
            (
                "ppt/slides/slide1.xml",
                "<p:sld><p:cSld><p:spTree><p:oleObj name=\"Object 1\"/></p:spTree></p:cSld></p:sld>",
            ),
            ("ppt/embeddings/oleObject1.bin", "OLE2 dummy"),
        ]);
        let warnings = inspect_pptx_unsupported(&ole_bytes).expect("inspect OLE deck");
        assert!(
            warnings
                .iter()
                .any(|warning| warning.contains("Embedded OLE objects")),
            "a real OLE object must still warn: {warnings:?}"
        );
    }
}
