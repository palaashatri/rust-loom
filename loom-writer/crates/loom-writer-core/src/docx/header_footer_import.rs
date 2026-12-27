//! Bounded WordprocessingML import for Writer headers and footers.

use std::collections::BTreeMap;

use loom_package::zip::PackageArchive;
use quick_xml::{
    events::{BytesStart, Event},
    Reader,
};

use super::super::inline_style::{attribute_value, property_tag_with_start};
use super::{FOOTER_REL, HEADER_REL, MAX_PART_XML_BYTES};
use crate::{HeaderFooterConfig, PageNumberFormat, MAX_HEADER_FOOTER_TEXT_BYTES};

pub(super) fn import_config(
    document_xml: &str,
    archive: &PackageArchive,
) -> Result<HeaderFooterConfig, String> {
    let section = section_xml(document_xml)?;
    let has_title_page = parse_on_off_property(&section, "w:titlePg")?;
    if let Some(bytes) = archive.get("word/settings.xml") {
        if bytes.len() > MAX_PART_XML_BYTES {
            return Err(format!(
                "word/settings.xml exceeds the {MAX_PART_XML_BYTES}-byte import limit"
            ));
        }
        // `w:evenAndOddHeaders` only selects a second header/footer variant
        // that Writer cannot model. Import the default (odd) variant below
        // and let `inspect_docx_unsupported` warn; the setting itself is
        // valid WordprocessingML, not corruption.
    }

    let references = parse_references(&section)?;
    let relationships = parse_relationships(archive)?;
    let header = read_reference(
        &references.header_default,
        HEADER_REL,
        &relationships,
        archive,
    )?;
    let footer = read_reference(
        &references.footer_default,
        FOOTER_REL,
        &relationships,
        archive,
    )?;
    let first_header = read_reference(
        &references.header_first,
        HEADER_REL,
        &relationships,
        archive,
    )?;
    let first_footer = read_reference(
        &references.footer_first,
        FOOTER_REL,
        &relationships,
        archive,
    )?;
    // Custom first-page header/footer content cannot be represented (Writer
    // models only first-page suppression via `w:titlePg`). The default
    // header/footer above still imports; `inspect_docx_unsupported` warns
    // about the dropped first-page variant.
    let _ = (&first_header, &first_footer);

    let header_text = header
        .as_ref()
        .map_or_else(String::new, |part| part.text.clone());
    let footer_text = footer
        .as_ref()
        .map_or_else(String::new, |part| part.text.clone());
    let alignment = merge_alignment(
        header
            .as_ref()
            .filter(|part| !part.text.is_empty())
            .map(|part| part.alignment.as_str()),
        footer
            .as_ref()
            .filter(|part| !part.text.is_empty())
            .map(|part| part.alignment.as_str()),
    )?;
    let config = HeaderFooterConfig {
        header_text,
        footer_text,
        alignment: if alignment == "left" {
            String::new()
        } else {
            alignment.into()
        },
        page_number_format: parse_page_number_format(&section)?,
        different_first_page: has_title_page,
        ..Default::default()
    };
    config.validate().map_err(str::to_owned)?;
    Ok(config)
}

fn section_xml(document_xml: &str) -> Result<String, String> {
    let mut reader = Reader::from_str(document_xml);
    let mut found = Vec::new();
    let mut section_start = None;
    let mut sect_pr_change_depth = 0usize;
    let mut skip_start: Option<usize> = None;
    let mut skipped_ranges: Vec<(usize, usize)> = Vec::new();
    loop {
        let before = usize::try_from(reader.buffer_position())
            .map_err(|_| "invalid document XML position".to_string())?;
        match reader.read_event() {
            Ok(Event::Start(tag)) if tag.name().as_ref() == b"w:sectPrChange" => {
                if sect_pr_change_depth == 0 && section_start.is_some() {
                    skip_start = Some(before);
                }
                sect_pr_change_depth += 1;
            }
            Ok(Event::End(tag)) if tag.name().as_ref() == b"w:sectPrChange" => {
                if sect_pr_change_depth > 0 {
                    sect_pr_change_depth -= 1;
                    if sect_pr_change_depth == 0 {
                        if let Some(s) = skip_start.take() {
                            let end = usize::try_from(reader.buffer_position())
                                .map_err(|_| "invalid document XML position".to_string())?;
                            skipped_ranges.push((s, end));
                        }
                    }
                }
            }
            Ok(Event::Start(tag)) if tag.name().as_ref() == b"w:sectPr" => {
                if sect_pr_change_depth == 0 && section_start.replace(before).is_some() {
                    return Err("nested document section properties are malformed".into());
                }
            }
            Ok(Event::Empty(tag)) if tag.name().as_ref() == b"w:sectPr" => {
                if sect_pr_change_depth == 0 {
                    let end = usize::try_from(reader.buffer_position())
                        .map_err(|_| "invalid document XML position".to_string())?;
                    found.push(document_xml[before..end].to_string());
                }
            }
            Ok(Event::End(tag)) if tag.name().as_ref() == b"w:sectPr" => {
                if sect_pr_change_depth == 0 {
                    let start = section_start
                        .take()
                        .ok_or_else(|| "section properties end without a start".to_string())?;
                    let end = usize::try_from(reader.buffer_position())
                        .map_err(|_| "invalid document XML position".to_string())?;
                    let mut live = String::with_capacity(end - start);
                    let mut pos = start;
                    for (rs, re) in skipped_ranges.drain(..) {
                        if rs >= pos && re <= end {
                            live.push_str(&document_xml[pos..rs]);
                            pos = re;
                        }
                    }
                    live.push_str(&document_xml[pos..end]);
                    found.push(live);
                }
            }
            Ok(Event::Eof) => break,
            Ok(_) => {}
            Err(_) => return Err("malformed document.xml while reading section properties".into()),
        }
    }
    if section_start.is_some() {
        return Err("malformed document.xml while reading section properties".into());
    }
    // Writer models one header/footer configuration. With section breaks the
    // final (body-level) section properties carry the references the document
    // ends with, so they win; `inspect_docx_unsupported` warns that earlier
    // sections were collapsed. Rejecting the file would lose every section's
    // text for a header-placement detail.
    Ok(found.pop().unwrap_or_default())
}

#[derive(Default)]
struct References {
    header_default: Option<String>,
    header_first: Option<String>,
    footer_default: Option<String>,
    footer_first: Option<String>,
}

fn parse_references(section: &str) -> Result<References, String> {
    let mut reader = Reader::from_str(section);
    let decoder = reader.decoder();
    let mut references = References::default();
    loop {
        match reader.read_event() {
            Ok(Event::Start(tag) | Event::Empty(tag)) => {
                let name = tag.name().as_ref().to_vec();
                if name != b"w:headerReference" && name != b"w:footerReference" {
                    continue;
                }
                let header = name == b"w:headerReference";
                let reference_type =
                    tag_attribute(&tag, b"w:type", decoder)?.unwrap_or_else(|| "default".into());
                let id = tag_attribute(&tag, b"r:id", decoder)?
                    .ok_or_else(|| "header/footer reference is missing r:id".to_string())?;
                let slot = match (header, reference_type.as_str()) {
                    (true, "default") => &mut references.header_default,
                    (true, "first") => &mut references.header_first,
                    (false, "default") => &mut references.footer_default,
                    (false, "first") => &mut references.footer_first,
                    // Even-page (and any future) variants have no Writer
                    // model; the default variant imports and inspect warns.
                    _ => continue,
                };
                if slot.is_some() {
                    continue;
                }
                *slot = Some(id);
            }
            Ok(Event::Eof) => break,
            Ok(_) => {}
            Err(_) => return Err("malformed section reference XML".into()),
        }
    }
    Ok(references)
}

#[derive(Debug)]
struct Relationship {
    kind: String,
    target: String,
    external: bool,
}

fn parse_relationships(archive: &PackageArchive) -> Result<BTreeMap<String, Relationship>, String> {
    let Some(bytes) = archive.get("word/_rels/document.xml.rels") else {
        return Ok(BTreeMap::new());
    };
    if bytes.len() > MAX_PART_XML_BYTES {
        return Err(format!(
            "document relationships exceed the {MAX_PART_XML_BYTES}-byte import limit"
        ));
    }
    let source = std::str::from_utf8(bytes)
        .map_err(|_| "document relationships are not valid UTF-8".to_string())?;
    let mut reader = Reader::from_str(source);
    let decoder = reader.decoder();
    let mut relationships = BTreeMap::new();
    loop {
        match reader.read_event() {
            Ok(Event::Start(tag) | Event::Empty(tag)) if tag.name().as_ref() == b"Relationship" => {
                let Some(id) = tag_attribute(&tag, b"Id", decoder)? else {
                    continue;
                };
                let Some(kind) = tag_attribute(&tag, b"Type", decoder)? else {
                    continue;
                };
                let target = tag_attribute(&tag, b"Target", decoder)?
                    .ok_or_else(|| format!("relationship {id} is missing Target"))?;
                if target.len() > 1_024 {
                    return Err("relationship target is too long".into());
                }
                let external = tag_attribute(&tag, b"TargetMode", decoder)?
                    .is_some_and(|mode| mode.eq_ignore_ascii_case("external"));
                if relationships
                    .insert(
                        id.clone(),
                        Relationship {
                            kind,
                            target,
                            external,
                        },
                    )
                    .is_some()
                {
                    return Err(format!("duplicate document relationship Id {id}"));
                }
            }
            Ok(Event::Eof) => break,
            Ok(_) => {}
            Err(_) => return Err("malformed document relationships XML".into()),
        }
    }
    Ok(relationships)
}

#[derive(Debug)]
struct PartContent {
    text: String,
    alignment: String,
}

/// The package part a header/footer reference resolves to, or `None` when the
/// importer reads no part for it. Both the importer and the loss inspector use
/// this, so they always agree on which parts count.
fn resolve_reference(
    id: &Option<String>,
    expected_kind: &str,
    relationships: &BTreeMap<String, Relationship>,
    archive: &PackageArchive,
) -> Result<Option<String>, String> {
    let Some(id) = id else { return Ok(None) };
    let Some(relationship) = relationships.get(id) else {
        // A dangling header/footer reference has no text to lose; treat the
        // variant as absent rather than rejecting the whole document.
        return Ok(None);
    };
    if relationship.kind != expected_kind || relationship.external {
        // External or mistyped header/footer parts cannot be read from the
        // package. Their bytes live outside the document body, so importing
        // without this variant (inspect warns) loses no body text.
        return Ok(None);
    }
    let path = resolve_target(&relationship.target)?;
    Ok(archive.get(&path).is_some().then_some(path))
}

/// Package paths of the header and footer parts the final section references,
/// in the same resolution the importer uses.
pub(in crate::docx) fn resolved_part_paths(
    document_xml: &str,
    archive: &PackageArchive,
) -> Result<Vec<String>, String> {
    let section = section_xml(document_xml)?;
    let references = parse_references(&section)?;
    let relationships = parse_relationships(archive)?;
    let slots = [
        (&references.header_default, HEADER_REL),
        (&references.header_first, HEADER_REL),
        (&references.footer_default, FOOTER_REL),
        (&references.footer_first, FOOTER_REL),
    ];
    let mut paths = Vec::new();
    for (id, kind) in slots {
        if let Some(path) = resolve_reference(id, kind, &relationships, archive)? {
            paths.push(path);
        }
    }
    Ok(paths)
}

fn read_reference(
    id: &Option<String>,
    expected_kind: &str,
    relationships: &BTreeMap<String, Relationship>,
    archive: &PackageArchive,
) -> Result<Option<PartContent>, String> {
    let Some(path) = resolve_reference(id, expected_kind, relationships, archive)? else {
        return Ok(None);
    };
    let Some(bytes) = archive.get(&path) else {
        return Ok(None);
    };
    if bytes.len() > MAX_PART_XML_BYTES {
        return Err(format!(
            "header/footer part exceeds the {MAX_PART_XML_BYTES}-byte import limit"
        ));
    }
    let part_xml = std::str::from_utf8(bytes)
        .map_err(|_| format!("header/footer part {path} is not valid UTF-8"))?;
    parse_part(part_xml).map(Some)
}

pub(in crate::docx) fn resolve_target(target: &str) -> Result<String, String> {
    if target.is_empty()
        || target
            .chars()
            .any(|character| matches!(character, '\\' | '%' | ':' | '?' | '#'))
    {
        return Err("invalid header/footer relationship target".into());
    }
    let absolute = target.starts_with('/');
    let mut components: Vec<String> = if absolute {
        Vec::new()
    } else {
        vec!["word".into()]
    };
    for component in target.trim_start_matches('/').split('/') {
        match component {
            "" | "." => {}
            ".." => {
                if components.pop().is_none() {
                    return Err("header/footer relationship escapes the package".into());
                }
            }
            value => components.push(value.to_string()),
        }
    }
    if components.is_empty() {
        return Err("invalid header/footer relationship target".into());
    }
    Ok(components.join("/"))
}

#[derive(Debug)]
struct Field {
    instruction: String,
    result_phase: bool,
    simple: bool,
    /// Text the field displayed before its end marker. Kept so an
    /// unmodeled field (DATE, REF, ...) imports its displayed text instead
    /// of vanishing or rejecting the whole header.
    result: String,
}

fn parse_part(source: &str) -> Result<PartContent, String> {
    let mut reader = Reader::from_str(source);
    let decoder = reader.decoder();
    let mut output = String::new();
    let mut alignment = None::<String>;
    let mut paragraph_alignment = "left".to_string();
    // Paragraph depth, not a flag: textboxes and table cells nest
    // paragraphs inside other structure in ordinary Word files.
    let mut paragraph_depth = 0usize;
    let mut paragraph_start_len = 0usize;
    // Inside `w:pPr`/`w:rPr`, elements like `w:tab` define stops and
    // properties rather than run content; only alignment is read there.
    let mut properties_depth = 0usize;
    let mut in_text = false;
    let mut in_instruction = false;
    // Text a tracked deletion removed: it is not part of the header any more.
    let mut in_deleted = false;
    let mut fields: Vec<Field> = Vec::new();
    let mut root_seen = false;
    let mut root_closed = false;
    let mut root_name: Option<Vec<u8>> = None;
    loop {
        match reader.read_event() {
            Ok(Event::Start(tag)) => {
                let name = tag.name().as_ref().to_vec();
                if !root_seen {
                    if name != b"w:hdr" && name != b"w:ftr" {
                        return Err("header/footer part has an unexpected root element".into());
                    }
                    root_seen = true;
                    root_name = Some(name.clone());
                } else if root_closed || name == b"w:hdr" || name == b"w:ftr" {
                    return Err("header/footer part has a nested or trailing root element".into());
                }
                // Any other element is a container to walk through, not a
                // reason to reject the file: Word and LibreOffice put
                // `w:pStyle`, run properties, hyperlinks, tables and
                // textboxes around ordinary header text. Their `w:t`
                // descendants are captured below; formatting-only elements
                // carry no text and are simply passed over.
                match name.as_slice() {
                    b"w:pPr" | b"w:rPr" => properties_depth += 1,
                    b"w:p" => {
                        if paragraph_depth == 0 {
                            paragraph_alignment = "left".into();
                            paragraph_start_len = output.len();
                        }
                        paragraph_depth += 1;
                    }
                    b"w:t" => in_text = true,
                    b"w:delText" | b"w:delInstrText" => in_deleted = true,
                    b"w:instrText" => in_instruction = true,
                    b"w:jc" => set_alignment(
                        &mut paragraph_alignment,
                        tag_attribute(&tag, b"w:val", decoder)?.as_deref(),
                    ),
                    b"w:fldSimple" => {
                        let instruction =
                            bounded_instruction(tag_attribute(&tag, b"w:instr", decoder)?);
                        fields.push(Field {
                            instruction,
                            result_phase: true,
                            simple: true,
                            result: String::new(),
                        });
                    }
                    b"w:fldChar" => {
                        apply_field_char(&mut fields, &mut output, &tag, decoder)?;
                        if output.len() > MAX_HEADER_FOOTER_TEXT_BYTES + 1 {
                            return Err("header/footer text exceeds the 2048-byte limit".into());
                        }
                    }
                    _ => {}
                }
            }
            Ok(Event::Empty(tag)) => {
                let name = tag.name().as_ref().to_vec();
                if !root_seen {
                    if name != b"w:hdr" && name != b"w:ftr" {
                        return Err("header/footer part has an unexpected root element".into());
                    }
                    root_seen = true;
                    root_closed = true;
                    root_name = Some(name.clone());
                    continue;
                }
                if root_closed || name == b"w:hdr" || name == b"w:ftr" {
                    return Err("header/footer part has a nested or trailing root element".into());
                }
                match name.as_slice() {
                    b"w:tab" if properties_depth == 0 => push_text(&mut output, "\t", &mut fields)?,
                    // A break inside a one-line header/footer is a word
                    // separator, not a reason to reject the document.
                    b"w:br" if properties_depth == 0 => push_text(&mut output, " ", &mut fields)?,
                    b"w:jc" => set_alignment(
                        &mut paragraph_alignment,
                        tag_attribute(&tag, b"w:val", decoder)?.as_deref(),
                    ),
                    b"w:fldChar" => apply_field_char(&mut fields, &mut output, &tag, decoder)?,
                    b"w:fldSimple" => {
                        let instruction =
                            bounded_instruction(tag_attribute(&tag, b"w:instr", decoder)?);
                        push_field(&mut output, &instruction, "", &mut fields)?;
                    }
                    _ => {}
                }
            }
            Ok(Event::Text(event)) => {
                let decoded = event
                    .decode()
                    .map_err(|_| "invalid header/footer text encoding".to_string())?;
                let text = quick_xml::escape::unescape(decoded.as_ref())
                    .map_err(|_| "invalid XML entity in header/footer text".to_string())?;
                if in_deleted {
                    continue;
                }
                if in_instruction {
                    if let Some(field) = fields.last_mut() {
                        let room = 256usize.saturating_sub(field.instruction.len());
                        let mut end = room.min(text.len());
                        while end > 0 && !text.is_char_boundary(end) {
                            end -= 1;
                        }
                        field.instruction.push_str(&text[..end]);
                    }
                } else if in_text {
                    push_text(&mut output, &text, &mut fields)?;
                } else if !text.trim().is_empty() {
                    // Text under an element we do not model (a drawing's
                    // text body, a textbox) is still document text: capture
                    // it rather than rejecting the part or dropping it.
                    push_text(&mut output, &text, &mut fields)?;
                }
            }
            Ok(Event::End(tag)) => match tag.name().as_ref() {
                b"w:pPr" | b"w:rPr" => properties_depth = properties_depth.saturating_sub(1),
                b"w:t" => in_text = false,
                b"w:delText" | b"w:delInstrText" => in_deleted = false,
                b"w:instrText" => in_instruction = false,
                b"w:fldSimple" => {
                    if let Some(field) = fields.pop() {
                        if field.simple {
                            push_field(
                                &mut output,
                                &field.instruction,
                                &field.result.clone(),
                                &mut fields,
                            )?;
                        }
                    }
                }
                b"w:p" => {
                    paragraph_depth = paragraph_depth.saturating_sub(1);
                    if paragraph_depth == 0 {
                        if output.len() > paragraph_start_len {
                            // The first paragraph that actually carries text
                            // sets the alignment; later differing alignments
                            // are approximated away instead of failing.
                            alignment.get_or_insert_with(|| paragraph_alignment.clone());
                        }
                        if output.len() > paragraph_start_len
                            && !output.is_empty()
                            && !output.ends_with(' ')
                        {
                            output.push(' ');
                        }
                    }
                }
                b"w:hdr" | b"w:ftr" => {
                    if root_closed || root_name.as_deref() != Some(tag.name().as_ref()) {
                        return Err("header/footer root closes more than once".into());
                    }
                    root_closed = true;
                }
                _ => {}
            },
            Ok(Event::Eof) => break,
            Ok(_) => {}
            Err(_) => return Err("malformed header/footer XML".into()),
        }
        if output.len() > MAX_HEADER_FOOTER_TEXT_BYTES + 1 {
            return Err("header/footer text exceeds the 2048-byte limit".into());
        }
    }
    if !root_seen || !root_closed {
        return Err("header/footer part is missing a complete root element".into());
    }
    while let Some(field) = fields.pop() {
        // An unclosed field still displayed its result text; keep it.
        push_field(
            &mut output,
            &field.instruction,
            &field.result.clone(),
            &mut fields,
        )?;
    }
    while output.ends_with(' ') || output.ends_with('\n') {
        output.pop();
    }
    if output.len() > MAX_HEADER_FOOTER_TEXT_BYTES {
        return Err("header/footer text exceeds the 2048-byte limit".into());
    }
    Ok(PartContent {
        text: output,
        alignment: alignment.unwrap_or_else(|| "left".into()),
    })
}

fn set_alignment(current: &mut String, value: Option<&str>) {
    // Justified/distributed and logical alignments have no distinct Writer
    // header alignment; keep the paragraph's current alignment instead of
    // rejecting the document over a justification detail.
    if let Some(value) = value.filter(|value| matches!(*value, "left" | "center" | "right")) {
        *current = value.into();
    }
}

fn apply_field_char(
    fields: &mut Vec<Field>,
    out: &mut String,
    tag: &BytesStart<'_>,
    decoder: quick_xml::encoding::Decoder,
) -> Result<(), String> {
    let Some(kind) = tag_attribute(tag, b"w:fldCharType", decoder)? else {
        return Ok(());
    };
    match kind.as_str() {
        "begin" => {
            fields.push(Field {
                instruction: String::new(),
                result_phase: false,
                simple: false,
                result: String::new(),
            });
        }
        "separate" => {
            if let Some(field) = fields.last_mut() {
                if !field.simple {
                    field.result_phase = true;
                }
            }
        }
        "end" => {
            if let Some(field) = fields.pop() {
                let result = field.result.clone();
                push_field(out, &field.instruction, &result, fields)?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn bounded_instruction(instruction: Option<String>) -> String {
    let mut instruction = instruction.unwrap_or_default();
    if instruction.len() > 256 {
        let mut end = 256usize;
        while end > 0 && !instruction.is_char_boundary(end) {
            end -= 1;
        }
        instruction.truncate(end);
    }
    instruction
}

fn push_text(out: &mut String, text: &str, fields: &mut [Field]) -> Result<(), String> {
    if let Some(field) = fields.last_mut() {
        if field.result_phase {
            // Buffer the displayed result so an unmodeled field can keep
            // it; PAGE/NUMPAGES results are replaced at the field end.
            if field.result.len().saturating_add(text.len()) <= MAX_HEADER_FOOTER_TEXT_BYTES + 1 {
                field.result.push_str(text);
            }
            return Ok(());
        }
    }
    if out.len().saturating_add(text.len()) > MAX_HEADER_FOOTER_TEXT_BYTES + 1 {
        return Err("header/footer text exceeds the 2048-byte limit".into());
    }
    out.push_str(text);
    Ok(())
}

fn push_field(
    out: &mut String,
    instruction: &str,
    result: &str,
    fields: &mut [Field],
) -> Result<(), String> {
    let token = match instruction
        .split_whitespace()
        .next()
        .unwrap_or_default()
        .to_ascii_uppercase()
        .as_str()
    {
        "PAGE" => "{page}",
        "NUMPAGES" => "{total}",
        // An unmodeled field keeps the text it displayed in the source
        // (a date string, a cross-reference label, ...) instead of
        // rejecting the header or vanishing.
        _ => "",
    };
    let piece: &str = if token.is_empty() { result } else { token };
    if piece.is_empty() {
        return Ok(());
    }
    push_text(out, piece, fields)
}

fn tag_attribute(
    tag: &BytesStart<'_>,
    name: &[u8],
    decoder: quick_xml::encoding::Decoder,
) -> Result<Option<String>, String> {
    for attribute in tag.attributes() {
        let attribute = attribute.map_err(|_| "malformed header/footer attribute".to_string())?;
        if attribute.key.as_ref() == name {
            return attribute
                .decoded_and_normalized_value(quick_xml::XmlVersion::Implicit1_0, decoder)
                .map(|value| Some(value.into_owned()))
                .map_err(|_| "invalid header/footer attribute encoding".to_string());
        }
    }
    Ok(None)
}

fn merge_alignment<'a>(
    header: Option<&'a str>,
    footer: Option<&'a str>,
) -> Result<&'a str, String> {
    // One alignment serves both variants; the header's wins when they
    // differ instead of rejecting the document.
    match (header, footer) {
        (Some(value), _) | (_, Some(value)) => Ok(value),
        (None, None) => Ok("left"),
    }
}

fn parse_page_number_format(section: &str) -> Result<PageNumberFormat, String> {
    let Some((_, tag)) = property_tag_with_start(section, "w:pgNumType") else {
        return Ok(PageNumberFormat::Arabic);
    };
    // A start other than 1 and unmodeled formats (lowerLetter, ...) are
    // approximated as decimal numbering from 1 rather than failing.
    match attribute_value(tag, "w:fmt")
        .as_deref()
        .unwrap_or("decimal")
    {
        "upperRoman" => Ok(PageNumberFormat::RomanUpper),
        "lowerRoman" => Ok(PageNumberFormat::RomanLower),
        "upperLetter" => Ok(PageNumberFormat::Alphabetical),
        _ => Ok(PageNumberFormat::Arabic),
    }
}

fn parse_on_off_property(source: &str, name: &str) -> Result<bool, String> {
    let Some((_, tag)) = property_tag_with_start(source, name) else {
        return Ok(false);
    };
    match attribute_value(tag, "w:val").as_deref() {
        None | Some("true" | "1" | "on") => Ok(true),
        _ => Ok(false),
    }
}
