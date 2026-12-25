//! Full-deck PowerPoint (`.pptx`) export.
//!
//! The deck's authoring plane (`SLIDE_WIDTH` x `SLIDE_HEIGHT`, 1000 x 562.5) is exactly a
//! 16:9 PowerPoint slide of 12,192,000 x 6,858,000 EMU, so one authoring unit is 12,192 EMU
//! and every element keeps its position, size and rotation. Text sizes follow the editor's
//! type scale (a 840 px wide slide drawn at 14 px body, 20 px heading, 24 px display text is
//! 960 pt wide in PowerPoint, so 1 px = 8/7 pt).
//!
//! Element mapping:
//! * the first `Title` element of a slide becomes the slide's title placeholder; further
//!   `Title` elements, `Subtitle` and `BodyText` become text boxes;
//! * `ShapeRectangle`, `ShapeCircle` (ellipse) and `StatCard` become real `p:sp` shapes
//!   carrying their text;
//! * list paragraphs (the structured `paragraphs` model, or literal `• `/`N. `
//!   text lines) become semantic `<a:pPr lvl>` bullets (`buChar` / `buAutoNum` /
//!   `buNone` for an explicit model `None`), never literal run text;
//! * speaker notes become notes slides, transitions map to PowerPoint transitions
//!   (`Dissolve` -> fade, `Push` -> push; `Morph` has no equivalent and plays as a
//!   dissolve in Loom, so it is written as fade).
//!
//! Element click actions and per-element styling that the model does not have are not
//! written.

use crate::list_text::{format_list_paragraphs, paragraph_prefixes, ListParagraph, ListStyle};
use crate::{
    normalize_angle_degrees, ElementType, PresentationDocument, PresentationSession, Slide,
    SlideElement, TransitionKind, VerticalAnchor, SLIDE_HEIGHT, SLIDE_WIDTH,
};
use loom_package::zip::PackageArchive;
use std::collections::{BTreeMap, BTreeSet};

const EMU_PER_UNIT: f64 = 12_192.0;
/// 1 editor px (on an 840 px wide slide) in hundredths of a point.
const HUNDREDTH_PT_PER_PX: f64 = 800.0 / 7.0;

const NS: &str = "xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\" xmlns:p=\"http://schemas.openxmlformats.org/presentationml/2006/main\"";
const REL_NS: &str = "http://schemas.openxmlformats.org/package/2006/relationships";
const REL_TYPE: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const CT: &str = "application/vnd.openxmlformats-officedocument.presentationml";
const XML_DECL: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n";

const INK: &str = "1D1D1F";
const MUTED: &str = "6E6E73";
const LIGHT_INK: &str = "F5F5F7";
const RECT_FILL: &str = "E6F0FC";
const CIRCLE_FILL: &str = "E3F6EF";
const STAT_FILL: &str = "0071E3";

/// Converts authoring units to EMU.
pub(crate) fn emu(units: f32) -> i64 {
    if units.is_finite() {
        (f64::from(units) * EMU_PER_UNIT).round() as i64
    } else {
        0
    }
}

fn size_hundredths(px: f64) -> i64 {
    (px * HUNDREDTH_PT_PER_PX).round() as i64
}

/// Escapes text for XML content and attribute values and drops characters XML 1.0 forbids.
pub(crate) fn esc(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            '\t' | '\n' | '\r' => out.push(ch),
            c if (c as u32) < 0x20 || c == '\u{FFFE}' || c == '\u{FFFF}' => {}
            c => out.push(c),
        }
    }
    out
}

/// `RRGGBB` for a `#rrggbb` (or `rrggbb`) colour, or `fallback`.
fn hex_color(value: &str, fallback: &str) -> String {
    let trimmed = value.trim().trim_start_matches('#');
    if trimmed.len() == 6 && trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
        trimmed.to_ascii_uppercase()
    } else {
        fallback.to_string()
    }
}

fn is_dark(rrggbb: &str) -> bool {
    let channel = |range: std::ops::Range<usize>| {
        f64::from(u8::from_str_radix(&rrggbb[range], 16).unwrap_or(255))
    };
    0.299 * channel(0..2) + 0.587 * channel(2..4) + 0.114 * channel(4..6) < 128.0
}

fn relationships(entries: &[(&str, &str, String)]) -> String {
    let mut xml = format!("{XML_DECL}<Relationships xmlns=\"{REL_NS}\">");
    for (id, kind, target) in entries {
        // A full URI names a relationship type outside the standard set.
        let kind = if kind.starts_with("http") {
            kind.to_string()
        } else {
            format!("{REL_TYPE}/{kind}")
        };
        xml.push_str(&format!(
            "<Relationship Id=\"{id}\" Type=\"{kind}\" Target=\"{target}\"/>"
        ));
    }
    xml.push_str("</Relationships>");
    xml
}

const GROUP_PROPS: &str = "<p:nvGrpSpPr><p:cNvPr id=\"1\" name=\"\"/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr><a:xfrm><a:off x=\"0\" y=\"0\"/><a:ext cx=\"0\" cy=\"0\"/><a:chOff x=\"0\" y=\"0\"/><a:chExt cx=\"0\" cy=\"0\"/></a:xfrm></p:grpSpPr>";

/// Text properties of one paragraph run set.
struct TextSpec {
    size: i64,
    bold: bool,
    italic: bool,
    color: String,
    /// The paragraph's `algn`: `l`, `ctr` or `r`.
    algn: &'static str,
    /// The text body's `anchor`: `t`, `ctr` or `b`.
    anchor: VerticalAnchor,
    heading_font: bool,
    /// The element's own family; `None` follows the theme's face.
    font_family: Option<String>,
}

/// One paragraph's resolved list formatting for export.
struct ParaList {
    lvl: u8,
    /// Inner `<a:pPr>` bullet element; empty inherits the layout list style.
    bullet: String,
    /// Literal list prefix (`• `, `N. `, indent) stripped from the run text.
    prefix: String,
}

fn ppr_xml(algn: &str, para: &ParaList) -> String {
    if para.bullet.is_empty() {
        format!("<a:pPr algn=\"{algn}\" lvl=\"{}\"/>", para.lvl)
    } else {
        format!(
            "<a:pPr algn=\"{algn}\" lvl=\"{}\">{}</a:pPr>",
            para.lvl, para.bullet
        )
    }
}

/// Resolved list formatting from the structured paragraph model, when it is
/// in sync with the element's text. Model paragraphs are explicit, so a
/// `None` paragraph writes `<a:buNone/>` instead of inheriting a layout
/// bullet; without a model, plain lines keep inheriting (see
/// [`text_para_list`]), matching the importer's inference rules.
fn model_para_lists(paragraphs: &[ListParagraph], text: &str) -> Option<Vec<ParaList>> {
    if paragraphs.is_empty() || format_list_paragraphs(paragraphs) != text {
        return None;
    }
    // A paragraph whose own text contains a newline formats to more lines
    // than there are paragraphs; the `lines`-zip callers would silently drop
    // the extra lines. Fall back to the literal per-line path, which keeps
    // every line.
    if paragraphs.iter().any(|p| p.text.contains('\n')) {
        return None;
    }
    let prefixes = paragraph_prefixes(paragraphs);
    Some(
        paragraphs
            .iter()
            .zip(&prefixes)
            .map(|(paragraph, prefix)| {
                let bullet = match paragraph.style {
                    ListStyle::Bullet => "<a:buChar char=\"•\"/>".to_string(),
                    ListStyle::None => "<a:buNone/>".to_string(),
                    ListStyle::Numbered => {
                        let start_at = prefix
                            .trim_end_matches(". ")
                            .trim_start()
                            .parse::<u16>()
                            .unwrap_or(1);
                        format!("<a:buAutoNum type=\"arabicPeriod\" startAt=\"{start_at}\"/>")
                    }
                };
                ParaList {
                    lvl: paragraph.indent_level.min(4),
                    bullet,
                    prefix: prefix.clone(),
                }
            })
            .collect(),
    )
}

/// Resolved list formatting from one literal text line, as plain-text lists
/// have always exported: a `• `/`- ` prefix or an `N. ` number becomes a
/// semantic bullet, leading two-space pairs become the level, and anything
/// else inherits with its indent kept in the text.
fn text_para_list(line: &str) -> ParaList {
    let trimmed = line.trim_start_matches("  ");
    let lvl = ((line.len() - trimmed.len()) / 2).min(4) as u8;
    let indent = &line[..line.len() - trimmed.len()];
    let (bullet, prefix) = if trimmed.starts_with("• ") {
        ("<a:buChar char=\"•\"/>".to_string(), format!("{indent}• "))
    } else if trimmed.starts_with("- ") {
        ("<a:buChar char=\"•\"/>".to_string(), format!("{indent}- "))
    } else if let Some((num, _)) = trimmed.split_once(". ") {
        match num
            .parse::<u16>()
            .ok()
            .filter(|&n| (1..=32767).contains(&n))
        {
            Some(n) => (
                format!("<a:buAutoNum type=\"arabicPeriod\" startAt=\"{n}\"/>"),
                format!("{indent}{num}. "),
            ),
            None => (String::new(), String::new()),
        }
    } else {
        (String::new(), String::new())
    };
    ParaList {
        lvl,
        bullet,
        prefix,
    }
}

/// Drops `prefix` from the front of the paragraph's run segments, consuming
/// whole characters so a prefix split across runs is still stripped cleanly.
fn strip_prefix_from_segments(segments: &mut [(String, &crate::StyledTextRun)], prefix: &str) {
    let mut remaining = prefix.len();
    for (text, _) in segments.iter_mut() {
        while remaining > 0 && !text.is_empty() {
            let ch_len = text.chars().next().expect("non-empty").len_utf8();
            if ch_len > remaining {
                break;
            }
            text.drain(..ch_len);
            remaining -= ch_len;
        }
        if remaining == 0 {
            break;
        }
    }
}

fn text_body(
    content: &str,
    spec: &TextSpec,
    underline: bool,
    strikethrough: bool,
    paragraphs: &[ListParagraph],
) -> String {
    let algn = spec.algn;
    let font = match &spec.font_family {
        Some(family) => {
            let family = esc(family);
            format!(
                "<a:latin typeface=\"{family}\"/><a:ea typeface=\"{family}\"/><a:cs typeface=\"{family}\"/>"
            )
        }
        None if spec.heading_font => "<a:latin typeface=\"+mj-lt\"/>".to_string(),
        None => String::new(),
    };
    let rpr = format!(
        "sz=\"{}\" b=\"{}\"{}{}{} dirty=\"0\"",
        spec.size,
        u8::from(spec.bold),
        if spec.italic { " i=\"1\"" } else { "" },
        if underline { " u=\"sng\"" } else { "" },
        if strikethrough {
            " strike=\"sngStrike\""
        } else {
            ""
        }
    );
    let mut xml = format!(
        "<p:txBody><a:bodyPr wrap=\"square\" rtlCol=\"0\" anchor=\"{}\"><a:noAutofit/></a:bodyPr><a:lstStyle/>",
        spec.anchor.pptx_value()
    );
    let lines: Vec<&str> = if content.is_empty() {
        vec![""]
    } else {
        content.lines().collect()
    };
    let resolved: Vec<ParaList> = match model_para_lists(paragraphs, content) {
        Some(model) => model,
        None => lines.iter().map(|line| text_para_list(line)).collect(),
    };
    for (line, para) in lines.iter().zip(&resolved) {
        let body_text: &str = match line.strip_prefix(para.prefix.as_str()) {
            Some(rest) => rest,
            None => line,
        };
        xml.push_str(&format!("<a:p>{}", ppr_xml(algn, para)));
        if body_text.is_empty() {
            // An empty text object still records its family on the paragraph's
            // end properties, so a save/reopen in PowerPoint keeps the face.
            xml.push_str(&format!(
                "<a:endParaRPr lang=\"en-US\" {rpr}>{font}</a:endParaRPr>"
            ));
        } else {
            xml.push_str(&format!(
                "<a:r><a:rPr lang=\"en-US\" {rpr}><a:solidFill><a:srgbClr val=\"{}\"/></a:solidFill>{font}</a:rPr><a:t>{}</a:t></a:r>",
                spec.color,
                esc(body_text)
            ));
        }
        xml.push_str("</a:p>");
    }
    xml.push_str("</p:txBody>");
    xml
}

fn run_font_xml(family: Option<&str>, heading: bool) -> String {
    let face = family.unwrap_or(if heading { "+mj-lt" } else { "+mn-lt" });
    let e = esc(face);
    format!("<a:latin typeface=\"{e}\"/><a:ea typeface=\"{e}\"/><a:cs typeface=\"{e}\"/>")
}

fn text_body_runs(
    runs: &[crate::StyledTextRun],
    base: &TextSpec,
    base_underline: bool,
    base_strikethrough: bool,
    paragraphs_model: &[ListParagraph],
) -> String {
    let algn = base.algn;
    let mut xml = format!(
        "<p:txBody><a:bodyPr wrap=\"square\" rtlCol=\"0\" anchor=\"{}\"><a:noAutofit/></a:bodyPr><a:lstStyle/>",
        base.anchor.pptx_value()
    );
    // Split runs across newlines into paragraphs.
    let mut paragraphs: Vec<Vec<(String, &crate::StyledTextRun)>> = vec![Vec::new()];
    for run in runs {
        let parts: Vec<&str> = run.text.split('\n').collect();
        for (idx, part) in parts.iter().enumerate() {
            if idx > 0 {
                paragraphs.push(Vec::new());
            }
            if !part.is_empty() {
                paragraphs
                    .last_mut()
                    .expect("non-empty paragraphs")
                    .push(((*part).to_string(), run));
            }
        }
    }
    let para_texts: Vec<String> = paragraphs
        .iter()
        .map(|para| {
            para.iter()
                .map(|(text, _)| text.as_str())
                .collect::<String>()
        })
        .collect();
    let effective = para_texts.join("\n");
    let resolved: Vec<ParaList> = match model_para_lists(paragraphs_model, &effective) {
        Some(model) => model,
        None => para_texts.iter().map(|text| text_para_list(text)).collect(),
    };
    for (mut para, list) in paragraphs.into_iter().zip(&resolved) {
        strip_prefix_from_segments(&mut para, &list.prefix);
        para.retain(|(text, _)| !text.is_empty());
        xml.push_str(&format!("<a:p>{}", ppr_xml(algn, list)));
        if para.is_empty() {
            let font = run_font_xml(base.font_family.as_deref(), base.heading_font);
            xml.push_str(&format!(
                "<a:endParaRPr lang=\"en-US\" sz=\"{}\">{font}</a:endParaRPr>",
                base.size
            ));
        } else {
            for (text, run) in para {
                let sz = run
                    .font_size_pt
                    .map(|pt| (f64::from(pt) * 100.0).round() as i64)
                    .unwrap_or(base.size);
                let bold = run.bold.unwrap_or(base.bold);
                let italic = run.italic.unwrap_or(base.italic);
                let color = run
                    .color
                    .as_deref()
                    .map(|c| hex_color(c, &base.color))
                    .unwrap_or_else(|| base.color.clone());
                let ff = run
                    .font_family
                    .as_deref()
                    .and_then(|f| crate::normalize_font_family(f).ok())
                    .or_else(|| base.font_family.clone());
                let font = run_font_xml(ff.as_deref(), base.heading_font);
                let mut rpr = format!("sz=\"{sz}\" b=\"{}\"", u8::from(bold));
                if italic {
                    rpr.push_str(" i=\"1\"");
                }
                if run.underline.unwrap_or(base_underline) {
                    rpr.push_str(" u=\"sng\"");
                }
                if run.strikethrough.unwrap_or(base_strikethrough) {
                    rpr.push_str(" strike=\"sngStrike\"");
                }
                xml.push_str(&format!(
                    "<a:r><a:rPr lang=\"en-US\" {rpr}><a:solidFill><a:srgbClr val=\"{color}\"/></a:solidFill>{font}</a:rPr><a:t>{}</a:t></a:r>",
                    esc(&text)
                ));
            }
        }
        xml.push_str("</a:p>");
    }
    xml.push_str("</p:txBody>");
    xml
}

fn xfrm(x: f32, y: f32, width: f32, height: f32, rotation_deg: f32) -> String {
    let rot =
        (f64::from(normalize_angle_degrees(rotation_deg)) * 60_000.0).round() as i64 % 21_600_000;
    let rot_attr = if rot == 0 {
        String::new()
    } else {
        format!(" rot=\"{rot}\"")
    };
    format!(
        "<a:xfrm{rot_attr}><a:off x=\"{}\" y=\"{}\"/><a:ext cx=\"{}\" cy=\"{}\"/></a:xfrm>",
        emu(x),
        emu(y),
        emu(width.max(0.0)),
        emu(height.max(0.0))
    )
}

/// Foreground colour for text drawn straight on the slide background.
fn slide_ink(background: &str, normal: &str) -> String {
    if is_dark(background) {
        LIGHT_INK.to_string()
    } else {
        normal.to_string()
    }
}

fn element_shape(id: u32, element: &SlideElement, background: &str, title_ph: bool) -> String {
    let name = esc(&element.id);
    let xf = xfrm(
        element.x,
        element.y,
        element.width,
        element.height,
        element.rotation_deg,
    );
    let heading = size_hundredths(24.0);
    let (geometry, fill, text) = match element.element_type {
        ElementType::Title => (
            "rect",
            None,
            TextSpec {
                size: heading,
                bold: true,
                color: slide_ink(background, INK),
                algn: "ctr",
                italic: false,
                heading_font: true,
                font_family: None,
                anchor: VerticalAnchor::Middle,
            },
        ),
        ElementType::Subtitle => (
            "rect",
            None,
            TextSpec {
                size: size_hundredths(14.0),
                bold: false,
                color: slide_ink(background, MUTED),
                algn: "l",
                italic: false,
                heading_font: false,
                font_family: None,
                anchor: VerticalAnchor::Middle,
            },
        ),
        ElementType::BodyText => (
            "rect",
            None,
            TextSpec {
                size: size_hundredths(14.0),
                bold: false,
                color: slide_ink(background, INK),
                algn: "l",
                italic: false,
                heading_font: false,
                font_family: None,
                anchor: VerticalAnchor::Middle,
            },
        ),
        ElementType::ShapeRectangle => (
            "rect",
            Some(RECT_FILL),
            TextSpec {
                size: size_hundredths(14.0),
                bold: false,
                color: INK.to_string(),
                algn: "l",
                italic: false,
                heading_font: false,
                font_family: None,
                anchor: VerticalAnchor::Middle,
            },
        ),
        ElementType::ShapeCircle => (
            "ellipse",
            Some(CIRCLE_FILL),
            TextSpec {
                size: size_hundredths(14.0),
                bold: false,
                color: INK.to_string(),
                algn: "l",
                italic: false,
                heading_font: false,
                font_family: None,
                anchor: VerticalAnchor::Middle,
            },
        ),
        ElementType::ShapeRoundedRect => (
            "roundRect",
            Some(RECT_FILL),
            TextSpec {
                size: size_hundredths(14.0),
                bold: false,
                color: INK.to_string(),
                algn: "ctr",
                italic: false,
                heading_font: false,
                font_family: None,
                anchor: VerticalAnchor::Middle,
            },
        ),
        ElementType::ShapeArrowRight => (
            "rightArrow",
            Some(RECT_FILL),
            TextSpec {
                size: size_hundredths(14.0),
                bold: false,
                color: INK.to_string(),
                algn: "ctr",
                italic: false,
                heading_font: false,
                font_family: None,
                anchor: VerticalAnchor::Middle,
            },
        ),
        ElementType::ShapeLine => (
            "line",
            None,
            TextSpec {
                size: size_hundredths(14.0),
                bold: false,
                color: INK.to_string(),
                algn: "l",
                italic: false,
                heading_font: false,
                font_family: None,
                anchor: VerticalAnchor::Middle,
            },
        ),
        ElementType::ShapeCallout => (
            "wedgeRoundRectCallout",
            Some(RECT_FILL),
            TextSpec {
                size: size_hundredths(14.0),
                bold: false,
                color: INK.to_string(),
                algn: "ctr",
                italic: false,
                heading_font: false,
                font_family: None,
                anchor: VerticalAnchor::Middle,
            },
        ),
        // Pictures, tables, and charts are written by their own shape emitters.
        ElementType::Picture | ElementType::Table | ElementType::Chart => return String::new(),
        ElementType::StatCard => (
            "rect",
            Some(STAT_FILL),
            TextSpec {
                size: size_hundredths(20.0),
                bold: true,
                color: "FFFFFF".to_string(),
                algn: "ctr",
                italic: false,
                heading_font: false,
                font_family: None,
                anchor: VerticalAnchor::Middle,
            },
        ),
    };
    // The element's own style sits over its type's look.
    let style = &element.style;
    let mut text = text;
    if let Some(pt) = style.font_size_pt {
        text.size = (f64::from(pt) * 100.0).round() as i64;
    }
    if let Some(bold) = style.bold {
        text.bold = bold;
    }
    text.italic = style.italic;
    if let Some(color) = &style.color {
        text.color = hex_color(color, &text.color);
    }
    if let Some(align) = style.align {
        text.algn = match align {
            crate::TextAlign::Left => "l",
            crate::TextAlign::Center => "ctr",
            crate::TextAlign::Right => "r",
        };
    }
    text.anchor = style.vertical_anchor;
    // A validated explicit family replaces the theme reference; a hand-edited
    // theme token or an unusable name writes nothing rather than a bad typeface.
    text.font_family = style
        .font_family
        .as_deref()
        .and_then(|family| crate::normalize_font_family(family).ok());
    let fill = if style.no_fill {
        None
    } else {
        style
            .fill
            .as_deref()
            .map(|color| hex_color(color, fill.unwrap_or(RECT_FILL)))
            .or(fill.map(str::to_string))
    };
    let fill_xml = match &fill {
        Some(color) => format!("<a:solidFill><a:srgbClr val=\"{color}\"/></a:solidFill>"),
        None => "<a:noFill/>".to_string(),
    };
    let is_line = element.element_type == ElementType::ShapeLine;
    let (c_nv_sp_pr, nv_pr) = if title_ph {
        (
            "<p:cNvSpPr><a:spLocks noGrp=\"1\"/></p:cNvSpPr>",
            "<p:nvPr><p:ph type=\"title\"/></p:nvPr>",
        )
    } else if fill.is_some() || is_line {
        ("<p:cNvSpPr/>", "<p:nvPr/>")
    } else {
        ("<p:cNvSpPr txBox=\"1\"/>", "<p:nvPr/>")
    };
    let ln_xml = if is_line {
        let stroke = fill
            .as_deref()
            .map(|c| hex_color(c, &text.color))
            .unwrap_or_else(|| hex_color(&text.color, "2563EB"));
        format!("<a:ln w=\"25400\"><a:solidFill><a:srgbClr val=\"{stroke}\"/></a:solidFill></a:ln>")
    } else {
        "<a:ln><a:noFill/></a:ln>".to_string()
    };
    format!(
        "<p:sp><p:nvSpPr><p:cNvPr id=\"{id}\" name=\"{name}\"/>{c_nv_sp_pr}{nv_pr}</p:nvSpPr><p:spPr>{xf}<a:prstGeom prst=\"{geometry}\"><a:avLst/></a:prstGeom>{fill_xml}{ln_xml}</p:spPr>{}</p:sp>",
        if element.runs.is_empty() {
            text_body(
                &element.content,
                &text,
                style.underline,
                style.strikethrough,
                &element.paragraphs,
            )
        } else {
            text_body_runs(
                &element.runs,
                &text,
                style.underline,
                style.strikethrough,
                &element.paragraphs,
            )
        }
    )
}

/// A `p:pic` element for a picture; `rid` is the slide relationship to its media part.
fn picture_shape(id: u32, element: &SlideElement, rid: &str, alt: &str) -> String {
    format!(
        "<p:pic><p:nvPicPr><p:cNvPr id=\"{id}\" name=\"{}\" descr=\"{}\"/><p:cNvPicPr><a:picLocks noChangeAspect=\"1\"/></p:cNvPicPr><p:nvPr/></p:nvPicPr><p:blipFill><a:blip r:embed=\"{rid}\"/><a:stretch><a:fillRect/></a:stretch></p:blipFill><p:spPr>{}<a:prstGeom prst=\"rect\"><a:avLst/></a:prstGeom></p:spPr></p:pic>",
        esc(&element.id),
        esc(alt),
        xfrm(
            element.x,
            element.y,
            element.width,
            element.height,
            element.rotation_deg
        )
    )
}

/// Title placeholder for slides that carry a title but no `Title` element, matching the
/// PDF exporter's top-left fallback.
fn fallback_title_shape(id: u32, slide: &Slide, background: &str, sx: f32, sy: f32) -> String {
    let spec = TextSpec {
        size: size_hundredths(20.0),
        bold: true,
        color: slide_ink(background, INK),
        algn: "l",
        italic: false,
        heading_font: true,
        font_family: None,
        anchor: VerticalAnchor::Middle,
    };
    format!(
        "<p:sp><p:nvSpPr><p:cNvPr id=\"{id}\" name=\"Slide title\"/><p:cNvSpPr><a:spLocks noGrp=\"1\"/></p:cNvSpPr><p:nvPr><p:ph type=\"title\"/></p:nvPr></p:nvSpPr><p:spPr>{}<a:prstGeom prst=\"rect\"><a:avLst/></a:prstGeom></p:spPr>{}</p:sp>",
        xfrm(40.0 * sx, 20.0 * sy, 920.0 * sx, 60.0 * sy, 0.0),
        text_body(&slide.title, &spec, false, false, &[])
    )
}

/// Spreadsheet column letter for a series title reference: categories take
/// column A, so series 0 is column B, series 1 is C, and so on.
fn series_title_column(series_index: usize) -> String {
    let mut n = series_index + 2;
    let mut letters = Vec::new();
    while n > 0 {
        letters.push((b'A' + ((n - 1) % 26) as u8) as char);
        n = (n - 1) / 26;
    }
    letters.into_iter().rev().collect()
}

/// Chart part XML for a Present slide.
///
/// `loom-objects` writes a series title as a bare `<c:tx><c:v>name</c:v></c:tx>`
/// and a clustered bar grouping as `val="standard"`. PowerPoint tolerates
/// both (and normalizes the grouping to `clustered` on resave), but readers
/// keyed on `<c:tx>//<c:pt>/<c:v>` (python-pptx) read the series name as
/// empty and reject `standard` for a bar chart. Normalize at this boundary:
/// series titles become the standard `strRef`/`strCache` form (the form
/// python-pptx itself writes, cache included because no embedded workbook
/// is written), and bar grouping becomes `clustered`.
fn present_chart_xml(chart: &loom_objects::chart::Chart) -> String {
    let xml = loom_objects::chart_ooxml::chart_to_c_chart_xml(chart).replace(
        "<c:grouping val=\"standard\"/>",
        "<c:grouping val=\"clustered\"/>",
    );
    const TX_OPEN: &str = "<c:tx><c:v>";
    const TX_CLOSE: &str = "</c:v></c:tx>";
    let mut out = String::with_capacity(xml.len());
    let mut rest = xml.as_str();
    let mut series_index = 0usize;
    while let Some(pos) = rest.find(TX_OPEN) {
        let after = &rest[pos + TX_OPEN.len()..];
        let Some(end) = after.find(TX_CLOSE) else {
            break;
        };
        out.push_str(&rest[..pos]);
        out.push_str(&format!(
            "<c:tx><c:strRef><c:f>Sheet1!${}$1</c:f><c:strCache><c:ptCount val=\"1\"/><c:pt idx=\"0\"><c:v>{}</c:v></c:pt></c:strCache></c:strRef></c:tx>",
            series_title_column(series_index),
            &after[..end]
        ));
        series_index += 1;
        rest = &after[end + TX_CLOSE.len()..];
    }
    out.push_str(rest);
    out
}

/// PowerPoint transition element for a Loom transition, if one exists.
fn transition_xml(kind: &TransitionKind) -> &'static str {
    match kind {
        TransitionKind::None => "",
        // Morph has no PowerPoint counterpart and plays as a dissolve in Loom.
        TransitionKind::Dissolve | TransitionKind::Morph => {
            "<p:transition spd=\"fast\"><p:fade/></p:transition>"
        }
        // Loom's push brings the next slide in from the right edge.
        TransitionKind::Push => "<p:transition spd=\"fast\"><p:push dir=\"l\"/></p:transition>",
    }
}

fn slide_xml(
    document: &PresentationDocument,
    slide: &Slide,
    transition: &TransitionKind,
    picture_rids: &BTreeMap<String, String>,
    chart_rids: &BTreeMap<String, String>,
) -> String {
    let background = hex_color(&slide.bg_color, "FFFFFF");
    let has_title = slide
        .elements
        .iter()
        .any(|element| element.element_type == ElementType::Title);
    let (sx, sy) = if document.aspect_ratio_wide {
        (1.0_f32, 1.0_f32)
    } else {
        (720.0 / SLIDE_WIDTH, 540.0 / SLIDE_HEIGHT)
    };
    let mut shapes = String::new();
    let mut next_id = 2u32;
    // The fallback title placeholder carries `slide.title` only when the
    // first emitted paragraph does not already carry it. Import derives
    // `slide.title` from the first paragraph when a slide has no title
    // placeholder, so a later element carrying the title text must not
    // suppress the fallback: reimport would take the earlier text instead.
    // Pictures and charts emit no paragraph; a table stops the scan,
    // since its first cell paragraph is not reproduced here.
    let title_text = slide.title.trim();
    let first_paragraph = slide
        .elements
        .iter()
        .find_map(|element| match element.element_type {
            ElementType::Picture | ElementType::Chart => None,
            ElementType::Table => Some(String::new()),
            _ => {
                let text: String = if element.runs.is_empty() {
                    element.content.clone()
                } else {
                    element.runs.iter().map(|run| run.text.as_str()).collect()
                };
                Some(text.lines().next().unwrap_or_default().trim().to_string())
            }
        });
    let title_carried_by_first_paragraph =
        !title_text.is_empty() && first_paragraph.as_deref() == Some(title_text);
    if !has_title && !title_carried_by_first_paragraph && !title_text.is_empty() {
        shapes.push_str(&fallback_title_shape(next_id, slide, &background, sx, sy));
        next_id += 1;
    }
    let mut placeholder_used = false;
    for raw_element in &slide.elements {
        let mut scaled_owned;
        let element = if document.aspect_ratio_wide {
            raw_element
        } else {
            scaled_owned = raw_element.clone();
            scaled_owned.x *= sx;
            scaled_owned.y *= sy;
            scaled_owned.width *= sx;
            scaled_owned.height *= sy;
            &scaled_owned
        };
        let title_ph = element.element_type == ElementType::Title && !placeholder_used;
        placeholder_used |= title_ph;
        if element.element_type == ElementType::Picture {
            // Without its media part there is nothing to point at, and any
            // other relationship id would corrupt the file.
            let Some(rid) = picture_rids.get(&element.id) else {
                continue;
            };
            let alt = document
                .asset_for(element)
                .map_or("Picture", |asset| asset.name.as_str());
            shapes.push_str(&picture_shape(next_id, element, rid, alt));
        } else if element.element_type == ElementType::Table {
            if let Some(table) = element.table() {
                shapes.push_str(&crate::tables::table_graphic_frame(
                    next_id, element, &table,
                ));
            }
        } else if element.element_type == ElementType::Chart {
            if let Some(chart) = element.chart() {
                let rid = chart_rids
                    .get(&element.id)
                    .map(String::as_str)
                    .unwrap_or("rIdChart1");
                shapes.push_str(&crate::charts::chart_graphic_frame_with_rid(
                    next_id, element, &chart, rid,
                ));
            }
        } else {
            shapes.push_str(&element_shape(next_id, element, &background, title_ph));
        }
        next_id += 1;
    }
    let bg_fill_xml = if let Some(ref dynamic_bg) = slide.dynamic_bg {
        let mut stops = String::new();
        for (pos, hex) in dynamic_bg.ooxml_gradient_stops() {
            stops.push_str(&format!(
                "<a:gs pos=\"{pos}\"><a:srgbClr val=\"{hex}\"/></a:gs>"
            ));
        }
        let ang =
            ((dynamic_bg.preset.gradient_angle_deg().rem_euclid(360.0)) * 60_000.0).round() as u32;
        format!(
            "<a:gradFill rotWithShape=\"1\"><a:gsLst>{stops}</a:gsLst><a:lin ang=\"{ang}\" scaled=\"1\"/></a:gradFill>"
        )
    } else {
        format!("<a:solidFill><a:srgbClr val=\"{background}\"/></a:solidFill>")
    };
    format!(
        "{XML_DECL}<p:sld {NS}><p:cSld><p:bg><p:bgPr>{bg_fill_xml}<a:effectLst/></p:bgPr></p:bg><p:spTree>{GROUP_PROPS}{shapes}</p:spTree></p:cSld><p:clrMapOvr><a:masterClrMapping/></p:clrMapOvr>{}</p:sld>",
        transition_xml(transition)
    )
}

fn notes_slide_xml(notes: &str) -> String {
    let spec = TextSpec {
        size: 1200,
        bold: false,
        color: INK.to_string(),
        algn: "l",
        italic: false,
        heading_font: false,
        font_family: None,
        anchor: VerticalAnchor::Middle,
    };
    let body = text_body(notes, &spec, false, false, &[]).replace(
        "<a:bodyPr wrap=\"square\" rtlCol=\"0\" anchor=\"ctr\"><a:noAutofit/></a:bodyPr>",
        "<a:bodyPr/>",
    );
    format!(
        "{XML_DECL}<p:notes {NS}><p:cSld><p:spTree>{GROUP_PROPS}<p:sp><p:nvSpPr><p:cNvPr id=\"2\" name=\"Slide Image Placeholder 1\"/><p:cNvSpPr><a:spLocks noGrp=\"1\" noRot=\"1\" noChangeAspect=\"1\"/></p:cNvSpPr><p:nvPr><p:ph type=\"sldImg\"/></p:nvPr></p:nvSpPr><p:spPr/></p:sp><p:sp><p:nvSpPr><p:cNvPr id=\"3\" name=\"Notes Placeholder 2\"/><p:cNvSpPr><a:spLocks noGrp=\"1\"/></p:cNvSpPr><p:nvPr><p:ph type=\"body\" idx=\"1\"/></p:nvPr></p:nvSpPr><p:spPr/>{body}</p:sp></p:spTree></p:cSld><p:clrMapOvr><a:masterClrMapping/></p:clrMapOvr></p:notes>"
    )
}

const CLR_MAP: &str = "<p:clrMap bg1=\"lt1\" tx1=\"dk1\" bg2=\"lt2\" tx2=\"dk2\" accent1=\"accent1\" accent2=\"accent2\" accent3=\"accent3\" accent4=\"accent4\" accent5=\"accent5\" accent6=\"accent6\" hlink=\"hlink\" folHlink=\"folHlink\"/>";

fn placeholder_sp(id: u32, name: &str, ph: &str, geometry: &str, text: &str) -> String {
    format!(
        "<p:sp><p:nvSpPr><p:cNvPr id=\"{id}\" name=\"{name}\"/><p:cNvSpPr><a:spLocks noGrp=\"1\"/></p:cNvSpPr><p:nvPr><p:ph {ph}/></p:nvPr></p:nvSpPr><p:spPr>{geometry}<a:prstGeom prst=\"rect\"><a:avLst/></a:prstGeom></p:spPr><p:txBody><a:bodyPr/><a:lstStyle/><a:p><a:r><a:rPr lang=\"en-US\"/><a:t>{text}</a:t></a:r></a:p></p:txBody></p:sp>"
    )
}

fn master_xml() -> String {
    let title = placeholder_sp(
        2,
        "Title Placeholder 1",
        "type=\"title\"",
        &xfrm(40.0, 20.0, 920.0, 60.0, 0.0),
        "Click to edit Master title style",
    );
    let body = placeholder_sp(
        3,
        "Text Placeholder 2",
        "type=\"body\" idx=\"1\"",
        &xfrm(40.0, 110.0, 920.0, 400.0, 0.0),
        "Click to edit Master text styles",
    );
    let level = |tag: &str, size: i64, bold: bool, font: &str| {
        format!(
            "<a:{tag} algn=\"l\"><a:defRPr sz=\"{size}\" b=\"{}\"><a:solidFill><a:schemeClr val=\"tx1\"/></a:solidFill><a:latin typeface=\"+{font}-lt\"/><a:ea typeface=\"+{font}-ea\"/><a:cs typeface=\"+{font}-cs\"/></a:defRPr></a:{tag}>",
            u8::from(bold)
        )
    };
    format!(
        "{XML_DECL}<p:sldMaster {NS}><p:cSld><p:bg><p:bgRef idx=\"1001\"><a:schemeClr val=\"bg1\"/></p:bgRef></p:bg><p:spTree>{GROUP_PROPS}{title}{body}</p:spTree></p:cSld>{CLR_MAP}<p:sldLayoutIdLst><p:sldLayoutId id=\"2147483649\" r:id=\"rId1\"/></p:sldLayoutIdLst><p:txStyles><p:titleStyle>{}</p:titleStyle><p:bodyStyle>{}</p:bodyStyle><p:otherStyle>{}</p:otherStyle></p:txStyles></p:sldMaster>",
        level("lvl1pPr", size_hundredths(24.0), true, "mj"),
        level("lvl1pPr", size_hundredths(14.0), false, "mn"),
        level("lvl1pPr", size_hundredths(14.0), false, "mn"),
    )
}

fn layout_xml() -> String {
    let title = placeholder_sp(
        2,
        "Title 1",
        "type=\"title\"",
        &xfrm(40.0, 20.0, 920.0, 60.0, 0.0),
        "Click to edit Master title style",
    );
    format!(
        "{XML_DECL}<p:sldLayout {NS} type=\"titleOnly\" preserve=\"1\"><p:cSld name=\"Title Only\"><p:spTree>{GROUP_PROPS}{title}</p:spTree></p:cSld><p:clrMapOvr><a:masterClrMapping/></p:clrMapOvr></p:sldLayout>"
    )
}

fn notes_master_xml() -> String {
    format!(
        "{XML_DECL}<p:notesMaster {NS}><p:cSld><p:bg><p:bgRef idx=\"1001\"><a:schemeClr val=\"bg1\"/></p:bgRef></p:bg><p:spTree>{GROUP_PROPS}<p:sp><p:nvSpPr><p:cNvPr id=\"2\" name=\"Slide Image Placeholder 1\"/><p:cNvSpPr><a:spLocks noGrp=\"1\" noRot=\"1\" noChangeAspect=\"1\"/></p:cNvSpPr><p:nvPr><p:ph type=\"sldImg\" idx=\"2\"/></p:nvPr></p:nvSpPr><p:spPr><a:xfrm><a:off x=\"685800\" y=\"1143000\"/><a:ext cx=\"5486400\" cy=\"3086100\"/></a:xfrm><a:prstGeom prst=\"rect\"><a:avLst/></a:prstGeom><a:noFill/><a:ln w=\"12700\"><a:solidFill><a:prstClr val=\"black\"/></a:solidFill></a:ln></p:spPr></p:sp><p:sp><p:nvSpPr><p:cNvPr id=\"3\" name=\"Notes Placeholder 2\"/><p:cNvSpPr><a:spLocks noGrp=\"1\"/></p:cNvSpPr><p:nvPr><p:ph type=\"body\" sz=\"quarter\" idx=\"3\"/></p:nvPr></p:nvSpPr><p:spPr><a:xfrm><a:off x=\"685800\" y=\"4400550\"/><a:ext cx=\"5486400\" cy=\"3600450\"/></a:xfrm><a:prstGeom prst=\"rect\"><a:avLst/></a:prstGeom></p:spPr><p:txBody><a:bodyPr/><a:lstStyle/><a:p><a:r><a:rPr lang=\"en-US\"/><a:t>Click to edit Master text styles</a:t></a:r></a:p></p:txBody></p:sp></p:spTree></p:cSld>{CLR_MAP}</p:notesMaster>"
    )
}

fn theme_xml(name: &str, accent: &str, heading_font: &str, body_font: &str) -> String {
    let fills = "<a:solidFill><a:schemeClr val=\"phClr\"/></a:solidFill>".repeat(3);
    let lines: String = [6350, 12700, 19050]
        .iter()
        .map(|w| format!("<a:ln w=\"{w}\" cap=\"flat\" cmpd=\"sng\" algn=\"ctr\"><a:solidFill><a:schemeClr val=\"phClr\"/></a:solidFill><a:prstDash val=\"solid\"/></a:ln>"))
        .collect();
    let effects = "<a:effectStyle><a:effectLst/></a:effectStyle>".repeat(3);
    let (name, heading, body) = (esc(name), esc(heading_font), esc(body_font));
    format!(
        "{XML_DECL}<a:theme xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" name=\"{name}\"><a:themeElements><a:clrScheme name=\"{name}\"><a:dk1><a:srgbClr val=\"{INK}\"/></a:dk1><a:lt1><a:srgbClr val=\"FFFFFF\"/></a:lt1><a:dk2><a:srgbClr val=\"{MUTED}\"/></a:dk2><a:lt2><a:srgbClr val=\"E5E5EA\"/></a:lt2><a:accent1><a:srgbClr val=\"{accent}\"/></a:accent1><a:accent2><a:srgbClr val=\"1A8F6E\"/></a:accent2><a:accent3><a:srgbClr val=\"{STAT_FILL}\"/></a:accent3><a:accent4><a:srgbClr val=\"E6F0FC\"/></a:accent4><a:accent5><a:srgbClr val=\"E3F6EF\"/></a:accent5><a:accent6><a:srgbClr val=\"6E6E73\"/></a:accent6><a:hlink><a:srgbClr val=\"{STAT_FILL}\"/></a:hlink><a:folHlink><a:srgbClr val=\"6E6E73\"/></a:folHlink></a:clrScheme><a:fontScheme name=\"{name}\"><a:majorFont><a:latin typeface=\"{heading}\"/><a:ea typeface=\"\"/><a:cs typeface=\"\"/></a:majorFont><a:minorFont><a:latin typeface=\"{body}\"/><a:ea typeface=\"\"/><a:cs typeface=\"\"/></a:minorFont></a:fontScheme><a:fmtScheme name=\"{name}\"><a:fillStyleLst>{fills}</a:fillStyleLst><a:lnStyleLst>{lines}</a:lnStyleLst><a:effectStyleLst>{effects}</a:effectStyleLst><a:bgFillStyleLst>{fills}</a:bgFillStyleLst></a:fmtScheme></a:themeElements></a:theme>"
    )
}

/// Exports the whole deck, with its theme, notes and transitions, to a `.pptx` archive.
pub fn export_pptx(session: &PresentationSession) -> Result<Vec<u8>, String> {
    let document = &session.document;
    let theme = &session.theme;
    let accent = hex_color(&theme.accent, "0071E3");
    let mut parts: Vec<(String, String)> = Vec::new();
    let mut overrides: Vec<(String, String)> = Vec::new();
    let mut add = |path: &str, content_type: Option<String>, xml: String| {
        if let Some(ct) = content_type {
            overrides.push((format!("/{path}"), ct));
        }
        parts.push((path.to_string(), xml));
    };

    let mut pres_rels: Vec<(&str, &str, String)> = vec![
        (
            "rId1",
            "slideMaster",
            "slideMasters/slideMaster1.xml".into(),
        ),
        (
            "rId2",
            "notesMaster",
            "notesMasters/notesMaster1.xml".into(),
        ),
        ("rId3", "theme", "theme/theme1.xml".into()),
        ("rId4", "presProps", "presProps.xml".into()),
        ("rId5", "viewProps", "viewProps.xml".into()),
        ("rId6", "tableStyles", "tableStyles.xml".into()),
    ];
    let slide_ids: Vec<String> = (0..document.slides.len())
        .map(|i| format!("rId{}", i + 7))
        .collect();
    let mut slide_list = String::new();
    for (index, rid) in slide_ids.iter().enumerate() {
        slide_list.push_str(&format!("<p:sldId id=\"{}\" r:id=\"{rid}\"/>", 256 + index));
    }
    for (index, rid) in slide_ids.iter().enumerate() {
        pres_rels.push((rid, "slide", format!("slides/slide{}.xml", index + 1)));
    }
    let slide_list = if slide_list.is_empty() {
        String::new()
    } else {
        format!("<p:sldIdLst>{slide_list}</p:sldIdLst>")
    };
    let (sld_w, sld_h) = if document.aspect_ratio_wide {
        (SLIDE_WIDTH, SLIDE_HEIGHT)
    } else {
        (720.0, 540.0)
    };
    let presentation = format!(
        "{XML_DECL}<p:presentation {NS} saveSubsetFonts=\"1\"><p:sldMasterIdLst><p:sldMasterId id=\"2147483648\" r:id=\"rId1\"/></p:sldMasterIdLst><p:notesMasterIdLst><p:notesMasterId r:id=\"rId2\"/></p:notesMasterIdLst>{slide_list}<p:sldSz cx=\"{}\" cy=\"{}\"/><p:notesSz cx=\"6858000\" cy=\"9144000\"/></p:presentation>",
        emu(sld_w),
        emu(sld_h)
    );
    add(
        "ppt/presentation.xml",
        Some(format!("{CT}.presentation.main+xml")),
        presentation,
    );
    add(
        "ppt/_rels/presentation.xml.rels",
        None,
        relationships(&pres_rels),
    );
    add(
        "ppt/slideMasters/slideMaster1.xml",
        Some(format!("{CT}.slideMaster+xml")),
        master_xml(),
    );
    add(
        "ppt/slideMasters/_rels/slideMaster1.xml.rels",
        None,
        relationships(&[
            (
                "rId1",
                "slideLayout",
                "../slideLayouts/slideLayout1.xml".into(),
            ),
            ("rId2", "theme", "../theme/theme1.xml".into()),
        ]),
    );
    add(
        "ppt/slideLayouts/slideLayout1.xml",
        Some(format!("{CT}.slideLayout+xml")),
        layout_xml(),
    );
    add(
        "ppt/slideLayouts/_rels/slideLayout1.xml.rels",
        None,
        relationships(&[(
            "rId1",
            "slideMaster",
            "../slideMasters/slideMaster1.xml".into(),
        )]),
    );
    let theme_ct = "application/vnd.openxmlformats-officedocument.theme+xml".to_string();
    add(
        "ppt/theme/theme1.xml",
        Some(theme_ct.clone()),
        theme_xml(&theme.name, &accent, &theme.heading_font, &theme.body_font),
    );
    add(
        "ppt/theme/theme2.xml",
        Some(theme_ct),
        theme_xml(&theme.name, &accent, &theme.heading_font, &theme.body_font),
    );
    add(
        "ppt/notesMasters/notesMaster1.xml",
        Some(format!("{CT}.notesMaster+xml")),
        notes_master_xml(),
    );
    add(
        "ppt/notesMasters/_rels/notesMaster1.xml.rels",
        None,
        relationships(&[("rId1", "theme", "../theme/theme2.xml".into())]),
    );
    add(
        "ppt/presProps.xml",
        Some(format!("{CT}.presProps+xml")),
        format!("{XML_DECL}<p:presentationPr {NS}/>"),
    );
    add(
        "ppt/viewProps.xml",
        Some(format!("{CT}.viewProps+xml")),
        format!("{XML_DECL}<p:viewPr {NS}/>"),
    );
    add(
        "ppt/tableStyles.xml",
        Some(format!("{CT}.tableStyles+xml")),
        format!("{XML_DECL}<a:tblStyleLst xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" def=\"{{5C22544A-7EE6-4342-B048-85BDC9FD1C3A}}\"/>"),
    );

    let mut media: BTreeSet<String> = BTreeSet::new();
    let mut media_parts: Vec<(String, Vec<u8>)> = Vec::new();
    let mut media_types: BTreeMap<&str, &str> = BTreeMap::new();
    let mut chart_counter = 0usize;
    for (index, slide) in document.slides.iter().enumerate() {
        let number = index + 1;
        let transition = session
            .transitions
            .get(&slide.id)
            .cloned()
            .unwrap_or_default();
        let mut picture_rids = BTreeMap::new();
        let mut picture_rels: Vec<(String, String)> = Vec::new();
        // (poster relationship, the `p:nvPr` that makes it play)
        let mut clips: Vec<(String, String)> = Vec::new();
        let mut clip_rels: Vec<(String, &str, String)> = Vec::new();
        for element in &slide.elements {
            let Some(asset) = document.asset_for(element) else {
                continue;
            };
            let rid = format!("rId{}", 10 + picture_rels.len());
            picture_rids.insert(element.id.clone(), rid.clone());
            if let Some(clip) = document.media_for(element) {
                let n = clips.len();
                let (link, embed) = (format!("rIdClip{n}"), format!("rIdMedia{n}"));
                let video = clip.is_video();
                clips.push((rid.clone(), crate::pptx_media::nv_pr(video, &link, &embed)));
                let target = format!("../media/{}", clip.id);
                clip_rels.push((link, if video { "video" } else { "audio" }, target.clone()));
                clip_rels.push((embed, crate::pptx_media::MEDIA_REL, target));
                if media.insert(clip.id.clone()) {
                    media_parts.push((format!("ppt/media/{}", clip.id), clip.bytes.to_vec()));
                    media_types.insert(clip.extension(), clip.mime());
                }
            }
            picture_rels.push((rid, format!("../media/{}", asset.id)));
            if media.insert(asset.id.clone()) {
                media_parts.push((format!("ppt/media/{}", asset.id), asset.bytes.to_vec()));
                media_types.insert(asset.format.extension(), asset.format.mime());
            }
        }
        let mut chart_rids = BTreeMap::new();
        let mut chart_rels: Vec<(String, String)> = Vec::new();
        for element in &slide.elements {
            if element.element_type == ElementType::Chart {
                if let Some(chart) = element.chart() {
                    chart_counter += 1;
                    let rid = format!("rIdChart{}", chart_rels.len() + 1);
                    chart_rids.insert(element.id.clone(), rid.clone());
                    chart_rels.push((rid, format!("../charts/chart{chart_counter}.xml")));
                    add(
                        &format!("ppt/charts/chart{chart_counter}.xml"),
                        Some(
                            "application/vnd.openxmlformats-officedocument.drawingml.chart+xml"
                                .to_string(),
                        ),
                        present_chart_xml(&chart),
                    );
                }
            }
        }
        let mut xml = slide_xml(document, slide, &transition, &picture_rids, &chart_rids);
        for (rid, nv_pr) in &clips {
            let plain = format!("<p:nvPr/></p:nvPicPr><p:blipFill><a:blip r:embed=\"{rid}\"/>");
            let playing = format!("{nv_pr}</p:nvPicPr><p:blipFill><a:blip r:embed=\"{rid}\"/>");
            xml = xml.replace(&plain, &playing);
        }
        add(
            &format!("ppt/slides/slide{number}.xml"),
            Some(format!("{CT}.slide+xml")),
            xml,
        );
        let mut rels = vec![(
            "rId1",
            "slideLayout",
            "../slideLayouts/slideLayout1.xml".to_string(),
        )];
        for (rid, target) in &picture_rels {
            rels.push((rid.as_str(), "image", target.clone()));
        }
        for (rid, target) in &chart_rels {
            rels.push((rid.as_str(), "chart", target.clone()));
        }
        for (rid, kind, target) in &clip_rels {
            rels.push((rid.as_str(), kind, target.clone()));
        }
        if !slide.speaker_notes.trim().is_empty() {
            rels.push((
                "rId2",
                "notesSlide",
                format!("../notesSlides/notesSlide{number}.xml"),
            ));
            add(
                &format!("ppt/notesSlides/notesSlide{number}.xml"),
                Some(format!("{CT}.notesSlide+xml")),
                notes_slide_xml(&slide.speaker_notes),
            );
            add(
                &format!("ppt/notesSlides/_rels/notesSlide{number}.xml.rels"),
                None,
                relationships(&[
                    (
                        "rId1",
                        "notesMaster",
                        "../notesMasters/notesMaster1.xml".into(),
                    ),
                    ("rId2", "slide", format!("../slides/slide{number}.xml")),
                ]),
            );
        }
        add(
            &format!("ppt/slides/_rels/slide{number}.xml.rels"),
            None,
            relationships(&rels),
        );
    }

    add(
        "docProps/core.xml",
        Some("application/vnd.openxmlformats-package.core-properties+xml".into()),
        format!(
            "{XML_DECL}<cp:coreProperties xmlns:cp=\"http://schemas.openxmlformats.org/package/2006/metadata/core-properties\" xmlns:dc=\"http://purl.org/dc/elements/1.1/\" xmlns:dcterms=\"http://purl.org/dc/terms/\" xmlns:dcmitype=\"http://purl.org/dc/dcmitype/\" xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\"><dc:title>{}</dc:title><dc:creator>{}</dc:creator></cp:coreProperties>",
            esc(&document.title),
            esc(&document.author)
        ),
    );
    add(
        "docProps/app.xml",
        Some("application/vnd.openxmlformats-officedocument.extended-properties+xml".into()),
        format!(
            "{XML_DECL}<Properties xmlns=\"http://schemas.openxmlformats.org/officeDocument/2006/extended-properties\"><Application>Loom Present</Application><Slides>{}</Slides><PresentationFormat>{}</PresentationFormat></Properties>",
            document.slides.len(),
            if document.aspect_ratio_wide {
                "Widescreen"
            } else {
                "On-screen Show (4:3)"
            }
        ),
    );

    let mut content_types = format!(
        "{XML_DECL}<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\"><Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/><Default Extension=\"xml\" ContentType=\"application/xml\"/>"
    );
    for (extension, mime) in &media_types {
        content_types.push_str(&format!(
            "<Default Extension=\"{extension}\" ContentType=\"{mime}\"/>"
        ));
    }
    for (part, ct) in &overrides {
        content_types.push_str(&format!(
            "<Override PartName=\"{part}\" ContentType=\"{ct}\"/>"
        ));
    }
    content_types.push_str("</Types>");

    let root_rels = relationships(&[
        ("rId1", "officeDocument", "ppt/presentation.xml".into()),
        ("rId2", "extended-properties", "docProps/app.xml".into()),
    ])
    .replace(
        "</Relationships>",
        "<Relationship Id=\"rId3\" Type=\"http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties\" Target=\"docProps/core.xml\"/></Relationships>",
    );

    let mut archive = PackageArchive::new();
    let mut put = |path: &str, xml: &str| {
        archive
            .add(path, xml.as_bytes().to_vec())
            .map_err(|e| format!("pptx export failed: {e}"))
    };
    put("[Content_Types].xml", &content_types)?;
    put("_rels/.rels", &root_rels)?;
    for (path, xml) in &parts {
        put(path, xml)?;
    }
    for (path, bytes) in media_parts {
        archive
            .add(&path, bytes)
            .map_err(|e| format!("pptx export failed: {e}"))?;
    }
    archive
        .to_bytes()
        .map_err(|e| format!("pptx export failed: {e}"))
}

#[cfg(test)]
#[path = "pptx_export_tests.rs"]
mod tests;
