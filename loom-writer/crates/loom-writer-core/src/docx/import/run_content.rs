//! Text and inline footnote references from one WordprocessingML run.

use super::{extract_attribute_value, find_tag_start, xml_unescape, LocalFootnoteReference};

/// Parses text and inline footnote references from one WordprocessingML run.
pub(super) fn parse_run_content(
    r_xml: &str,
) -> Result<(String, Vec<LocalFootnoteReference>), String> {
    let mut out = String::new();
    let mut footnotes = Vec::new();
    let mut cursor = 0usize;
    while cursor < r_xml.len() {
        let rest = &r_xml[cursor..];
        let t_pos = find_tag_start(rest, "w:t");
        let del_text_pos = find_tag_start(rest, "w:delText");
        let tab_pos = find_tag_start(rest, "w:tab");
        let br_pos = find_tag_start(rest, "w:br");
        let cr_pos = find_tag_start(rest, "w:cr");
        let footnote_pos = find_tag_start(rest, "w:footnoteReference");

        let mut next_action: Option<(&str, usize)> = None;
        for (kind, position) in [
            ("t", t_pos),
            ("delText", del_text_pos),
            ("tab", tab_pos),
            ("br", br_pos),
            ("cr", cr_pos),
            ("footnote", footnote_pos),
        ] {
            if let Some(position) = position {
                if next_action.map_or(true, |(_, current)| position < current) {
                    next_action = Some((kind, position));
                }
            }
        }

        match next_action {
            Some(("t", position)) | Some(("delText", position)) => {
                let tag_name = if next_action.is_some_and(|(kind, _)| kind == "delText") {
                    "w:delText"
                } else {
                    "w:t"
                };
                let tag_start = cursor + position;
                let open_end = r_xml[tag_start..]
                    .find('>')
                    .ok_or_else(|| format!("malformed DOCX {tag_name} tag"))?
                    + tag_start;
                let content_start = open_end + 1;
                let close_tag = format!("</{tag_name}>");
                let close_relative = r_xml[content_start..]
                    .find(&close_tag)
                    .ok_or_else(|| format!("malformed DOCX {tag_name} element"))?;
                let content = &r_xml[content_start..content_start + close_relative];
                out.push_str(&xml_unescape(content));
                cursor = content_start + close_relative + close_tag.len();
            }
            Some(("tab", position)) => {
                out.push('\t');
                let tag_start = cursor + position;
                let open_end = r_xml[tag_start..]
                    .find('>')
                    .ok_or_else(|| "malformed DOCX w:tab tag".to_string())?;
                cursor = tag_start + open_end + 1;
            }
            Some(("br", position)) => {
                let tag_start = cursor + position;
                let open_end = r_xml[tag_start..]
                    .find('>')
                    .ok_or_else(|| "malformed DOCX w:br tag".to_string())?
                    + tag_start;
                let page = r_xml[tag_start..open_end].contains("w:type=\"page\"");
                out.push(if page { '\u{c}' } else { '\u{b}' });
                cursor = open_end + 1;
            }
            Some(("cr", position)) => {
                out.push('\u{b}');
                let tag_start = cursor + position;
                let open_end = r_xml[tag_start..]
                    .find('>')
                    .ok_or_else(|| "malformed DOCX w:cr tag".to_string())?;
                cursor = tag_start + open_end + 1;
            }
            Some(("footnote", position)) => {
                let tag_start = cursor + position;
                let open_end = r_xml[tag_start..]
                    .find('>')
                    .ok_or_else(|| "malformed DOCX w:footnoteReference tag".to_string())?
                    + tag_start;
                let tag = &r_xml[tag_start..=open_end];
                let raw_id = extract_attribute_value(tag, "w:id")
                    .ok_or_else(|| "DOCX footnote reference is missing w:id".to_string())?;
                let ooxml_id = raw_id
                    .parse::<i32>()
                    .map_err(|_| format!("DOCX footnote reference has invalid w:id {raw_id:?}"))?;
                footnotes.push(LocalFootnoteReference {
                    ooxml_id,
                    offset: out.len(),
                });
                if tag.ends_with("/>") {
                    cursor = open_end + 1;
                } else {
                    let close = "</w:footnoteReference>";
                    let content_start = open_end + 1;
                    let close_relative = r_xml[content_start..]
                        .find(close)
                        .ok_or_else(|| "malformed DOCX footnote reference element".to_string())?;
                    if !r_xml[content_start..content_start + close_relative]
                        .trim()
                        .is_empty()
                    {
                        return Err("DOCX footnote reference must be empty".into());
                    }
                    cursor = content_start + close_relative + close.len();
                }
            }
            _ => break,
        }
    }
    Ok((out, footnotes))
}
