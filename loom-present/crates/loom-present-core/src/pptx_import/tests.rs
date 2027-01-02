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
    let malformed_fld = "<p:sp><p:txBody><a:p><a:fld></a:t><a:t>X</a:fld></a:p></p:txBody></p:sp>";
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

#[test]
fn an_explicit_centre_is_kept_for_a_shape_that_centres_by_default() {
    let sp = r#"<p:sp><p:txBody><a:bodyPr/><a:p><a:pPr algn="ctr"/><a:r><a:rPr sz="1600"/><a:t>x</a:t></a:r></a:p></p:txBody></p:sp>"#;
    let style = parse_shape_style_for_tests(sp, &ElementType::ShapeRoundedRect);
    assert_eq!(style.align, Some(TextAlign::Center));
}

#[test]
fn an_inherited_centre_still_matches_the_shape_default() {
    let sp = r#"<p:sp><p:txBody><a:bodyPr/><a:p><a:r><a:rPr sz="1600"/><a:t>x</a:t></a:r></a:p></p:txBody></p:sp>"#;
    let style = parse_shape_style(sp, &ElementType::ShapeRoundedRect, Some(TextAlign::Center));
    assert_eq!(style.align, None);
}

#[test]
fn a_typeface_is_decoded_once() {
    let sp = r#"<p:sp><p:txBody><a:p><a:r><a:rPr><a:latin typeface="A&amp;amp;B"/></a:rPr><a:t>x</a:t></a:r></a:p></p:txBody></p:sp>"#;
    let style = parse_shape_style_for_tests(sp, &ElementType::ShapeRectangle);
    assert_eq!(style.font_family.as_deref(), Some("A&amp;B"));
}

#[test]
fn an_oversized_slide_part_is_refused_before_it_is_inflated() {
    let oversized = " ".repeat(MAX_SLIDE_XML_BYTES as usize + 1);
    let bytes = pptx_archive(&[
        ("ppt/presentation.xml", PRESENTATION_4X3),
        ("ppt/slides/slide1.xml", oversized.as_str()),
    ]);
    let error = import_pptx(&bytes).expect_err("an oversized slide part is refused");
    assert!(error.contains("ppt/slides/slide1.xml"), "{error}");
}

#[test]
fn single_quoted_and_line_broken_attributes_are_read() {
    let sp = "<p:sp><p:txBody><a:p><a:r><a:rPr>\n  <a:latin\n    typeface='Georgia'/>\n</a:rPr><a:t xml:space='preserve'>x</a:t></a:r></a:p></p:txBody></p:sp>";
    // The importer normalizes each part before any scanner reads it.
    let normalized = normalize_pptx_prefixes(sp);
    let style = parse_shape_style_for_tests(&normalized, &ElementType::ShapeRectangle);
    assert_eq!(style.font_family.as_deref(), Some("Georgia"));
}

#[test]
fn a_numbered_list_keeps_its_start_number_through_pptx() {
    let mut session =
        crate::PresentationSession::new(crate::PresentationDocument::new("d", "Deck"));
    session.document.slides[0].elements = vec![crate::SlideElement {
        id: "body".into(),
        element_type: ElementType::BodyText,
        content: "3. three\n4. four\nplain\n7. seven".into(),
        x: 80.0,
        y: 150.0,
        width: 800.0,
        height: 300.0,
        ..Default::default()
    }];

    let bytes = export_pptx(&session).expect("export");
    let document = import_pptx(&bytes).expect("import");
    let body = document.slides[0]
        .elements
        .iter()
        .find(|element| element.element_type == ElementType::BodyText)
        .expect("body element");
    assert_eq!(body.content, "3. three\n4. four\nplain\n7. seven");

    // A second round trip, now from the structured paragraphs, keeps it too.
    let mut session = crate::PresentationSession::new(document);
    session.document.active_index = 0;
    let again = import_pptx(&export_pptx(&session).expect("export")).expect("import");
    let body = again.slides[0]
        .elements
        .iter()
        .find(|element| element.element_type == ElementType::BodyText)
        .expect("body element");
    assert_eq!(body.content, "3. three\n4. four\nplain\n7. seven");
}
