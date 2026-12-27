use loom_package::zip::PackageArchive;
use loom_present_core::pptx_export::export_pptx;
use loom_present_core::pptx_import::import_pptx;
use loom_present_core::{ElementType, PresentationDocument, PresentationSession};

const NS: &str = "xmlns:p='http://schemas.openxmlformats.org/presentationml/2006/main' \
    xmlns:a='http://schemas.openxmlformats.org/drawingml/2006/main' \
    xmlns:r='http://schemas.openxmlformats.org/officeDocument/2006/relationships'";

fn slide(text: &str) -> String {
    format!(
        "<p:sld {NS}><p:cSld><p:bg><p:bgPr><a:solidFill><a:srgbClr val='102030'/></a:solidFill>\
         </p:bgPr></p:bg><p:spTree><p:grpSp><p:grpSpPr><a:xfrm><a:off x='1219200' y='0'/>\
         <a:ext cx='2438400' cy='2438400'/><a:chOff x='0' y='0'/><a:chExt cx='1219200' cy='1219200'/>\
         </a:xfrm></p:grpSpPr><p:sp><p:nvSpPr><p:cNvPr id='2' name='B'/><p:cNvSpPr/><p:nvPr/></p:nvSpPr>\
         <p:spPr><a:xfrm><a:off x='0' y='0'/><a:ext cx='1219200' cy='1219200'/></a:xfrm>\
         <a:prstGeom prst='rect'/></p:spPr><p:txBody><a:bodyPr/><!-- <a:p> --><a:p rtl='0'><a:r>\
         <a:t xml:space='preserve'>{text} </a:t></a:r><a:br/><a:r><a:t><![CDATA[x<y]]></a:t></a:r>\
         </a:p></p:txBody></p:sp></p:grpSp></p:spTree></p:cSld></p:sld>"
    )
}

#[test]
fn literal_xml_slide_order_background_and_groups_are_read() {
    let presentation = format!(
        "<p:presentation {NS}><p:sldIdLst><p:sldId id='256' r:id='rId9'/>\
         <p:sldId id='257' r:id='rId8'/></p:sldIdLst></p:presentation>"
    );
    let rels = "<Relationships><Relationship Id='rId8' Type='t/slide' Target='slides/slide1.xml'/>\
        <Relationship Id='rId9' Type='t/slide' Target='slides/slide2.xml'/></Relationships>";
    let mut archive = PackageArchive::new();
    for (path, data) in [
        ("ppt/presentation.xml", presentation.clone()),
        ("ppt/_rels/presentation.xml.rels", rels.to_string()),
        ("ppt/slides/slide1.xml", slide("one")),
        ("ppt/slides/slide2.xml", slide("two")),
    ] {
        archive.add(path, data.into_bytes()).unwrap();
    }
    let doc = import_pptx(&archive.to_bytes().unwrap()).unwrap();
    let element = &doc.slides[0].elements[0];
    assert_eq!(element.content, "two \nx<y");
    assert_eq!(doc.slides[0].bg_color, "#102030");
    // The group doubles its child and moves it right by 100 units.
    assert_eq!((element.x, element.width), (100.0, 200.0));
}

#[test]
fn export_states_the_aspect_ratio_and_import_keeps_shape_styles() {
    let mut document = PresentationDocument::new("d", "Deck");
    document.aspect_ratio_wide = false;
    document.add_slide("One", "Blank");
    let element = &mut document.slides[0].elements[0];
    element.element_type = ElementType::ShapeRoundedRect;
    let bytes = export_pptx(&PresentationSession::new(document)).unwrap();
    let archive = PackageArchive::from_bytes(&bytes).unwrap();
    let app = String::from_utf8_lossy(archive.get("docProps/app.xml").unwrap());
    assert!(app.contains("On-screen Show (4:3)"));
    let back = import_pptx(&bytes).unwrap();
    let shape = back.slides[0]
        .elements
        .iter()
        .find(|e| e.element_type == ElementType::ShapeRoundedRect)
        .unwrap();
    // The exporter's own defaults must not come back as overrides.
    assert_eq!((shape.style.font_size_pt, shape.style.bold), (None, None));
}
