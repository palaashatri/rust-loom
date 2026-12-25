use loom_package::zip::PackageArchive;
use roxmltree::Document;

use super::super::tests::rich_document;
use super::super::{export_docx, import_docx, inspect_docx_unsupported};
use crate::{HeaderFooterConfig, PageNumberFormat};

fn parts(bytes: &[u8]) -> PackageArchive {
    PackageArchive::from_bytes(bytes).expect("open DOCX package")
}

fn part_text(bytes: &[u8], path: &str) -> String {
    std::str::from_utf8(parts(bytes).get(path).expect("part exists"))
        .expect("part UTF-8")
        .to_owned()
}

fn replace_part(bytes: &[u8], path: &str, value: &str) -> Vec<u8> {
    let original = parts(bytes);
    let mut rewritten = PackageArchive::new();
    for entry in original.paths() {
        let value = if entry == path {
            value.as_bytes().to_vec()
        } else {
            original.get(entry).expect("part exists").to_vec()
        };
        rewritten.add(entry, value).expect("copy DOCX part");
    }
    rewritten.to_bytes().expect("write DOCX package")
}

#[test]
fn exported_parts_and_fields_round_trip_canonical_settings() {
    let mut document = rich_document();
    document.header_footer = HeaderFooterConfig {
        header_text: "Quarterly report — {page} of {total}".into(),
        footer_text: "Internal · {page}".into(),
        alignment: "right".into(),
        page_number_format: PageNumberFormat::RomanLower,
        different_first_page: true,
        ..Default::default()
    };

    let exported = export_docx(&document).expect("export header/footer");
    let package = parts(&exported.bytes);
    let content_types =
        std::str::from_utf8(package.get("[Content_Types].xml").expect("content types"))
            .expect("content types UTF-8");
    let relationships = std::str::from_utf8(
        package
            .get("word/_rels/document.xml.rels")
            .expect("document relationships"),
    )
    .expect("relationships UTF-8");
    let document_xml =
        std::str::from_utf8(package.get("word/document.xml").expect("document part"))
            .expect("document UTF-8");
    let header_xml = std::str::from_utf8(package.get("word/header1.xml").expect("header part"))
        .expect("header UTF-8");
    let footer_xml = std::str::from_utf8(package.get("word/footer1.xml").expect("footer part"))
        .expect("footer UTF-8");

    for (name, source) in [
        ("[Content_Types].xml", content_types),
        ("word/_rels/document.xml.rels", relationships),
        ("word/document.xml", document_xml),
        ("word/header1.xml", header_xml),
        ("word/footer1.xml", footer_xml),
    ] {
        Document::parse(source).unwrap_or_else(|error| panic!("{name}: {error}"));
    }
    assert!(content_types.contains("/word/header1.xml"));
    assert!(content_types.contains("/word/header2.xml"));
    assert!(content_types.contains("/word/footer1.xml"));
    assert!(content_types.contains("/word/footer2.xml"));
    assert!(relationships.contains("rIdHeaderDefault"));
    assert!(relationships.contains("rIdHeaderFirst"));
    assert!(relationships.contains("rIdFooterDefault"));
    assert!(relationships.contains("rIdFooterFirst"));
    assert!(document_xml.contains("w:type=\"default\" r:id=\"rIdHeaderDefault\""));
    assert!(document_xml.contains("w:type=\"first\" r:id=\"rIdHeaderFirst\""));
    assert!(document_xml.contains("w:fmt=\"lowerRoman\""));
    assert!(document_xml.contains("<w:titlePg/>"));
    assert!(
        document_xml.find("<w:headerReference").unwrap() < document_xml.find("<w:pgSz").unwrap()
    );
    assert!(document_xml.find("<w:pgMar").unwrap() < document_xml.find("<w:pgNumType").unwrap());
    assert!(header_xml.contains(" PAGE "));
    assert!(header_xml.contains(" NUMPAGES "));
    assert!(
        header_xml.contains("<w:instrText xml:space=\"preserve\"> PAGE \\* roman </w:instrText>")
    );
    assert!(
        footer_xml.contains("<w:instrText xml:space=\"preserve\"> PAGE \\* roman </w:instrText>")
    );
    assert!(header_xml.contains("<w:jc w:val=\"right\"/>"));
    assert!(package.get("word/header2.xml").is_some());
    assert!(package.get("word/footer2.xml").is_some());
    Document::parse(
        std::str::from_utf8(package.get("word/header2.xml").expect("first page header"))
            .expect("first header UTF-8"),
    )
    .expect("first page header XML");
    Document::parse(
        std::str::from_utf8(package.get("word/footer2.xml").expect("first page footer"))
            .expect("first footer UTF-8"),
    )
    .expect("first page footer XML");

    let imported = import_docx(&exported.bytes).expect("import exported headers/footers");
    assert_eq!(imported.header_footer, document.header_footer);
}

#[test]
fn absent_header_footer_parts_import_as_defaults() {
    let document = rich_document();
    let exported = export_docx(&document).expect("export default document");
    let imported = import_docx(&exported.bytes).expect("import default document");
    assert_eq!(imported.header_footer, HeaderFooterConfig::default());
}

#[test]
fn importing_header_footer_below_minimum_margin_widens_the_margin() {
    let mut document = rich_document();
    document.header_footer.header_text = "Page {page}".into();
    let exported = export_docx(&document).expect("export valid header");
    let package = parts(&exported.bytes);
    let xml = std::str::from_utf8(package.get("word/document.xml").expect("document part"))
        .expect("document XML");
    let low_margin = xml.replace("w:top=\"1440\"", "w:top=\"478\"");
    assert_ne!(
        low_margin, xml,
        "fixture must contain the default top margin"
    );
    let bytes = replace_part(&exported.bytes, "word/document.xml", &low_margin);

    // The header text imports; the top margin widens to the model minimum
    // instead of rejecting the whole document.
    let imported = import_docx(&bytes).expect("import header with a widened margin");
    assert_eq!(imported.header_footer.header_text, "Page {page}");
    assert!(
        imported.page.page_style().margin_top_pt >= 24.0,
        "top margin widened to fit the header: {}",
        imported.page.page_style().margin_top_pt
    );
}

#[test]
fn page_and_total_page_fields_use_each_supported_docx_format() {
    let mut document = rich_document();
    document.header_footer.header_text = "Page {page} of {total}".into();
    for (format, instruction) in [
        (PageNumberFormat::Arabic, "ARABIC"),
        (PageNumberFormat::RomanUpper, "ROMAN"),
        (PageNumberFormat::RomanLower, "roman"),
        (PageNumberFormat::Alphabetical, "ALPHABETIC"),
    ] {
        document.header_footer.page_number_format = format;
        let exported = export_docx(&document).expect("export page-number format");
        let archive = parts(&exported.bytes);
        let header = std::str::from_utf8(archive.get("word/header1.xml").expect("header part"))
            .expect("header UTF-8");
        for field in ["PAGE", "NUMPAGES"] {
            assert!(
                header.contains(&format!(
                    "<w:instrText xml:space=\"preserve\"> {field} \\* {instruction} </w:instrText>"
                )),
                "{field} did not use {instruction}"
            );
        }
        let imported = import_docx(&exported.bytes).expect("import page-number fields");
        assert_eq!(imported.header_footer, document.header_footer);
    }
}

#[test]
fn first_page_content_and_external_relationships_degrade_instead_of_rejecting() {
    let mut document = rich_document();
    document.header_footer = HeaderFooterConfig {
        header_text: "Header".into(),
        different_first_page: true,
        ..HeaderFooterConfig::default()
    };
    let exported = export_docx(&document).expect("export first-page header");
    let original = part_text(&exported.bytes, "word/header2.xml");
    let visible_first_page = original.replace("<w:p/>", "<w:p><w:r><w:t>Special</w:t></w:r></w:p>");
    let fixture = replace_part(&exported.bytes, "word/header2.xml", &visible_first_page);
    // The unmodeled first-page variant drops; the default header imports.
    let imported = import_docx(&fixture).expect("first-page variant degrades");
    assert_eq!(imported.header_footer.header_text, "Header");
    assert!(imported.header_footer.different_first_page);
    let warnings = inspect_docx_unsupported(&fixture).expect("inspect first-page fixture");
    assert!(
        warnings
            .iter()
            .any(|warning| warning.contains("first page")),
        "the dropped first-page variant is disclosed: {warnings:?}"
    );

    let rels = part_text(&exported.bytes, "word/_rels/document.xml.rels");
    let external = rels.replace(
        "Target=\"header1.xml\"",
        "Target=\"https://example.invalid/header.xml\" TargetMode=\"External\"",
    );
    let fixture = replace_part(&exported.bytes, "word/_rels/document.xml.rels", &external);
    // An external header part cannot be read from the package; the variant
    // imports as absent instead of rejecting the document.
    let imported = import_docx(&fixture).expect("external header degrades to absent");
    assert_eq!(imported.header_footer.header_text, "");
}

#[test]
fn malformed_or_oversized_header_footer_parts_are_refused() {
    let mut document = rich_document();
    document.header_footer.footer_text = "A footer".into();
    let exported = export_docx(&document).expect("export footer");

    let malformed = replace_part(
        &exported.bytes,
        "word/footer1.xml",
        "<w:ftr><w:p><w:r><w:t>unfinished",
    );
    let malformed_error = import_docx(&malformed).unwrap_err();
    assert!(
        malformed_error.contains("malformed header/footer XML")
            || malformed_error.contains("complete root element"),
        "unexpected malformed-part error: {malformed_error}"
    );

    // Parts beyond the multi-megabyte import cap still refuse; ordinary
    // parts over the old 32 KiB cap (rsid lists, long relationship parts)
    // import — see `large_settings_and_relationships_parts_import`.
    let oversized = format!("<w:ftr>{}</w:ftr>", " ".repeat(8 * 1_024 * 1_024 + 1));
    let oversized = replace_part(&exported.bytes, "word/footer1.xml", &oversized);
    assert!(import_docx(&oversized)
        .unwrap_err()
        .contains("header/footer part exceeds the 8388608-byte import limit"));
}

#[test]
fn false_on_off_properties_do_not_enable_first_or_even_pages() {
    let mut document = rich_document();
    document.header_footer.header_text = "Header".into();
    let exported = export_docx(&document).expect("export header");
    let document_xml = part_text(&exported.bytes, "word/document.xml");
    let rewritten = document_xml.replace(
        "<w:pgNumType w:fmt=\"arabic\"/>",
        "<w:pgNumType w:fmt=\"arabic\"/><w:titlePg w:val=\"0\"/>",
    );
    let fixture = replace_part(&exported.bytes, "word/document.xml", &rewritten);
    let settings = part_text(&fixture, "word/settings.xml");
    let settings = settings.replace(
        "<w:zoom w:percent=\"100\"/>",
        "<w:evenAndOddHeaders w:val=\"0\"/><w:zoom w:percent=\"100\"/>",
    );
    let fixture = replace_part(&fixture, "word/settings.xml", &settings);

    let imported = import_docx(&fixture).expect("false on/off properties are supported");
    assert!(!imported.header_footer.different_first_page);
}

#[test]
fn unsupported_header_footer_fields_keep_their_displayed_text() {
    let mut document = rich_document();
    document.header_footer.header_text = "Header".into();
    let exported = export_docx(&document).expect("export header");
    let header = part_text(&exported.bytes, "word/header1.xml");
    let unsupported_field = header.replace(
        "<w:t xml:space=\"preserve\">Header</w:t>",
        "<w:fldSimple w:instr=\"DATE\"><w:r><w:t>2026</w:t></w:r></w:fldSimple>",
    );
    let fixture = replace_part(&exported.bytes, "word/header1.xml", &unsupported_field);
    let imported = import_docx(&fixture).expect("unmodeled field keeps its result text");
    assert_eq!(imported.header_footer.header_text, "2026");
}

#[test]
fn wrong_root_and_package_escaping_relationships_are_refused() {
    let mut document = rich_document();
    document.header_footer.header_text = "Header".into();
    let exported = export_docx(&document).expect("export header");
    let wrong_root = replace_part(
        &exported.bytes,
        "word/header1.xml",
        "<w:document xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\"><w:p/></w:document>",
    );
    assert!(import_docx(&wrong_root)
        .unwrap_err()
        .contains("unexpected root element"));

    let rels = part_text(&exported.bytes, "word/_rels/document.xml.rels");
    let escaping = rels.replace("Target=\"header1.xml\"", "Target=\"../../outside.xml\"");
    let fixture = replace_part(&exported.bytes, "word/_rels/document.xml.rels", &escaping);
    assert!(import_docx(&fixture)
        .unwrap_err()
        .contains("escapes the package"));
}

#[test]
fn multiple_docx_sections_collapse_to_the_last_when_the_model_has_one_header_footer_config() {
    let document = rich_document();
    let exported = export_docx(&document).expect("export document");
    let document_xml = part_text(&exported.bytes, "word/document.xml");
    let multiple_sections = document_xml.replacen(
        "<w:sectPr",
        "<w:p><w:pPr><w:sectPr/></w:pPr></w:p><w:sectPr",
        1,
    );
    assert_ne!(
        document_xml, multiple_sections,
        "fixture adds a section break"
    );
    let fixture = replace_part(&exported.bytes, "word/document.xml", &multiple_sections);

    // Every block imports; the final section's properties carry the single
    // header/footer configuration and page setup.
    let imported = import_docx(&fixture).expect("multiple sections collapse");
    assert_eq!(imported.blocks.len(), document.blocks.len());
    let warnings = inspect_docx_unsupported(&fixture).expect("inspect sections fixture");
    assert!(
        warnings
            .iter()
            .any(|warning| warning.contains("multiple sections")),
        "collapsed sections are disclosed: {warnings:?}"
    );
}

#[test]
fn word_header_paragraph_style_and_run_properties_import_their_text() {
    // Word stamps every header paragraph with `w:pStyle` and carries run
    // formatting in `w:rPr`; LibreOffice adds tabs/spacing. None of that
    // may reject the document (issue #103) — the text imports, centered.
    let mut document = rich_document();
    document.header_footer.header_text = "Quarterly".into();
    let exported = export_docx(&document).expect("export header");
    let header = concat!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>",
        "<w:hdr xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\">",
        "<w:p><w:pPr><w:pStyle w:val=\"Header\"/>",
        "<w:tabs><w:tab w:val=\"right\" w:pos=\"9360\"/></w:tabs>",
        "<w:spacing w:after=\"0\" w:line=\"240\" w:lineRule=\"auto\"/>",
        "<w:jc w:val=\"center\"/></w:pPr>",
        "<w:r><w:rPr><w:rFonts w:ascii=\"Calibri\" w:hAnsi=\"Calibri\" w:cs=\"Calibri\"/>",
        "<w:b/><w:sz w:val=\"20\"/></w:rPr><w:t>Quarterly</w:t></w:r>",
        "<w:proofErr w:type=\"spellStart\"/>",
        "</w:p></w:hdr>",
    );
    let fixture = replace_part(&exported.bytes, "word/header1.xml", header);
    let imported = import_docx(&fixture).expect("Word-style header imports");
    assert_eq!(imported.header_footer.header_text, "Quarterly");
    assert_eq!(imported.header_footer.alignment, "center");
}

#[test]
fn even_and_odd_headers_import_the_default_variant_with_a_warning() {
    let mut document = rich_document();
    document.header_footer.header_text = "Odd header".into();
    let exported = export_docx(&document).expect("export header");
    let settings = part_text(&exported.bytes, "word/settings.xml");
    let settings = settings.replace(
        "<w:zoom w:percent=\"100\"/>",
        "<w:evenAndOddHeaders/><w:zoom w:percent=\"100\"/>",
    );
    let fixture = replace_part(&exported.bytes, "word/settings.xml", &settings);
    let document_xml = part_text(&fixture, "word/document.xml");
    let with_even = document_xml.replace(
        "<w:headerReference w:type=\"default\" r:id=\"rIdHeaderDefault\"/>",
        "<w:headerReference w:type=\"default\" r:id=\"rIdHeaderDefault\"/><w:headerReference w:type=\"even\" r:id=\"rIdHeaderDefault\"/>",
    );
    assert_ne!(document_xml, with_even, "fixture adds an even reference");
    let fixture = replace_part(&fixture, "word/document.xml", &with_even);

    let imported = import_docx(&fixture).expect("even/odd headers import the default");
    assert_eq!(imported.header_footer.header_text, "Odd header");
    let warnings = inspect_docx_unsupported(&fixture).expect("inspect even/odd fixture");
    assert!(
        warnings
            .iter()
            .any(|warning| warning.contains("odd and even")),
        "the dropped even variant is disclosed: {warnings:?}"
    );
}

#[test]
fn large_settings_and_relationships_parts_import() {
    // Word's rsid list grows `settings.xml` and hundreds of hyperlinks
    // grow `document.xml.rels` far past the old 32 KiB cap (issue #103).
    let mut document = rich_document();
    document.header_footer.header_text = "Header".into();
    let exported = export_docx(&document).expect("export header");
    let padding = "x".repeat(48 * 1_024);
    let settings = part_text(&exported.bytes, "word/settings.xml");
    let settings = settings.replace("</w:settings>", &format!("<!--{padding}--></w:settings>"));
    let fixture = replace_part(&exported.bytes, "word/settings.xml", &settings);
    let rels = part_text(&fixture, "word/_rels/document.xml.rels");
    let rels = rels.replace(
        "</Relationships>",
        &format!("<!--{padding}--></Relationships>"),
    );
    let fixture = replace_part(&fixture, "word/_rels/document.xml.rels", &rels);

    assert!(
        part_text(&fixture, "word/settings.xml").len() > 32 * 1_024,
        "fixture settings exceed the old cap"
    );
    let imported = import_docx(&fixture).expect("large parts import");
    assert_eq!(imported.header_footer.header_text, "Header");
}

#[test]
fn imported_header_line_breaks_are_rejected_instead_of_becoming_multiline_text() {
    let mut document = rich_document();
    document.header_footer.header_text = "Header".into();
    let exported = export_docx(&document).expect("export single-line header");
    let header = part_text(&exported.bytes, "word/header1.xml");
    let multiline = header.replace(
        "<w:t xml:space=\"preserve\">Header</w:t>",
        "<w:t xml:space=\"preserve\">first\nsecond</w:t>",
    );
    assert_ne!(header, multiline, "fixture inserts a header line break");
    let fixture = replace_part(&exported.bytes, "word/header1.xml", &multiline);

    assert!(import_docx(&fixture).unwrap_err().contains("single line"));
}

#[test]
fn deleted_header_text_is_not_imported_and_an_empty_paragraph_is_harmless() {
    let mut document = rich_document();
    document.header_footer = HeaderFooterConfig {
        header_text: "kept".into(),
        ..Default::default()
    };
    let exported = export_docx(&document).expect("export header");
    let header = part_text(&exported.bytes, "word/header1.xml");
    let edited = header.replace(
        "</w:p>",
        "<w:p/><w:del w:id=\"9\" w:author=\"a\"><w:r><w:delText>gone</w:delText></w:r></w:del></w:p>",
    );
    assert_ne!(edited, header);
    let bytes = replace_part(&exported.bytes, "word/header1.xml", &edited);
    let imported = import_docx(&bytes).expect("header imports");
    assert_eq!(imported.header_footer.header_text, "kept");
}
