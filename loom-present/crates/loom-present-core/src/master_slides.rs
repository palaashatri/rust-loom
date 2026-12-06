//! Master slides and slide layout templates for deck-wide visual consistency.

use crate::{ElementType, PresentationDocument, Slide};
use serde::{Deserialize, Serialize};

/// Slide master template for uniform slide deck styling and layouts.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MasterSlide {
    pub id: String,
    pub name: String,
    pub bg_color: String,
    pub default_title_color: String,
    pub default_body_color: String,
    pub footer_text: String,
    #[serde(default = "default_master_font")]
    pub font_family: String,
    #[serde(default)]
    pub show_slide_number: bool,
}

fn default_master_font() -> String {
    "Inter".to_string()
}

impl Default for MasterSlide {
    fn default() -> Self {
        Self {
            id: "master-default".into(),
            name: "Standard Master".into(),
            bg_color: "#1e1e2e".into(),
            default_title_color: "#cdd6f4".into(),
            default_body_color: "#a6adc8".into(),
            footer_text: "Loom Presentation".into(),
            font_family: default_master_font(),
            show_slide_number: false,
        }
    }
}

/// Built-in master slide presets offered in the Master Slide editor.
pub fn master_presets() -> Vec<MasterSlide> {
    vec![
        MasterSlide {
            id: "master-paper".into(),
            name: "Paper Editorial".into(),
            bg_color: "#ffffff".into(),
            default_title_color: "#1d1d1f".into(),
            default_body_color: "#4b5563".into(),
            footer_text: String::new(),
            font_family: "Inter".into(),
            show_slide_number: true,
        },
        MasterSlide {
            id: "master-slate".into(),
            name: "Slate Studio".into(),
            bg_color: "#0f172a".into(),
            default_title_color: "#f8fafc".into(),
            default_body_color: "#cbd5e1".into(),
            footer_text: String::new(),
            font_family: "Inter".into(),
            show_slide_number: true,
        },
        MasterSlide {
            id: "master-warm".into(),
            name: "Warm Ivory".into(),
            bg_color: "#faf7f2".into(),
            default_title_color: "#292524".into(),
            default_body_color: "#57534e".into(),
            footer_text: String::new(),
            font_family: "Georgia".into(),
            show_slide_number: true,
        },
        MasterSlide {
            id: "master-midnight".into(),
            name: "Midnight Dark".into(),
            bg_color: "#1e1e2e".into(),
            default_title_color: "#cdd6f4".into(),
            default_body_color: "#a6adc8".into(),
            footer_text: "Loom Presentation".into(),
            font_family: "Inter".into(),
            show_slide_number: true,
        },
    ]
}

/// Applies a master slide template's styling to a target slide.
pub fn apply_master_to_slide(slide: &mut Slide, master: &MasterSlide) {
    slide.bg_color = master.bg_color.clone();
    slide.dynamic_bg = None;
    for elem in &mut slide.elements {
        match elem.element_type {
            ElementType::Title | ElementType::StatCard => {
                elem.style.color = Some(master.default_title_color.clone());
                if !master.font_family.trim().is_empty() {
                    elem.style.font_family = Some(master.font_family.clone());
                }
            }
            ElementType::Subtitle | ElementType::BodyText => {
                elem.style.color = Some(master.default_body_color.clone());
                if !master.font_family.trim().is_empty() {
                    elem.style.font_family = Some(master.font_family.clone());
                }
            }
            _ => {}
        }
    }
}

/// Applies a master slide to every slide in `doc` and syncs document footer/slide-number flags.
pub fn apply_master_to_deck(doc: &mut PresentationDocument, master: &MasterSlide) {
    doc.master = master.clone();
    if !master.footer_text.is_empty() {
        doc.footer_text = master.footer_text.clone();
    }
    doc.show_slide_number = master.show_slide_number;
    for slide in &mut doc.slides {
        apply_master_to_slide(slide, master);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apply_master_to_deck_updates_all_slides_and_elements() {
        let mut doc = PresentationDocument::new("m1", "Master Test");
        doc.add_slide("Second", "content");
        let master = MasterSlide {
            id: "master-slate".into(),
            name: "Slate".into(),
            bg_color: "#0f172a".into(),
            default_title_color: "#f8fafc".into(),
            default_body_color: "#cbd5e1".into(),
            footer_text: "Confidential".into(),
            font_family: "Georgia".into(),
            show_slide_number: true,
        };
        apply_master_to_deck(&mut doc, &master);
        assert_eq!(doc.footer_text, "Confidential");
        assert!(doc.show_slide_number);
        for slide in &doc.slides {
            assert_eq!(slide.bg_color, "#0f172a");
            for elem in &slide.elements {
                if elem.element_type == ElementType::Title {
                    assert_eq!(elem.style.color.as_deref(), Some("#f8fafc"));
                    assert_eq!(elem.style.font_family.as_deref(), Some("Georgia"));
                }
            }
        }
    }
}
