//! Font fidelity regressions for documents authored outside Writer.
//!
//! These cover explicit `w:rFonts` declarations, save/reopen wrapping and PDF
//! embedding, and modeled complex-script run properties.

use loom_text::FontWeight;

use super::super::{export_docx, import_docx, inspect_docx_unsupported};
use super::{committed_fixture, parts};
use crate::{RichBlock, WriterDocument};

#[test]
fn externally_authored_arial_survives_import_save_and_pdf_export() {
    // The fixture's inherited document font is Georgia; only the first run
    // declares Arial. The fixture Arial has double advances, so wrapping in
    // Arial is visibly narrower than wrapping in Writer's inherited font.
    let _fonts = crate::test_fonts::install(&[("Arial", 200), ("Georgia", 100)]);
    let bytes = committed_fixture("writer_external_arial.docx");
    let imported = import_docx(&bytes).expect("import the external Arial fixture");

    let arial_block = imported
        .blocks
        .iter()
        .find(|block| block.text.as_str().starts_with("Arial stays Arial"))
        .expect("the Arial paragraph imports");
    assert_eq!(
        arial_block.runs.len(),
        1,
        "the Arial paragraph carries one explicit run: {:?}",
        arial_block.runs
    );
    assert_eq!(
        arial_block.runs[0].style.font_family, "Arial",
        "an explicit Arial declaration is authored text, not an inherited default"
    );
    let inherited_block = imported
        .blocks
        .iter()
        .find(|block| block.text.as_str().starts_with("This paragraph inherits"))
        .expect("the inherited paragraph imports");
    assert!(
        inherited_block.runs.is_empty(),
        "text with no explicit run font keeps the inherited default: {:?}",
        inherited_block.runs
    );

    // Saving and reopening keeps the explicit family.
    let saved = export_docx(&imported).expect("export the imported Arial fixture");
    let saved_xml = parts(&saved)["word/document.xml"].clone();
    assert!(
        saved_xml.contains("w:ascii=\"Arial\""),
        "the export states the explicit Arial family: {saved_xml}"
    );
    let reopened = import_docx(&saved.bytes).expect("reopen the exported Arial document");
    let reopened_block = reopened
        .blocks
        .iter()
        .find(|block| block.text.as_str().starts_with("Arial stays Arial"))
        .expect("the Arial paragraph reopens");
    assert_eq!(
        reopened_block.runs[0].style.font_family, "Arial",
        "save and reopen keeps explicit Arial"
    );
    assert_eq!(
        reopened.blocks, imported.blocks,
        "the save/reopen round trip keeps the imported run styles exactly"
    );

    // Editor wrapping uses Arial, and reopening reproduces it exactly.
    let style = crate::PageStyle::default();
    let viewport = || crate::PageViewport {
        width: style.width_pt,
        height: style.height_pt,
        ..crate::PageViewport::default()
    };
    let line_ranges = |doc: &WriterDocument, block_id: u64| {
        let block_index = doc
            .blocks
            .iter()
            .position(|block| block.id == block_id)
            .expect("the laid-out block exists");
        doc.flow(&style, viewport())
            .expect("layout the Arial document")
            .lines()
            .iter()
            .filter(|line| line.block_index == block_index)
            .map(|line| (line.start, line.end))
            .collect::<Vec<_>>()
    };
    let arial_lines = line_ranges(&imported, arial_block.id);
    assert!(
        arial_lines.len() > 1,
        "the fixture sentence wraps so the comparison is meaningful: {arial_lines:?}"
    );
    assert_eq!(
        line_ranges(&reopened, reopened_block.id),
        arial_lines,
        "save and reopen keeps Arial's line wrapping"
    );
    let mut control = WriterDocument::new("arial-control", "Arial control");
    control
        .blocks
        .push(RichBlock::new(1, "paragraph", arial_block.text.as_str()));
    assert_ne!(
        line_ranges(&control, control.blocks[0].id),
        arial_lines,
        "the Arial run wraps in Arial, not in Writer's inherited font"
    );

    // PDF export draws the run with the Arial face rather than the default.
    let pdf = crate::export_pdf(&reopened).expect("export the reopened Arial document");
    let faces = loom_pdf::inspect::embedded_fonts(&pdf)
        .expect("inspect the PDF fonts")
        .into_iter()
        .map(|font| font.base_font)
        .collect::<Vec<_>>();
    assert!(
        faces.iter().any(|face| face.ends_with("+Arial-Regular")),
        "the PDF embeds the authored Arial face: {faces:?}"
    );
}

#[test]
fn complex_script_formatting_is_modeled_without_restyling_latin_text() {
    let arabic = "\u{627}\u{644}\u{639}\u{631}\u{628}\u{64a}\u{629}";
    let hebrew = "\u{5e2}\u{5d1}\u{5e8}\u{5d9}\u{5ea}";
    for (fixture, script_text) in [
        ("writer_complex_script_arabic.docx", arabic),
        ("writer_complex_script_hebrew.docx", hebrew),
    ] {
        let bytes = committed_fixture(fixture);
        // The body axes are modeled now, so neither fixture warns.
        let warnings = inspect_docx_unsupported(&bytes).expect("inspect the fixture");
        assert!(
            !warnings.iter().any(|w| w.contains("Complex-script")),
            "{fixture} models its complex-script axes silently: {warnings:?}"
        );

        let imported = import_docx(&bytes).expect("import the complex-script fixture");
        let all_text = imported
            .blocks
            .iter()
            .map(|block| block.text.as_str())
            .collect::<String>();
        assert!(
            all_text.contains(script_text),
            "{fixture} imports the affected script text instead of dropping it"
        );
        let latin = imported
            .blocks
            .iter()
            .find(|block| block.text.as_str().starts_with("Latin neighbour"))
            .expect("the Latin neighbour imports");
        assert!(
            latin.runs.iter().all(|run| {
                run.style.weight.numeric() < FontWeight::Bold.numeric()
                    && !run.style.italic
                    && run.style.cs_bold.is_none()
                    && run.style.cs_italic.is_none()
                    && run.style.cs_font_family.is_none()
                    && run.style.cs_font_size.is_none()
            }),
            "{fixture} does not apply or model complex-script styling on Latin text: {:?}",
            latin.runs
        );

        // Complex-script axes land on their own fields, never the Latin
        // axes that would restyle the run's Latin text.
        let script_runs = imported
            .blocks
            .iter()
            .filter(|block| block.text.as_str().contains(script_text))
            .flat_map(|block| block.runs.iter())
            .collect::<Vec<_>>();
        assert!(
            !script_runs.is_empty(),
            "{fixture} keeps styled script runs"
        );
        for run in &script_runs {
            assert!(
                run.style.weight.numeric() < FontWeight::Bold.numeric() || run.style.italic,
                "{fixture} never invents Latin bold from a complex-script axis: {:?}",
                run.style
            );
        }
    }

    // Arabic fixture: `w:bCs` alone, `w:szCs` differing from `w:sz`, and a
    // `w:cs` font differing from `w:ascii` each model on their own field.
    let arabic_doc =
        import_docx(&committed_fixture("writer_complex_script_arabic.docx")).expect("import");
    let styles = arabic_doc
        .blocks
        .iter()
        .flat_map(|block| block.runs.iter().map(|run| &run.style))
        .collect::<Vec<_>>();
    assert!(
        styles.iter().any(|style| {
            style.cs_bold == Some(true) && style.weight.numeric() < FontWeight::Bold.numeric()
        }),
        "w:bCs models as cs_bold without Latin bold: {styles:?}"
    );
    assert!(
        styles.iter().any(|style| {
            style.cs_font_size == Some(20.0) && style.font_size == 10.0 && style.explicit_size
        }),
        "w:szCs models as cs_font_size beside the Latin size: {styles:?}"
    );
    assert!(
        styles.iter().any(|style| {
            style.cs_font_family.as_deref() == Some("Arial") && style.font_family == "Georgia"
        }),
        "w:cs models as cs_font_family beside the Latin family: {styles:?}"
    );

    // Hebrew fixture: `w:iCs` alone models without Latin italic, and
    // `w:iCs w:val="0"` beside `w:i` keeps Latin italic with CS off.
    let hebrew_doc =
        import_docx(&committed_fixture("writer_complex_script_hebrew.docx")).expect("import");
    let styles = hebrew_doc
        .blocks
        .iter()
        .flat_map(|block| block.runs.iter().map(|run| &run.style))
        .collect::<Vec<_>>();
    assert!(
        styles
            .iter()
            .any(|style| style.cs_italic == Some(true) && !style.italic),
        "w:iCs models as cs_italic without Latin italic: {styles:?}"
    );
    assert!(
        styles
            .iter()
            .any(|style| style.italic && style.cs_italic == Some(false)),
        "w:iCs val=0 models as cs_italic off beside Latin italic: {styles:?}"
    );
}

#[test]
fn complex_script_axes_survive_docx_round_trip() {
    let arabic = import_docx(&committed_fixture("writer_complex_script_arabic.docx"))
        .expect("import the Arabic fixture");
    let exported = export_docx(&arabic).expect("export the Arabic document");
    let xml = parts(&exported)["word/document.xml"].clone();
    assert!(xml.contains("<w:bCs/>"), "bCs round-trips: {xml}");
    assert!(
        xml.contains("<w:szCs w:val=\"40\"/>"),
        "szCs round-trips: {xml}"
    );
    assert!(
        xml.contains("w:cs=\"Arial\""),
        "the w:cs font round-trips: {xml}"
    );
    assert!(
        xml.contains("w:ascii=\"Georgia\""),
        "the Latin font still round-trips beside it: {xml}"
    );
    let reopened = import_docx(&exported.bytes).expect("reopen the Arabic export");
    assert_eq!(
        reopened.blocks, arabic.blocks,
        "the Arabic save/reopen round trip keeps the modeled axes exactly"
    );

    let hebrew = import_docx(&committed_fixture("writer_complex_script_hebrew.docx"))
        .expect("import the Hebrew fixture");
    let exported = export_docx(&hebrew).expect("export the Hebrew document");
    let xml = parts(&exported)["word/document.xml"].clone();
    assert!(xml.contains("<w:iCs/>"), "iCs round-trips: {xml}");
    assert!(
        xml.contains("<w:iCs w:val=\"0\"/>"),
        "iCs switched off round-trips: {xml}"
    );
    let reopened = import_docx(&exported.bytes).expect("reopen the Hebrew export");
    assert_eq!(
        reopened.blocks, hebrew.blocks,
        "the Hebrew save/reopen round trip keeps the modeled axes exactly"
    );
}

const PKG_REL_NS: &str = "http://schemas.openxmlformats.org/package/2006/relationships";
const R_NS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";

fn build_archive_with_parts(extra_parts: &[(&str, Vec<u8>)], body_inner_xml: &str) -> Vec<u8> {
    let mut archive = loom_package::zip::PackageArchive::new();
    let doc_xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
         <w:document xmlns:w=\"{}\" xmlns:r=\"{R_NS}\"><w:body>{body_inner_xml}</w:body></w:document>",
        super::W
    );
    archive
        .add("word/document.xml", doc_xml.into_bytes())
        .expect("add document.xml");
    for (path, bytes) in extra_parts {
        archive.add(path, bytes.clone()).expect("add extra part");
    }
    archive.to_bytes().expect("serialize archive")
}

#[test]
fn complex_script_in_headers_and_footers_emits_fidelity_warning_without_crashing_or_restyling_latin(
) {
    let header_xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
         <w:hdr xmlns:w=\"{}\"><w:p><w:r><w:rPr><w:bCs/><w:rFonts w:cs=\"Traditional Arabic\"/></w:rPr>\
         <w:t>\u{627}\u{644}\u{639}\u{631}\u{628}\u{64a}\u{629}</w:t></w:r></w:p></w:hdr>",
        super::W
    );
    let footer_xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
         <w:ftr xmlns:w=\"{}\"><w:p><w:r><w:rPr><w:iCs/><w:szCs w:val=\"36\"/></w:rPr>\
         <w:t>\u{5e2}\u{5d1}\u{5e8}\u{5d9}\u{5ea}</w:t></w:r></w:p></w:ftr>",
        super::W
    );

    let header_only = build_archive_with_parts(
        &[("word/header1.xml", header_xml.as_bytes().to_vec())],
        "<w:p><w:r><w:t>Latin body text</w:t></w:r></w:p>",
    );
    let header_warnings = inspect_docx_unsupported(&header_only).expect("inspect header fixture");
    let header_joined = header_warnings.join(" | ").to_lowercase();
    assert!(
        header_joined.contains("complex-script"),
        "{header_warnings:?}"
    );
    assert!(header_joined.contains("headers"), "{header_warnings:?}");
    assert!(header_joined.contains("w:bcs"), "{header_warnings:?}");
    assert!(header_joined.contains("w:cs"), "{header_warnings:?}");
    let imported = import_docx(&header_only).expect("import body alongside header part");
    assert_eq!(imported.blocks[0].text.as_str(), "Latin body text");
    assert!(
        imported.blocks[0]
            .runs
            .iter()
            .all(
                |run| run.style.weight.numeric() < FontWeight::Bold.numeric() && !run.style.italic
            ),
        "header CS formatting must not restyle Latin body runs: {:?}",
        imported.blocks[0].runs
    );

    let footer_only = build_archive_with_parts(
        &[("word/footer1.xml", footer_xml.as_bytes().to_vec())],
        "<w:p><w:r><w:t>Latin body text</w:t></w:r></w:p>",
    );
    let footer_warnings = inspect_docx_unsupported(&footer_only).expect("inspect footer fixture");
    let footer_joined = footer_warnings.join(" | ").to_lowercase();
    assert!(
        footer_joined.contains("complex-script"),
        "{footer_warnings:?}"
    );
    assert!(footer_joined.contains("footers"), "{footer_warnings:?}");
    assert!(footer_joined.contains("w:ics"), "{footer_warnings:?}");
    assert!(footer_joined.contains("w:szcs"), "{footer_warnings:?}");

    // Referenced header/footer parts with unsupported CS elements still inspect
    // cleanly and never panic during import.
    let rels_xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
         <Relationships xmlns=\"{PKG_REL_NS}\">\
         <Relationship Id=\"rIdHeader1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/header\" Target=\"header1.xml\"/>\
         <Relationship Id=\"rIdFooter1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/footer\" Target=\"footer1.xml\"/>\
         </Relationships>"
    );
    let referenced = build_archive_with_parts(
        &[
            ("word/_rels/document.xml.rels", rels_xml.into_bytes()),
            ("word/header1.xml", header_xml.into_bytes()),
            ("word/footer1.xml", footer_xml.into_bytes()),
        ],
        "<w:p><w:r><w:t>Latin body text</w:t></w:r></w:p>\
         <w:sectPr><w:headerReference w:type=\"default\" r:id=\"rIdHeader1\"/>\
         <w:footerReference w:type=\"default\" r:id=\"rIdFooter1\"/></w:sectPr>",
    );
    let ref_warnings = inspect_docx_unsupported(&referenced).expect("inspect referenced parts");
    let ref_joined = ref_warnings.join(" | ").to_lowercase();
    assert!(ref_joined.contains("headers"), "{ref_warnings:?}");
    assert!(ref_joined.contains("footers"), "{ref_warnings:?}");
    let _ = import_docx(&referenced);
}

#[test]
fn complex_script_in_footnotes_emits_warning_and_imports_without_restyling_latin() {
    let rels_xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
         <Relationships xmlns=\"{PKG_REL_NS}\">\
         <Relationship Id=\"rIdNotes\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/footnotes\" Target=\"footnotes.xml\"/>\
         </Relationships>"
    );
    let footnotes_xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
         <w:footnotes xmlns:w=\"{}\">\
         <w:footnote w:type=\"separator\" w:id=\"-1\"><w:p><w:r><w:separator/></w:r></w:p></w:footnote>\
         <w:footnote w:type=\"continuationSeparator\" w:id=\"0\"><w:p><w:r><w:continuationSeparator/></w:r></w:p></w:footnote>\
         <w:footnote w:id=\"1\"><w:p><w:r><w:footnoteRef/></w:r>\
         <w:r><w:rPr><w:bCs/><w:iCs/><w:szCs w:val=\"28\"/><w:rFonts w:cs=\"Tahoma\"/></w:rPr>\
         <w:t>\u{5e2}\u{5d1}\u{5e8}\u{5d9}\u{5ea}</w:t></w:r></w:p></w:footnote>\
         </w:footnotes>",
        super::W
    );
    let bytes = build_archive_with_parts(
        &[
            ("word/_rels/document.xml.rels", rels_xml.into_bytes()),
            ("word/footnotes.xml", footnotes_xml.into_bytes()),
        ],
        "<w:p><w:r><w:t>Latin anchor</w:t></w:r><w:r><w:footnoteReference w:id=\"1\"/></w:r></w:p>",
    );

    let warnings = inspect_docx_unsupported(&bytes).expect("inspect footnotes fixture");
    let joined = warnings.join(" | ").to_lowercase();
    assert!(joined.contains("complex-script"), "{warnings:?}");
    assert!(joined.contains("footnotes"), "{warnings:?}");
    for axis in ["w:bcs", "w:ics", "w:szcs", "w:cs"] {
        assert!(joined.contains(axis), "missing {axis}: {warnings:?}");
    }

    let imported = import_docx(&bytes).expect("import footnotes fixture");
    assert_eq!(imported.footnotes.len(), 1);
    assert!(imported.footnotes[0]
        .body
        .contains("\u{5e2}\u{5d1}\u{5e8}\u{5d9}\u{5ea}"));
    assert!(
        imported.blocks[0]
            .runs
            .iter()
            .all(
                |run| run.style.weight.numeric() < FontWeight::Bold.numeric() && !run.style.italic
            ),
        "footnote CS formatting must not restyle Latin body text: {:?}",
        imported.blocks[0].runs
    );
}

#[test]
fn complex_script_scanner_ignores_matching_axes_and_handles_invalid_or_oversized_parts() {
    let matching_header = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
         <w:hdr xmlns:w=\"{}\"><w:p><w:r><w:rPr>\
         <w:b/><w:bCs/><w:i/><w:iCs/><w:sz w:val=\"24\"/><w:szCs w:val=\"24\"/>\
         <w:rFonts w:ascii=\"Arial\" w:cs=\"Arial\"/>\
         </w:rPr><w:t>Same</w:t></w:r></w:p></w:hdr>",
        super::W
    );
    let oversized = vec![b' '; 2 * 1024 * 1024 + 16];
    let bytes = build_archive_with_parts(
        &[
            ("word/header1.xml", matching_header.into_bytes()),
            ("word/footer1.xml", vec![0xff, 0xfe, 0xfd]),
            ("word/footnotes.xml", oversized),
        ],
        "<w:p><w:r><w:t>Plain body</w:t></w:r></w:p>",
    );
    let warnings = inspect_docx_unsupported(&bytes).expect("inspect edge-case parts");
    assert!(
        !warnings.iter().any(|w| w.contains("Complex-script")),
        "matching CS axes or skipped invalid/oversized parts must not crash or warn falsely: {warnings:?}"
    );
}

#[test]
fn libreoffice_cs_properties_on_latin_runs_stay_unmodeled_but_arabic_runs_model_them() {
    // Issue #105: LibreOffice writes `w:cs` fonts (and the other *Cs axes)
    // on ordinary Latin runs. Those runs keep no complex-script fields and
    // stay silent; a run carrying complex-script text models the axes.
    let properties = "<w:rPr><w:rFonts w:ascii=\"Calibri\" w:hAnsi=\"Calibri\" \
         w:cs=\"Traditional Arabic\"/><w:bCs/><w:szCs w:val=\"44\"/><w:rtl/></w:rPr>";
    let arabic_text = "\u{627}\u{644}\u{639}\u{631}\u{628}\u{64a}\u{629}";

    let latin = build_archive_with_parts(
        &[],
        &format!("<w:p><w:r>{properties}<w:t>English only</w:t></w:r></w:p>"),
    );
    let warnings = inspect_docx_unsupported(&latin).expect("inspect Latin fixture");
    assert!(
        !warnings.iter().any(|w| w.contains("Complex-script")),
        "a w:cs font on Latin text is not a loss: {warnings:?}"
    );
    let latin_imported = import_docx(&latin).expect("import the Latin fixture");
    assert!(
        latin_imported.blocks[0]
            .runs
            .iter()
            .all(|run| run.style.cs_bold.is_none()
                && run.style.cs_font_family.is_none()
                && run.style.cs_font_size.is_none()),
        "a Latin run gains no complex-script fields: {:?}",
        latin_imported.blocks[0].runs
    );

    let arabic = build_archive_with_parts(
        &[],
        &format!("<w:p><w:r>{properties}<w:t>{arabic_text}</w:t></w:r></w:p>"),
    );
    let warnings = inspect_docx_unsupported(&arabic).expect("inspect Arabic fixture");
    assert!(
        !warnings.iter().any(|w| w.contains("Complex-script")),
        "modeled axes do not warn: {warnings:?}"
    );
    let arabic_imported = import_docx(&arabic).expect("import the Arabic fixture");
    let style = &arabic_imported.blocks[0].runs[0].style;
    assert_eq!(style.font_family, "Calibri");
    assert_eq!(style.cs_font_family.as_deref(), Some("Traditional Arabic"));
    assert_eq!(style.cs_bold, Some(true));
    assert_eq!(style.cs_font_size, Some(22.0));
    assert!(
        style.weight.numeric() < FontWeight::Bold.numeric(),
        "w:bCs does not invent Latin bold: {style:?}"
    );

    // The one axis still without a model, `w:kernCs`, is still disclosed.
    let kerned = build_archive_with_parts(
        &[],
        &format!(
            "<w:p><w:r><w:rPr><w:kernCs w:val=\"20\"/></w:rPr><w:t>{arabic_text}</w:t></w:r></w:p>"
        ),
    );
    let warnings = inspect_docx_unsupported(&kerned).expect("inspect the kernCs fixture");
    let joined = warnings.join(" | ").to_lowercase();
    assert!(joined.contains("complex-script"), "{warnings:?}");
    assert!(joined.contains("w:kerncs"), "{warnings:?}");
}
