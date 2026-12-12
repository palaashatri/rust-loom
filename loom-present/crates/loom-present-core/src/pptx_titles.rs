//! Slide-title level PowerPoint (`.pptx`) support: a titles-only exporter and a
//! title extractor that also reads decks written by [`crate::export_pptx`].

use crate::Slide;
use loom_package::zip::PackageArchive;

/// Archive prefix under which PPTX slide parts live.
const PPTX_SLIDE_PART_PREFIX: &str = "ppt/slides/slide";

/// Exports slide titles into a minimal valid `.pptx` archive: one slide part per title,
/// each carrying a single text paragraph. Round-trips through [`extract_pptx_titles`]
/// in order; empty titles are preserved as slides with empty first paragraphs.
///
/// This is the titles-only exporter. The full deck exporter is [`crate::export_pptx`].
pub fn export_pptx_from_titles(titles: &[String]) -> Result<Vec<u8>, String> {
    let mut content_overrides = String::new();
    let mut presentation_refs = String::new();
    let mut presentation_rels = String::new();
    let mut slide_parts: Vec<(String, Vec<u8>)> = Vec::new();

    for (index, title) in titles.iter().enumerate() {
        let number = index + 1;
        content_overrides.push_str(&format!(
            "<Override PartName=\"/ppt/slides/slide{number}.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.presentationml.slide+xml\"/>"
        ));
        presentation_refs.push_str(&format!(
            "<p:sldId id=\"{number}\" r:id=\"rIdSlide{number}\"/>"
        ));
        presentation_rels.push_str(&format!(
            "<Relationship Id=\"rIdSlide{number}\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide\" Target=\"slides/slide{number}.xml\"/>"
        ));

        let escaped = xml_escape_pptx(title);
        let slide_xml = format!(
            "<?xml version=\"1.0\"?><p:sld xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" xmlns:p=\"http://schemas.openxmlformats.org/presentationml/2006/main\"><p:cSld><p:spTree><p:sp><p:txBody><a:p><a:r><a:t>{escaped}</a:t></a:r></a:p></p:txBody></p:sp></p:spTree></p:cSld></p:sld>"
        );
        slide_parts.push((
            format!("ppt/slides/slide{number}.xml"),
            slide_xml.into_bytes(),
        ));
    }

    let mut parts: Vec<(String, Vec<u8>)> = vec![
        (
            "[Content_Types].xml".to_string(),
            format!(
                "<?xml version=\"1.0\"?><Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\"><Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/><Default Extension=\"xml\" ContentType=\"application/xml\"/><Override PartName=\"/ppt/presentation.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.presentationml.presentation.main+xml\"/>{content_overrides}</Types>"
            )
            .into_bytes(),
        ),
        (
            "_rels/.rels".to_string(),
            "<?xml version=\"1.0\"?><Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\"><Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument\" Target=\"ppt/presentation.xml\"/></Relationships>".to_string().into_bytes(),
        ),
        (
            "ppt/presentation.xml".to_string(),
            format!(
                "<?xml version=\"1.0\"?><p:presentation xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\" xmlns:p=\"http://schemas.openxmlformats.org/presentationml/2006/main\"><p:sldIdLst>{presentation_refs}</p:sldIdLst></p:presentation>"
            )
            .into_bytes(),
        ),
        (
            "ppt/_rels/presentation.xml.rels".to_string(),
            format!(
                "<?xml version=\"1.0\"?><Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">{presentation_rels}</Relationships>"
            )
            .into_bytes(),
        ),
    ];
    parts.extend(slide_parts);

    let mut archive = PackageArchive::new();
    for (path, data) in &parts {
        archive
            .add(path, data.clone())
            .map_err(|e| format!("pptx export failed: {e}"))?;
    }
    archive
        .to_bytes()
        .map_err(|e| format!("pptx export failed: {e}"))
}

/// Escapes XML attribute/text characters for presentation parts.
fn xml_escape_pptx(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// Extracts slide titles from a .pptx archive in slide order. Discovers slide parts among
/// archive paths matching `ppt/slides/slide<N>.xml`, sorts N numerically, then per slide
/// extracts the title: the first paragraph of a title placeholder (`<p:ph type="title"/>`
/// or `ctrTitle`) when the slide has one, otherwise the FIRST `<a:p>...</a:p>` paragraph's
/// concatenated `<a:t>` runs (documented heuristic: first paragraph = title line). Slides
/// whose title paragraph has no text yield an empty-string title. The five predefined XML
/// entities are unescaped in run text. Returns Err on unreadable archives or when no slide
/// parts exist.
///
/// This is a targeted byte scan, not a validating XML parser: malformed or unusual slide
/// markup degrades to an empty title rather than failing the whole import.
pub fn extract_pptx_titles(pptx_bytes: &[u8]) -> Result<Vec<String>, String> {
    let archive = PackageArchive::from_bytes(pptx_bytes)
        .map_err(|err| format!("unreadable pptx archive: {err}"))?;
    let mut slide_parts: Vec<(u64, &str)> = Vec::new();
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
            slide_parts.push((parsed, path));
        }
    }
    if slide_parts.is_empty() {
        return Err(
            "pptx archive contains no slide parts (expected ppt/slides/slide<N>.xml)".to_string(),
        );
    }
    slide_parts.sort_unstable_by_key(|(number, _)| *number);
    slide_parts
        .iter()
        .map(|(_, path)| {
            let data = archive
                .get(path)
                .ok_or_else(|| format!("missing slide part {path}"))?;
            Ok(pptx_slide_title(&String::from_utf8_lossy(data)))
        })
        .collect()
}

/// Convenience building a full outline-importable deck skeleton from a .pptx archive: one
/// [`Slide`] per extracted title (see [`extract_pptx_titles`]) with ids `pptx-slide-N`
/// (N is the 1-based slide position) and layout `imported-pptx`. Error conditions are
/// inherited from [`extract_pptx_titles`].
pub fn slides_from_pptx(pptx_bytes: &[u8]) -> Result<Vec<Slide>, String> {
    let archive = PackageArchive::from_bytes(pptx_bytes)
        .map_err(|err| format!("unreadable pptx archive: {err}"))?;
    let mut slide_parts: Vec<(u64, &str)> = Vec::new();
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
            slide_parts.push((parsed, path));
        }
    }
    if slide_parts.is_empty() {
        return Err(
            "pptx archive contains no slide parts (expected ppt/slides/slide<N>.xml)".to_string(),
        );
    }
    slide_parts.sort_unstable_by_key(|(number, _)| *number);
    let mut slides = Vec::with_capacity(slide_parts.len());
    for (index, (_, path)) in slide_parts.iter().enumerate() {
        let data = archive
            .get(path)
            .ok_or_else(|| format!("missing slide part {path}"))?;
        let raw = String::from_utf8_lossy(data);
        let xml_str = crate::pptx_layout::normalize_pptx_prefixes(&raw);
        let title = pptx_slide_title(&xml_str);
        let mut slide = Slide::new(format!("pptx-slide-{}", index + 1), title, "imported-pptx");
        let tables = crate::tables::extract_pptx_slide_tables(&xml_str);
        slide.elements.extend(tables);
        let charts = crate::charts::extract_pptx_slide_charts(&xml_str);
        slide.elements.extend(charts);
        slides.push(slide);
    }
    Ok(slides)
}

/// The slide's title: the first paragraph of its title placeholder when it has one,
/// otherwise the first paragraph on the slide.
pub(crate) fn pptx_slide_title(slide_xml: &str) -> String {
    // A producer may rename its namespace prefixes; the scanners below match
    // the conventional spelling, so normalize first (#136).
    let slide_xml = crate::pptx_layout::normalize_pptx_prefixes(slide_xml);
    match title_placeholder_span(&slide_xml) {
        Some((open, close)) => pptx_first_paragraph_title(&slide_xml[open..close]),
        None => pptx_first_paragraph_title(&slide_xml),
    }
}

/// Byte span of the first shape whose placeholder type is `title` or `ctrTitle`: from its
/// `<p:ph ...>` tag to the end of the enclosing `<p:sp>`.
fn title_placeholder_span(slide_xml: &str) -> Option<(usize, usize)> {
    let mut from = 0usize;
    while let Some(rel) = slide_xml[from..].find("<p:ph") {
        let start = from + rel;
        let after = start + "<p:ph".len();
        let tag_end = after + slide_xml[after..].find('>')?;
        let tag = &slide_xml[start..tag_end];
        let is_title = tag.contains("type=\"title\"") || tag.contains("type=\"ctrTitle\"");
        // A placeholder tag is the start of a shape only for `<p:ph ` and `<p:ph/>`,
        // never for a longer element name that shares the prefix.
        let named_ph = matches!(
            slide_xml.as_bytes().get(after),
            Some(b' ') | Some(b'/') | Some(b'>')
        );
        if named_ph && is_title {
            let end = slide_xml[tag_end..]
                .find("</p:sp>")
                .map(|offset| tag_end + offset)
                .unwrap_or(slide_xml.len());
            return Some((start, end));
        }
        from = tag_end;
    }
    None
}

/// Extracts the concatenated `<a:t>` run text of the FIRST `<a:p>` paragraph in a slide
/// part, or an empty string when the slide has no usable first paragraph.
fn pptx_first_paragraph_title(slide_xml: &str) -> String {
    let Some((open, close)) = next_xml_element_inner(slide_xml, 0, "a:p") else {
        return String::new();
    };
    let paragraph = &slide_xml[open..close];
    let mut title = String::new();
    let mut cursor = 0usize;
    while let Some((run_open, run_close)) = next_xml_element_inner(paragraph, cursor, "a:t") {
        title.push_str(&unescape_xml_entities(&paragraph[run_open..run_close]));
        cursor = run_close;
    }
    title
}

/// Scans `xml` from byte offset `from` for the inner span of the next `<tag ...>...</tag>`
/// element, returning `(inner_start, inner_end)`. Handles attribute-bearing open tags by
/// skipping ahead to the open tag's closing `>`; a self-closing `<tag/>` yields an empty
/// span so callers observe that the element existed without content. Longer tags that share
/// the prefix (such as `<a:pPr>` for tag `a:p`) are skipped. Returns None when no further
/// occurrence exists or an open tag is never closed.
fn next_xml_element_inner(xml: &str, from: usize, tag: &str) -> Option<(usize, usize)> {
    let open_needle = format!("<{tag}");
    let close_needle = format!("</{tag}>");
    let bytes = xml.as_bytes();
    let mut pos = from;
    while let Some(rel) = xml[pos..].find(&open_needle) {
        let after_name = pos + rel + open_needle.len();
        match bytes.get(after_name) {
            Some(b'>') | Some(b' ') | Some(b'\t') | Some(b'\r') | Some(b'\n') => {
                let inner_start =
                    after_name + bytes[after_name..].iter().position(|&b| b == b'>')? + 1;
                let close_rel = xml[inner_start..].find(&close_needle)?;
                return Some((inner_start, inner_start + close_rel));
            }
            Some(b'/') if bytes.get(after_name + 1) == Some(&b'>') => {
                return Some((after_name + 2, after_name + 2));
            }
            _ => pos = after_name,
        }
    }
    None
}

/// Unescapes XML entities in run text via the shared decoder: the five
/// predefined entities plus decimal and hexadecimal character references
/// (`&#49;`, `&#x2019;`), in a single pass so `&amp;#49;` stays literal.
/// Unknown or malformed entities pass through unchanged (#136).
fn unescape_xml_entities(text: &str) -> String {
    crate::pptx_layout::xml_unescape(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use loom_package::zip::PackageArchive;

    #[test]
    fn pptx_title_unescapes_entities_and_handles_empty_first_paragraphs() {
        fn one_slide_archive(slide_body: &str) -> Vec<u8> {
            let mut pptx = PackageArchive::new();
            pptx.add(
                "ppt/slides/slide1.xml",
                format!("<p:sld><p:cSld><p:spTree>{slide_body}</p:spTree></p:cSld></p:sld>")
                    .into_bytes(),
            )
            .unwrap();
            pptx.to_bytes().unwrap()
        }

        let entities = one_slide_archive(
            "<a:txBody><a:p>\
             <a:r><a:t>&amp;&lt;&gt;</a:t></a:r>\
             <a:r><a:t xml:space=\"preserve\"> &quot;&apos;</a:t></a:r>\
             </a:p>\
             <a:p><a:r><a:t>body ignored</a:t></a:r></a:p></a:txBody>",
        );
        assert_eq!(extract_pptx_titles(&entities).unwrap(), vec!["&<> \"'"]);

        let empty_first = one_slide_archive(
            "<a:txBody><a:p><a:endParaRPr lang=\"en-US\"/></a:p>\
             <a:p><a:r><a:t>body ignored</a:t></a:r></a:p></a:txBody>",
        );
        assert_eq!(extract_pptx_titles(&empty_first).unwrap(), vec![""]);
        let slides = slides_from_pptx(&empty_first).unwrap();
        assert_eq!(slides.len(), 1);
        assert_eq!(slides[0].title, "");
        assert_eq!(slides[0].layout, "imported-pptx");

        let self_closing = one_slide_archive(
            "<a:txBody><a:p/>\
             <a:p><a:r><a:t>body ignored</a:t></a:r></a:p></a:txBody>",
        );
        assert_eq!(extract_pptx_titles(&self_closing).unwrap(), vec![""]);

        let double_escape =
            one_slide_archive("<a:p><a:r><a:t>&amp;amp; stays literal</a:t></a:r></a:p>");
        assert_eq!(
            extract_pptx_titles(&double_escape).unwrap(),
            vec!["&amp; stays literal"]
        );
    }

    #[test]
    fn pptx_export_round_trips_through_import() {
        let titles = vec![
            "Opening".to_string(),
            "Split & <Escaped>".to_string(),
            String::new(),
            "Closing".to_string(),
        ];

        let pptx = export_pptx_from_titles(&titles).expect("export succeeds");
        let extracted = extract_pptx_titles(&pptx).expect("re-import succeeds");
        assert_eq!(extracted, titles);

        let many: Vec<String> = (0..12).map(|i| format!("Slide {i}")).collect();
        let big = export_pptx_from_titles(&many).unwrap();
        assert_eq!(extract_pptx_titles(&big).unwrap(), many);

        let deck = slides_from_pptx(&pptx).unwrap();
        assert_eq!(deck.len(), 4);
        assert_eq!(deck[2].title, "");

        let none = export_pptx_from_titles(&[]).unwrap();
        assert!(extract_pptx_titles(&none).is_err());
    }

    #[test]
    fn pptx_titles_decode_numeric_character_references() {
        fn one_slide_archive(slide_body: &str) -> Vec<u8> {
            let mut pptx = PackageArchive::new();
            pptx.add(
                "ppt/slides/slide1.xml",
                format!("<p:sld><p:cSld><p:spTree>{slide_body}</p:spTree></p:cSld></p:sld>")
                    .into_bytes(),
            )
            .unwrap();
            pptx.to_bytes().unwrap()
        }
        // Decimal and hex character references decode in titles, as in body
        // text (#136); a double-escaped reference stays literal.
        let refs = one_slide_archive(
            "<a:txBody><a:p><a:r><a:t>&#49;&#54;&#58;&#57; &#8212; it&#x2019;s</a:t></a:r></a:p></a:txBody>",
        );
        assert_eq!(
            extract_pptx_titles(&refs).unwrap(),
            vec!["16:9 \u{2014} it\u{2019}s"]
        );
        let escaped = one_slide_archive(
            "<a:txBody><a:p><a:r><a:t>&amp;#49; stays</a:t></a:r></a:p></a:txBody>",
        );
        assert_eq!(extract_pptx_titles(&escaped).unwrap(), vec!["&#49; stays"]);
    }

    #[test]
    fn renamed_prefix_import_matches_canonical_and_keeps_subtitle_centring() {
        // #136/#137: an equivalent-XML package whose producers renamed the
        // p:/a:/r: prefixes imports identically; a subtitle centred only by
        // its layout's list style stays centred, and the centring survives
        // an export/import round trip.
        const SLIDE: &str = "<p:sld xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" xmlns:p=\"http://schemas.openxmlformats.org/presentationml/2006/main\" xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\"><p:cSld><p:spTree>\
            <p:sp><p:nvSpPr><p:cNvPr id=\"2\" name=\"Title 1\"/><p:cNvSpPr/><p:nvPr><p:ph type=\"ctrTitle\"/></p:nvPr></p:nvSpPr><p:spPr/><p:txBody><a:p><a:r><a:t>&#49;&#54;&#58;&#57; &#8212; it&#x2019;s</a:t></a:r></a:p></p:txBody></p:sp>\
            <p:sp><p:nvSpPr><p:cNvPr id=\"3\" name=\"Subtitle 2\"/><p:cNvSpPr/><p:nvPr><p:ph type=\"subTitle\" idx=\"1\"/></p:nvPr></p:nvSpPr><p:spPr/><p:txBody><a:p><a:r><a:t>Prepared by the team</a:t></a:r></a:p></p:txBody></p:sp>\
            <p:sp><p:nvSpPr><p:cNvPr id=\"4\" name=\"Shape 3\"/><p:cNvSpPr/><p:nvPr/></p:nvSpPr><p:spPr><a:xfrm rot=\"1800000\"><a:off x=\"1219200\" y=\"2743200\"/><a:ext cx=\"3657600\" cy=\"1828800\"/></a:xfrm><a:prstGeom prst=\"roundRect\"><a:avLst/></a:prstGeom><a:solidFill><a:srgbClr val=\"FF0000\"/></a:solidFill></p:spPr><p:txBody><a:p><a:r><a:t>Shape</a:t></a:r></a:p></p:txBody></p:sp>\
            </p:spTree></p:cSld></p:sld>";
        const LAYOUT: &str = "<p:sldLayout xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" xmlns:p=\"http://schemas.openxmlformats.org/presentationml/2006/main\"><p:cSld><p:spTree>\
            <p:sp><p:nvSpPr><p:cNvPr id=\"2\" name=\"Title 1\"/><p:nvPr><p:ph type=\"ctrTitle\"/></p:nvPr></p:nvSpPr><p:spPr><a:xfrm><a:off x=\"457200\" y=\"274320\"/><a:ext cx=\"8229600\" cy=\"1143000\"/></a:xfrm></p:spPr><p:txBody><a:p><a:pPr algn=\"ctr\"/></a:p></p:txBody></p:sp>\
            <p:sp><p:nvSpPr><p:cNvPr id=\"3\" name=\"Subtitle 2\"/><p:nvPr><p:ph type=\"subTitle\" idx=\"1\"/></p:nvPr></p:nvSpPr><p:spPr><a:xfrm><a:off x=\"1219200\" y=\"1828800\"/><a:ext cx=\"7315200\" cy=\"914400\"/></a:xfrm></p:spPr><p:txBody><a:lstStyle><a:lvl1pPr algn=\"ctr\"><a:defRPr sz=\"2400\"/></a:lvl1pPr></a:lstStyle><a:p><a:r><a:t>Subtitle</a:t></a:r></a:p></p:txBody></p:sp>\
            </p:spTree></p:cSld></p:sldLayout>";
        const PRESENTATION: &str = "<p:presentation xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" xmlns:p=\"http://schemas.openxmlformats.org/presentationml/2006/main\"><p:sldSz cx=\"12192000\" cy=\"6858000\"/></p:presentation>";
        const RELS: &str = "<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\"><Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideLayout\" Target=\"../slideLayouts/slideLayout1.xml\"/></Relationships>";

        fn rename(xml: &str) -> String {
            xml.replace("xmlns:p=", "xmlns:pml=")
                .replace("xmlns:a=", "xmlns:dml=")
                .replace("xmlns:r=", "xmlns:rel=")
                .replace("<p:", "<pml:")
                .replace("</p:", "</pml:")
                .replace("<a:", "<dml:")
                .replace("</a:", "</dml:")
                .replace(" r:id=", " rel:id=")
        }
        fn archive(slide: &str, layout: &str, presentation: &str) -> Vec<u8> {
            let mut pptx = PackageArchive::new();
            pptx.add("ppt/presentation.xml", presentation.as_bytes().to_vec())
                .unwrap();
            pptx.add("ppt/slides/slide1.xml", slide.as_bytes().to_vec())
                .unwrap();
            pptx.add("ppt/slides/_rels/slide1.xml.rels", RELS.as_bytes().to_vec())
                .unwrap();
            pptx.add(
                "ppt/slideLayouts/slideLayout1.xml",
                layout.as_bytes().to_vec(),
            )
            .unwrap();
            pptx.to_bytes().unwrap()
        }
        type ElementSummary = (
            String,
            String,
            f32,
            f32,
            f32,
            f32,
            f32,
            Option<crate::TextAlign>,
        );
        fn summary(doc: &crate::PresentationDocument) -> Vec<ElementSummary> {
            doc.slides[0]
                .elements
                .iter()
                .map(|e| {
                    (
                        format!("{:?}", e.element_type),
                        e.content.clone(),
                        e.x,
                        e.y,
                        e.width,
                        e.height,
                        e.rotation_deg,
                        e.style.align,
                    )
                })
                .collect()
        }

        let canonical_bytes = archive(SLIDE, LAYOUT, PRESENTATION);
        let renamed_bytes = archive(&rename(SLIDE), &rename(LAYOUT), &rename(PRESENTATION));

        assert_eq!(
            extract_pptx_titles(&canonical_bytes).unwrap(),
            extract_pptx_titles(&renamed_bytes).unwrap()
        );
        assert_eq!(
            extract_pptx_titles(&renamed_bytes).unwrap(),
            vec!["16:9 \u{2014} it\u{2019}s"]
        );

        let canonical = crate::import_pptx(&canonical_bytes).unwrap();
        let renamed = crate::import_pptx(&renamed_bytes).unwrap();
        assert_eq!(canonical.slides[0].title, renamed.slides[0].title);
        assert_eq!(summary(&canonical), summary(&renamed));
        assert_eq!(canonical.slides[0].elements.len(), 3);

        let subtitle = canonical.slides[0]
            .elements
            .iter()
            .find(|e| e.content == "Prepared by the team")
            .expect("subtitle element");
        assert_eq!(
            subtitle.style.align,
            Some(crate::TextAlign::Center),
            "layout-centred subtitle keeps its centring on import"
        );
        let shape = canonical.slides[0]
            .elements
            .iter()
            .find(|e| e.content == "Shape")
            .expect("rounded rect element");
        assert_eq!(shape.element_type, crate::ElementType::ShapeRoundedRect);
        assert_eq!(shape.rotation_deg, 30.0);

        // The imported centring is explicit style now, so it round-trips.
        let exported = crate::export_pptx(&crate::PresentationSession::new(canonical)).unwrap();
        let round_tripped = crate::import_pptx(&exported).unwrap();
        let centred_again = round_tripped.slides[0]
            .elements
            .iter()
            .find(|e| e.content == "Prepared by the team")
            .expect("subtitle after round trip");
        assert_eq!(centred_again.style.align, Some(crate::TextAlign::Center));
    }
}
