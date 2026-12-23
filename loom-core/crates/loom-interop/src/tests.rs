
use super::*;
use std::io::Write;

fn zip_with(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let cursor = Cursor::new(Vec::new());
    let mut writer = zip::ZipWriter::new(cursor);
    let options = zip::write::FileOptions::default();
    for (name, bytes) in entries {
        writer.start_file(*name, options).expect("start file");
        writer.write_all(bytes).expect("write entry");
    }
    writer.finish().expect("finish zip").into_inner()
}

#[test]
fn detects_office_packages_from_parts_not_extensions() {
    let docx = zip_with(&[("word/document.xml", b"<w:document/>")]);
    assert_eq!(detect(&docx, Some("wrong.zip")).format, Format::Docx);
    let ods = zip_with(&[(
        "mimetype",
        b"application/vnd.oasis.opendocument.spreadsheet",
    )]);
    assert_eq!(detect(&ods, None).format, Format::Ods);
}

#[test]
fn detects_psd_and_media_magic() {
    assert_eq!(detect(b"8BPS\0\x01", None).format, Format::Psd);
    assert_eq!(
        detect(b"\0\0\0\x18ftypqt  rest", Some("clip.bin")).format,
        Format::Mov
    );
    assert_eq!(detect(b"RIFF0000WAVEdata", None).format, Format::Wav);
}

#[test]
fn fidelity_reports_advanced_psd_loss() {
    let report = preflight(Format::Psd, Format::Png);
    assert!(report.requires_confirmation());
    assert!(!report.is_blocked());
}

#[test]
fn office_plan_is_shell_free_and_path_scoped() {
    let temporary = tempfile::tempdir().expect("tempdir");
    let source = temporary.path().join("source.docx");
    fs::write(&source, b"fake").expect("source");
    let destination = temporary.path().join("out.odt");
    let toolchain = Toolchain {
        libreoffice: Some(PathBuf::from("/usr/bin/libreoffice")),
        ..Toolchain::default()
    };
    let plan = plan_conversion(&toolchain, Format::Docx, Format::Odt, &source, &destination)
        .expect("plan");
    assert_eq!(plan.program, PathBuf::from("/usr/bin/libreoffice"));
    assert!(plan
        .arguments
        .iter()
        .any(|argument| argument == "--headless"));
    let expected_destination = fs::canonicalize(temporary.path())
        .expect("canonicalize")
        .join("out.odt");
    assert_eq!(plan.destination, expected_destination);
}

#[test]
fn unknown_conversion_is_blocked() {
    let temporary = tempfile::tempdir().expect("tempdir");
    let source = temporary.path().join("source.bin");
    fs::write(&source, b"bytes").expect("source");
    let error = plan_conversion(
        &Toolchain::default(),
        Format::Unknown,
        Format::Text,
        &source,
        temporary.path().join("out.txt"),
    )
    .expect_err("blocked");
    assert!(matches!(error, InteropError::Unsupported(_)));
}

/// Every fixture in the committed conformance corpus must detect as its
/// documented format at full confidence, so the corpus cannot drift into
/// placeholder content. Regenerate the corpus with
/// `loom-bootstrap/scripts/generate-conformance-corpus.py`.
#[test]
fn conformance_corpus_detects_to_documented_formats() {
    let corpus = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .join("loom-samples")
        .join("conformance");
    if !corpus.is_dir() {
        panic!("conformance corpus missing at {}", corpus.display());
    }
    let expected: &[(&str, Format, u8)] = &[
        ("docx/minimal.docx", Format::Docx, 100),
        ("xlsx/minimal.xlsx", Format::Xlsx, 100),
        ("pptx/minimal.pptx", Format::Pptx, 100),
        ("odt/minimal.odt", Format::Odt, 100),
        ("ods/minimal.ods", Format::Ods, 100),
        ("odp/minimal.odp", Format::Odp, 100),
        ("psd/one_pixel.psd", Format::Psd, 100),
        ("csv/accounts.csv", Format::Csv, 0),
        ("tsv/measurements.tsv", Format::Text, 0),
        ("markdown/notes.txt", Format::Markdown, 0),
        ("plaintext/catalog.txt", Format::Text, 0),
    ];
    let mut checked = 0usize;
    for (relative, format, minimum_confidence) in expected {
        let path = corpus.join(relative);
        let bytes =
            fs::read(&path).unwrap_or_else(|error| panic!("read {}: {error}", path.display()));
        let format_hint = if *relative == "markdown/notes.txt" {
            "markdown/notes.md"
        } else {
            *relative
        };
        let detected = detect(&bytes, Some(format_hint));
        assert_eq!(
            detected.format, *format,
            "{} detected as {:?} ({})",
            relative, detected.format, detected.reason
        );
        assert!(
            detected.confidence >= *minimum_confidence,
            "{} confidence {} below {}",
            relative,
            detected.confidence,
            minimum_confidence
        );
        checked += 1;
    }
    assert_eq!(checked, expected.len());
}

#[test]
fn format_support_matrix_levels() {
    let matrix = format_support_matrix();
    // Every non-unknown format appears exactly once.
    assert_eq!(matrix.len(), 25);
    assert!(matrix.windows(2).all(|pair| pair[0].0 < pair[1].0));

    let level_of = |format: Format| {
        matrix
            .iter()
            .find(|entry| entry.0 == format)
            .map(|entry| entry.1)
            .unwrap()
    };

    // Detection-only formats must never be reported as supported.
    for format in [Format::Psd, Format::Odp] {
        assert_eq!(
            level_of(format),
            FormatSupportLevel::DetectOnly,
            "{format:?} is detection-only today"
        );
    }
    // The OOXML writer subset upgrades those formats above detection-only.
    for format in [Format::Docx, Format::Xlsx, Format::Pptx] {
        assert!(level_of(format) >= FormatSupportLevel::WritePartial);
    }

    // Text round-trips; CSV and Markdown are semantically read.
    assert_eq!(
        level_of(Format::Text),
        FormatSupportLevel::RoundTripSupported
    );
    assert_eq!(level_of(Format::Csv), FormatSupportLevel::ReadSupported);

    // Raster writers exist without full fidelity guarantees.
    assert_eq!(level_of(Format::Png), FormatSupportLevel::WritePartial);

    // Media containers decode locally but are not interchange round-tripped.
    assert_eq!(level_of(Format::Mp4), FormatSupportLevel::ReadPartial);
    assert_eq!(level_of(Format::Wav), FormatSupportLevel::ReadPartial);
}
