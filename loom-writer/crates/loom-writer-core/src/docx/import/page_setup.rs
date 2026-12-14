//! Page geometry import for DOCX sections: page size, margins,
//! orientation, and the supported document background.
//!
//! Writer models one page setup. With section breaks the last section
//! that declares geometry wins (matching the header/footer import), and
//! dimensions are authoritative when a producer's `w:orient` disagrees
//! with them; differing valid sections are ordinary Word documents, not
//! corruption (#103).

use super::W_NS;
use crate::{PageAppearance, PageOrientation, PageSetup};

pub(super) fn supported_background_appearance(
    background: roxmltree::Node<'_, '_>,
) -> Option<PageAppearance> {
    if background.children().any(|child| child.is_element())
        || background
            .attributes()
            .any(|attribute| attribute.name() != "color" || attribute.namespace() != Some(W_NS))
    {
        return None;
    }
    match background.attribute((W_NS, "color"))? {
        color if color.eq_ignore_ascii_case("000000") => Some(PageAppearance::Black),
        color if color.eq_ignore_ascii_case("FFFFFF") => Some(PageAppearance::White),
        _ => None,
    }
}

pub(super) fn import_page_setup(xml: &str) -> Result<PageSetup, String> {
    let document = roxmltree::Document::parse(xml)
        .map_err(|error| format!("invalid DOCX document.xml: {error}"))?;
    let appearance = document
        .root_element()
        .children()
        .find(|node| node.has_tag_name((W_NS, "background")))
        .and_then(supported_background_appearance)
        .unwrap_or_default();
    let mut style = PageSetup::default().page_style();
    let mut orientation = PageOrientation::Portrait;
    let mut imported = None;

    for section in document.descendants().filter(|node| {
        node.has_tag_name((W_NS, "sectPr"))
            && !node
                .ancestors()
                .any(|ancestor| ancestor.has_tag_name((W_NS, "sectPrChange")))
    }) {
        let size = section
            .children()
            .find(|node| node.has_tag_name((W_NS, "pgSz")));
        let margins = section
            .children()
            .find(|node| node.has_tag_name((W_NS, "pgMar")));
        if let Some(size) = size {
            style.width_pt = twips(size, "w")?;
            style.height_pt = twips(size, "h")?;
            // Dimensions are authoritative: producers occasionally emit an
            // `orient` that disagrees with them, and the page the user
            // authored is the one with those dimensions.
            orientation = match size.attribute((W_NS, "orient")) {
                Some("landscape") if style.width_pt >= style.height_pt => {
                    PageOrientation::Landscape
                }
                Some("portrait") if style.width_pt <= style.height_pt => PageOrientation::Portrait,
                _ if style.width_pt > style.height_pt => PageOrientation::Landscape,
                _ if style.width_pt < style.height_pt => PageOrientation::Portrait,
                _ => orientation,
            };
        }
        if let Some(margins) = margins {
            if let Some(value) = optional_twips(margins, "top")? {
                style.margin_top_pt = value;
            }
            if let Some(value) = optional_twips(margins, "bottom")? {
                style.margin_bottom_pt = value;
            }
            if let Some(value) = optional_twips(margins, "left")? {
                style.margin_left_pt = value;
            }
            if let Some(value) = optional_twips(margins, "right")? {
                style.margin_right_pt = value;
            }
        }
        if size.is_some() || margins.is_some() {
            let mut setup = PageSetup::default();
            setup
                .set_custom_geometry_points(
                    style.width_pt,
                    style.height_pt,
                    style.margin_top_pt,
                    style.margin_bottom_pt,
                    style.margin_left_pt,
                    style.margin_right_pt,
                )
                .map_err(|error| format!("invalid DOCX page geometry: {error}"))?;
            setup.select_orientation(orientation);
            // Writer has one page setup. With section breaks the last
            // section that declares geometry wins (matching the
            // header/footer import) and inspect warns; differing sections
            // are ordinary Word documents, not corruption.
            imported = Some(setup);
        }
    }

    let mut imported = imported.unwrap_or_default();
    imported.appearance = appearance;
    Ok(imported)
}

fn twips(node: roxmltree::Node<'_, '_>, name: &str) -> Result<f32, String> {
    node.attribute((W_NS, name))
        .ok_or_else(|| format!("DOCX page geometry is missing {name}"))?
        .parse::<u32>()
        .map(|value| value as f32 / 20.0)
        .map_err(|_| format!("DOCX page geometry has invalid {name}"))
}

fn optional_twips(node: roxmltree::Node<'_, '_>, name: &str) -> Result<Option<f32>, String> {
    node.attribute((W_NS, name))
        .map(|value| {
            value
                .parse::<u32>()
                .map(|value| value as f32 / 20.0)
                .map_err(|_| format!("DOCX page geometry has invalid {name}"))
        })
        .transpose()
}
