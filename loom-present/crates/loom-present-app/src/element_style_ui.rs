//! The inspector's text style controls: showing the selected object's look and
//! applying a choice to every selected text object or shape as one undo step.

use std::cell::RefCell;
use std::rc::Rc;

use loom_present_core::{
    ElementStyle, PresentationSession, TextAlign, TextRangeStyleChange, VerticalAnchor, PALETTE,
};
use slint::{ComponentHandle, ModelRc, VecModel};

use crate::object_parts::{color, look};
use crate::{refresh, set_status, ElementInk, GuiState, LoomColorSwatch, PresentApp};

#[path = "parity_ui.rs"]
pub(crate) mod parity_ui;
use loom_ui::color_palette::{
    color_from_rgb, format_hex_rgb, parse_hex_rgb, swatch_name_for_rgb, LOOM_SWATCHES,
};

fn slot_of(hex: Option<&str>) -> i32 {
    hex.and_then(|hex| PALETTE.iter().position(|p| p.eq_ignore_ascii_case(hex)))
        .map_or(-1, |slot| slot as i32)
}

fn publish_color_well(
    hex: Option<&str>,
    mixed: bool,
    auto_label: &str,
    default_rgb: u32,
) -> (String, bool, bool, String, slint::Color) {
    if mixed {
        return (
            String::new(),
            false,
            true,
            "Mixed".to_string(),
            color_from_rgb(default_rgb),
        );
    }
    let Some(raw) = hex.filter(|s| !s.is_empty()) else {
        return (
            String::new(),
            true,
            false,
            auto_label.to_string(),
            color_from_rgb(default_rgb),
        );
    };
    if let Some(rgb) = parse_hex_rgb(raw) {
        let formatted = format_hex_rgb(rgb);
        let label = swatch_name_for_rgb(rgb)
            .map(|n| n.to_string())
            .unwrap_or_else(|| formatted.clone());
        (formatted, false, false, label, color_from_rgb(rgb))
    } else {
        (raw.to_string(), false, false, raw.to_string(), color(raw))
    }
}

/// Show the active object's style in the inspector; hide the controls when it
/// is a picture, table or chart. The family also reports when the selected
/// objects disagree, instead of showing the active object's family for all.
pub(crate) fn publish(
    app: &PresentApp,
    session: &PresentationSession,
    element: &loom_present_core::SlideElement,
) {
    parity_ui::publish_selection_effects(app, session);
    let ink = app.global::<ElementInk>();
    let is_pic = element.element_type == loom_present_core::ElementType::Picture;
    ink.set_is_picture_selected(is_pic);
    if is_pic {
        let eff = element.effects.as_ref();
        let mask_label = eff.and_then(|x| x.mask).map_or("None", |m| m.label());
        let crop_label = match eff.and_then(|x| x.crop) {
            Some(c) if !c.is_identity() => "Cropped",
            _ => "None",
        };
        ink.set_image_mask_label(mask_label.into());
        ink.set_image_crop_label(crop_label.into());
    }
    let Some(active_look) = look(element) else {
        ink.set_available(false);
        return;
    };
    ink.set_available(true);
    ink.set_size_label(format!("{:.0} pt", active_look.size_pt).into());
    ink.set_bold(active_look.bold);
    ink.set_italic(active_look.italic);
    let eff_underline = if element.runs.is_empty() {
        element.style.underline
    } else {
        element
            .runs
            .iter()
            .any(|r| r.underline.unwrap_or(element.style.underline))
    };
    let eff_strikethrough = if element.runs.is_empty() {
        element.style.strikethrough
    } else {
        element
            .runs
            .iter()
            .any(|r| r.strikethrough.unwrap_or(element.style.strikethrough))
    };
    ink.set_underline(eff_underline);
    ink.set_strikethrough(eff_strikethrough);
    ink.set_align(active_look.align);
    ink.set_vertical_anchor(active_look.vertical_anchor);
    ink.set_color_slot(slot_of(element.style.color.as_deref()));
    ink.set_fill_slot(slot_of(element.style.fill.as_deref()));

    // Compute mixed-value flags across all selected styleable elements
    let selected_looks: Vec<(
        &loom_present_core::SlideElement,
        crate::object_parts::TextLook,
    )> = session
        .document
        .active_slide()
        .map(|slide| {
            slide
                .elements
                .iter()
                .filter(|c| session.selected_elements.contains(&c.id))
                .filter_map(|c| Some((c, look(c)?)))
                .collect()
        })
        .unwrap_or_default();

    let size_mixed = selected_looks.split_first().is_some_and(|(f, rest)| {
        rest.iter()
            .any(|(_, l)| (l.size_pt - f.1.size_pt).abs() > 0.1)
    });
    let bold_mixed = selected_looks
        .split_first()
        .is_some_and(|(f, rest)| rest.iter().any(|(_, l)| l.bold != f.1.bold));
    let italic_mixed = selected_looks
        .split_first()
        .is_some_and(|(f, rest)| rest.iter().any(|(_, l)| l.italic != f.1.italic));
    let underline_mixed = selected_looks.split_first().is_some_and(|(f, rest)| {
        let first_u = if f.0.runs.is_empty() {
            f.0.style.underline
        } else {
            f.0.runs
                .iter()
                .any(|r| r.underline.unwrap_or(f.0.style.underline))
        };
        let within_runs = !f.0.runs.is_empty()
            && f.0
                .runs
                .iter()
                .any(|r| r.underline.unwrap_or(f.0.style.underline) != first_u);
        within_runs
            || rest.iter().any(|(e, _)| {
                let u = if e.runs.is_empty() {
                    e.style.underline
                } else {
                    e.runs
                        .iter()
                        .any(|r| r.underline.unwrap_or(e.style.underline))
                };
                u != first_u
            })
    });
    let strikethrough_mixed = selected_looks.split_first().is_some_and(|(f, rest)| {
        let first_s = if f.0.runs.is_empty() {
            f.0.style.strikethrough
        } else {
            f.0.runs
                .iter()
                .any(|r| r.strikethrough.unwrap_or(f.0.style.strikethrough))
        };
        let within_runs = !f.0.runs.is_empty()
            && f.0
                .runs
                .iter()
                .any(|r| r.strikethrough.unwrap_or(f.0.style.strikethrough) != first_s);
        within_runs
            || rest.iter().any(|(e, _)| {
                let s = if e.runs.is_empty() {
                    e.style.strikethrough
                } else {
                    e.runs
                        .iter()
                        .any(|r| r.strikethrough.unwrap_or(e.style.strikethrough))
                };
                s != first_s
            })
    });
    let align_mixed = selected_looks
        .split_first()
        .is_some_and(|(f, rest)| rest.iter().any(|(_, l)| l.align != f.1.align));
    let vertical_anchor_mixed = selected_looks.split_first().is_some_and(|(f, rest)| {
        rest.iter()
            .any(|(_, l)| l.vertical_anchor != f.1.vertical_anchor)
    });
    let text_color_mixed = selected_looks
        .split_first()
        .is_some_and(|(f, rest)| rest.iter().any(|(e, _)| e.style.color != f.0.style.color));
    let fill_color_mixed = selected_looks.split_first().is_some_and(|(f, rest)| {
        rest.iter()
            .any(|(e, _)| e.style.fill != f.0.style.fill || e.style.no_fill != f.0.style.no_fill)
    });

    ink.set_size_mixed(size_mixed);
    ink.set_bold_mixed(bold_mixed);
    ink.set_italic_mixed(italic_mixed);
    ink.set_underline_mixed(underline_mixed);
    ink.set_strikethrough_mixed(strikethrough_mixed);
    ink.set_align_mixed(align_mixed);
    ink.set_vertical_anchor_mixed(vertical_anchor_mixed);

    let (t_hex, t_auto, t_mix, t_lbl, t_sw) = publish_color_well(
        element.style.color.as_deref(),
        text_color_mixed,
        "Automatic",
        0x1D1D1F,
    );
    ink.set_text_color_hex(t_hex.into());
    ink.set_text_color_automatic(t_auto);
    ink.set_text_color_mixed(t_mix);
    ink.set_text_color_label(t_lbl.into());
    ink.set_text_color_swatch(t_sw);

    let (f_hex, f_auto, f_mix, f_lbl, f_sw) = publish_color_well(
        element.style.fill.as_deref(),
        fill_color_mixed,
        "No fill",
        0xE6F0FC,
    );
    ink.set_fill_color_hex(f_hex.into());
    ink.set_fill_color_automatic(f_auto);
    ink.set_fill_color_mixed(f_mix);
    ink.set_fill_color_label(f_lbl.into());
    ink.set_fill_color_swatch(f_sw);

    let (family, mixed) = session
        .document
        .active_slide()
        .map(|slide| {
            let (_, families) = selection_font_families(slide, &session.selected_elements);
            match families.split_first() {
                Some((first, rest)) => {
                    let mixed = rest.iter().any(|family| family != first);
                    (
                        if mixed {
                            String::new()
                        } else {
                            first.clone().unwrap_or_default()
                        },
                        mixed,
                    )
                }
                None => (String::new(), false),
            }
        })
        .unwrap_or_default();
    ink.set_font_family(family.clone().into());
    ink.set_font_family_mixed(mixed);
    crate::font_picker::publish_current(
        app,
        if family.is_empty() {
            None
        } else {
            Some(family.as_str())
        },
        mixed,
    );
}

/// Publish document-level properties (slide background, aspect ratio, deck stats,
/// active layout, and deck theme preset) regardless of element selection.
pub(crate) fn publish_document(app: &PresentApp, session: &PresentationSession) {
    let ink = app.global::<ElementInk>();
    let bg_hex_opt = session
        .document
        .active_slide()
        .map(|s| s.bg_color.as_str())
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("#ffffff"));
    let (b_hex, b_auto, b_mix, b_lbl, b_sw) =
        publish_color_well(bg_hex_opt, false, "Theme paper", 0xFFFFFF);
    ink.set_bg_color_hex(b_hex.into());
    ink.set_bg_color_automatic(b_auto);
    ink.set_bg_color_mixed(b_mix);
    ink.set_bg_color_label(b_lbl.into());
    ink.set_bg_color_swatch(b_sw);

    let wide = session.document.aspect_ratio_wide;
    app.set_aspect_ratio_wide(wide);
    ink.set_aspect_ratio(if wide { "16:9" } else { "4:3" }.into());
    let slides_n = session.document.slides.len();
    let dims = if wide {
        "1000 × 562.5 pt"
    } else {
        "1000 × 750 pt"
    };
    ink.set_deck_stats(
        format!(
            "{slides_n} {} · {dims}",
            if slides_n == 1 { "slide" } else { "slides" }
        )
        .into(),
    );
    let active_layout = session
        .document
        .active_slide()
        .map(|s| s.layout.as_str())
        .unwrap_or("content");
    ink.set_active_layout(active_layout.into());
    let theme_idx = session
        .document
        .active_slide()
        .map(|s| {
            if s.bg_color.eq_ignore_ascii_case("#0F172A") {
                1
            } else if s.bg_color.eq_ignore_ascii_case("#FAF7F2") {
                2
            } else {
                0
            }
        })
        .unwrap_or(0);
    ink.set_deck_theme_index(theme_idx);
}

pub(crate) fn clear(app: &PresentApp) {
    let ink = app.global::<ElementInk>();
    ink.set_available(false);
    ink.set_is_picture_selected(false);
    ink.set_font_family("".into());
    ink.set_font_family_mixed(false);
}

/// A number as the geometry fields show it: whole when it is whole, else one decimal.
fn shown(value: f32) -> String {
    if (value - value.round()).abs() < 0.05 {
        format!("{:.0}", value)
    } else {
        format!("{value:.1}")
    }
}

/// Fill the position, size and rotation fields from the active object.
pub(crate) fn publish_geometry(app: &PresentApp, element: &loom_present_core::SlideElement) {
    let ink = app.global::<ElementInk>();
    ink.set_x_text(shown(element.x).into());
    ink.set_y_text(shown(element.y).into());
    ink.set_w_text(shown(element.width).into());
    ink.set_h_text(shown(element.height).into());
    ink.set_rot_text(shown(element.rotation_deg).into());
}

/// The 1000-unit slide is 13⅓ inches wide in both PDF and PPTX exports.
fn parse_number(field: &str, text: &str) -> Option<f32> {
    let text = text.trim().to_ascii_lowercase();
    let units: &[(&str, f32)] = if field == "rot" {
        &[("°", 1.0), ("deg", 1.0)]
    } else {
        &[
            ("in", 75.0),
            ("cm", 75.0 / 2.54),
            ("mm", 75.0 / 25.4),
            ("pt", 75.0 / 72.0),
        ]
    };
    let (number, factor) = units
        .iter()
        .find_map(|(suffix, factor)| {
            text.strip_suffix(suffix)
                .map(|number| (number.trim(), *factor))
        })
        .unwrap_or((&text, 1.0));
    number
        .parse::<f32>()
        .ok()
        .map(|value| value * factor)
        .filter(|value| value.is_finite())
}

pub(crate) fn apply_geometry_with_aspect(
    state: &GuiState,
    field: &str,
    text: &str,
    aspect_locked: bool,
) -> Result<bool, String> {
    if text.trim().is_empty() {
        return Ok(false);
    }
    let value = parse_number(field, text).ok_or_else(|| {
        let units = if field == "rot" {
            "° or deg"
        } else {
            "in, cm, mm or pt"
        };
        format!(
            "'{}' is not a number with a supported unit ({units})",
            text.trim()
        )
    })?;
    let mut session = state.session.borrow_mut();
    let selected: Vec<(String, f32, f32, f32, f32)> = session
        .document
        .active_slide()
        .map(|slide| {
            slide
                .elements
                .iter()
                .filter(|element| session.selected_elements.contains(&element.id))
                .map(|element| {
                    (
                        element.id.clone(),
                        element.x,
                        element.y,
                        element.width,
                        element.height,
                    )
                })
                .collect()
        })
        .unwrap_or_default();
    let (id, x, y, width, height) = match selected.as_slice() {
        [] => return Ok(false),
        [element] => (*element).clone(),
        _ => return Err("Select one object to type exact geometry".into()),
    };
    Ok(match field {
        "x" => session.transform_element(&id, value, y, width, height),
        "y" => session.transform_element(&id, x, value, width, height),
        "w" => {
            let new_h = if aspect_locked && width > 1.0 {
                (height * (value / width)).max(10.0)
            } else {
                height
            };
            session.transform_element(&id, x, y, value, new_h)
        }
        "h" => {
            let new_w = if aspect_locked && height > 1.0 {
                (width * (value / height)).max(10.0)
            } else {
                width
            };
            session.transform_element(&id, x, y, new_w, value)
        }
        "rot" => session.set_element_rotation(&id, value),
        _ => false,
    })
}

thread_local! {
    /// The text range currently selected in the canvas editor, as
    /// `(element id, byte start, byte end)`. The editor reports it on every
    /// cursor move (the Writer's selection-changed pattern); a collapsed
    /// cursor, a changed slide or undo clears it, so styling then applies
    /// to the whole element as before.
    static ACTIVE_TEXT_RANGE: RefCell<Option<(String, usize, usize)>> =
        const { RefCell::new(None) };
}

/// Records the editor's selection for `element_id`; a collapsed cursor
/// (anchor == cursor) clears any previous range.
pub(crate) fn set_active_text_range(element_id: &str, anchor: i32, cursor: i32) {
    let range = if anchor < 0 || cursor < 0 || anchor == cursor {
        None
    } else {
        let (start, end) = (anchor.min(cursor) as usize, anchor.max(cursor) as usize);
        Some((element_id.to_string(), start, end))
    };
    ACTIVE_TEXT_RANGE.with(|cell| *cell.borrow_mut() = range);
}

pub(crate) fn clear_active_text_range() {
    ACTIVE_TEXT_RANGE.with(|cell| *cell.borrow_mut() = None);
}

fn active_text_range_for(element_id: &str) -> Option<(usize, usize)> {
    ACTIVE_TEXT_RANGE.with(|cell| match &*cell.borrow() {
        Some((id, start, end)) if id == element_id => Some((*start, *end)),
        _ => None,
    })
}

/// Whether every run overlapping `range` reads as styled by `effective`.
fn range_all_effective(
    element: &loom_present_core::SlideElement,
    range: (usize, usize),
    effective: impl Fn(&loom_present_core::StyledTextRun) -> bool,
) -> bool {
    let (start, end) = range;
    let mut cursor = 0usize;
    let mut any = false;
    let mut all = true;
    for run in element.effective_runs() {
        let run_end = cursor + run.text.len();
        let overlaps = run_end > start && cursor < end;
        cursor = run_end;
        if overlaps {
            any = true;
            if !effective(&run) {
                all = false;
            }
        }
    }
    any && all
}

/// The size set on the first run in `range`, if it has one of its own.
fn range_size(element: &loom_present_core::SlideElement, range: (usize, usize)) -> Option<f32> {
    let mut cursor = 0usize;
    for run in element.effective_runs() {
        cursor += run.text.len();
        if cursor > range.0 {
            return run.font_size_pt;
        }
    }
    None
}

/// Applies `change` to `range` of one element as one undoable step (through
/// the session's checkpointing) and reports whether anything changed.
fn apply_range_change(
    session: &mut PresentationSession,
    element_id: &str,
    range: (usize, usize),
    change: TextRangeStyleChange,
) -> bool {
    let before = session
        .document
        .active_slide()
        .and_then(|slide| slide.elements.iter().find(|e| e.id == element_id))
        .map(|element| (element.content.clone(), element.runs.clone()));
    if session
        .style_text_range(element_id, range.0, range.1, change)
        .is_err()
    {
        return false;
    }
    let after = session
        .document
        .active_slide()
        .and_then(|slide| slide.elements.iter().find(|e| e.id == element_id))
        .map(|element| (element.content.clone(), element.runs.clone()));
    before != after
}

/// Apply one control's choice to the selected text objects and shapes.
/// Returns the status words for a change, or `None` when nothing changed.
pub(crate) fn apply(state: &GuiState, kind: &str, value: i32) -> Option<String> {
    let mut session = state.session.borrow_mut();
    let slide = session.document.active_slide()?;
    let styleable: Vec<(String, crate::object_parts::TextLook)> = slide
        .elements
        .iter()
        .filter(|element| session.selected_elements.contains(&element.id))
        .filter_map(|element| Some((element.id.clone(), look(element)?)))
        .collect();
    let (_, base) = styleable.first()?;
    let (size, bold, italic) = (base.size_pt, base.bold, base.italic);
    let ids: Vec<String> = styleable.iter().map(|(id, _)| id.clone()).collect();
    // A text selection in the editor styles only that range; alignment,
    // anchoring and fills stay element-level, as in the Writer.
    let range = if ids.len() == 1 {
        active_text_range_for(&ids[0])
    } else {
        None
    };
    let range_element = range.and_then(|_| {
        slide
            .elements
            .iter()
            .find(|element| element.id == ids[0])
            .cloned()
    });
    let slot = usize::try_from(value)
        .ok()
        .and_then(|slot| PALETTE.get(slot));
    let (changed, words) = match kind {
        "size" => {
            // A text selection steps from the size it has, not the object's.
            let from = range
                .zip(range_element.as_ref())
                .and_then(|(range, element)| range_size(element, range))
                .unwrap_or(size);
            let next = ElementStyle::stepped_size(from, value);
            let changed = match (range, &range_element) {
                (Some(range), _) => apply_range_change(
                    &mut session,
                    &ids[0],
                    range,
                    TextRangeStyleChange {
                        font_size_pt: Some(Some(next)),
                        ..Default::default()
                    },
                ),
                _ => session.restyle_elements_and_runs(
                    &ids,
                    |style| style.font_size_pt = Some(next),
                    |run| run.font_size_pt = Some(next),
                ),
            };
            (changed, format!("Text size {next:.0} pt"))
        }
        "bold" => match (range, &range_element) {
            (Some(range), Some(element)) => {
                let on = !range_all_effective(element, range, |run| run.bold.unwrap_or(bold));
                (
                    apply_range_change(
                        &mut session,
                        &ids[0],
                        range,
                        TextRangeStyleChange {
                            bold: Some(Some(on)),
                            ..Default::default()
                        },
                    ),
                    format!("Bold {}", if on { "on" } else { "off" }),
                )
            }
            _ => (
                session.restyle_elements_and_runs(
                    &ids,
                    |style| style.bold = Some(!bold),
                    |run| run.bold = Some(!bold),
                ),
                format!("Bold {}", if bold { "off" } else { "on" }),
            ),
        },
        "italic" => match (range, &range_element) {
            (Some(range), Some(element)) => {
                let on = !range_all_effective(element, range, |run| run.italic.unwrap_or(italic));
                (
                    apply_range_change(
                        &mut session,
                        &ids[0],
                        range,
                        TextRangeStyleChange {
                            italic: Some(on),
                            ..Default::default()
                        },
                    ),
                    format!("Italic {}", if on { "on" } else { "off" }),
                )
            }
            _ => (
                session.restyle_elements_and_runs(
                    &ids,
                    |style| style.italic = !italic,
                    |run| run.italic = Some(!italic),
                ),
                format!("Italic {}", if italic { "off" } else { "on" }),
            ),
        },
        "underline" => {
            if let (Some(range), Some(element)) = (range, &range_element) {
                let on = !range_all_effective(element, range, |run| {
                    run.underline.unwrap_or(element.style.underline)
                });
                return apply_range_change(
                    &mut session,
                    &ids[0],
                    range,
                    TextRangeStyleChange {
                        underline: Some(on),
                        ..Default::default()
                    },
                )
                .then(|| format!("Underline {}", if on { "on" } else { "off" }));
            }
            let current = slide
                .elements
                .iter()
                .find(|e| e.id == ids[0])
                .is_some_and(|e| {
                    if e.runs.is_empty() {
                        e.style.underline
                    } else {
                        e.runs
                            .iter()
                            .any(|r| r.underline.unwrap_or(e.style.underline))
                    }
                });
            (
                session.restyle_elements_and_runs(
                    &ids,
                    |style| style.underline = !current,
                    |run| run.underline = Some(!current),
                ),
                format!("Underline {}", if current { "off" } else { "on" }),
            )
        }
        "strikethrough" => {
            if let (Some(range), Some(element)) = (range, &range_element) {
                let on = !range_all_effective(element, range, |run| {
                    run.strikethrough.unwrap_or(element.style.strikethrough)
                });
                return apply_range_change(
                    &mut session,
                    &ids[0],
                    range,
                    TextRangeStyleChange {
                        strikethrough: Some(on),
                        ..Default::default()
                    },
                )
                .then(|| format!("Strikethrough {}", if on { "on" } else { "off" }));
            }
            let current = slide
                .elements
                .iter()
                .find(|e| e.id == ids[0])
                .is_some_and(|e| {
                    if e.runs.is_empty() {
                        e.style.strikethrough
                    } else {
                        e.runs
                            .iter()
                            .any(|r| r.strikethrough.unwrap_or(e.style.strikethrough))
                    }
                });
            (
                session.restyle_elements_and_runs(
                    &ids,
                    |style| style.strikethrough = !current,
                    |run| run.strikethrough = Some(!current),
                ),
                format!("Strikethrough {}", if current { "off" } else { "on" }),
            )
        }
        "align" => {
            let align = match value {
                0 => TextAlign::Left,
                2 => TextAlign::Right,
                _ => TextAlign::Center,
            };
            (
                session.restyle_elements(&ids, |style| style.align = Some(align)),
                format!("Aligned {align:?}").to_lowercase(),
            )
        }
        "vertical-anchor" => {
            let anchor = match value {
                0 => VerticalAnchor::Top,
                2 => VerticalAnchor::Bottom,
                _ => VerticalAnchor::Middle,
            };
            (
                session.restyle_elements(&ids, |style| style.vertical_anchor = anchor),
                format!("Text anchored {anchor:?}").to_lowercase(),
            )
        }
        "color" => {
            let hex = slot.map(|hex| (*hex).to_string());
            let changed = match range {
                Some(range) => apply_range_change(
                    &mut session,
                    &ids[0],
                    range,
                    TextRangeStyleChange {
                        color: Some(hex.clone()),
                        ..Default::default()
                    },
                ),
                None => session.restyle_elements_and_runs(
                    &ids,
                    |style| style.color = hex.clone(),
                    |run| run.color = hex.clone(),
                ),
            };
            (
                changed,
                if slot.is_some() {
                    "Text colour set"
                } else {
                    "Text colour automatic"
                }
                .to_string(),
            )
        }
        "fill" => {
            let hex = slot.map(|hex| (*hex).to_string());
            (
                session.restyle_elements(&ids, |style| {
                    style.fill = hex.clone();
                    style.no_fill = false;
                }),
                if slot.is_some() {
                    "Fill set"
                } else {
                    "Fill removed"
                }
                .to_string(),
            )
        }
        _ => return None,
    };
    changed.then_some(words)
}

fn selection_font_families(
    slide: &loom_present_core::Slide,
    selected_ids: &[String],
) -> (Vec<String>, Vec<Option<String>>) {
    let mut ids = Vec::new();
    let mut families = Vec::new();
    for element in &slide.elements {
        if !selected_ids.contains(&element.id) || look(element).is_none() {
            continue;
        }
        ids.push(element.id.clone());
        let elem_family = element
            .style
            .font_family
            .as_deref()
            .and_then(|name| loom_present_core::normalize_font_family(name).ok());
        if element.runs.is_empty() {
            families.push(elem_family);
        } else {
            for run in &element.runs {
                let run_family = run
                    .font_family
                    .as_deref()
                    .and_then(|name| loom_present_core::normalize_font_family(name).ok())
                    .or_else(|| elem_family.clone());
                families.push(run_family);
            }
        }
    }
    (ids, families)
}

/// Apply a font family name, or the theme's face when the field is empty, to
/// every selected text object and shape as one undo step. In a mixed selection
/// the field is empty because the objects disagree; submitting that empty field
/// is a no-op rather than wiping every family.
pub(crate) fn apply_font(state: &GuiState, text: &str) -> Result<Option<String>, String> {
    apply_font_with_reset(state, text, false)
}

pub(crate) fn apply_font_with_reset(
    state: &GuiState,
    text: &str,
    allow_mixed_reset: bool,
) -> Result<Option<String>, String> {
    let family = if text.trim().is_empty() {
        None
    } else {
        Some(loom_present_core::normalize_font_family(text)?)
    };
    let mut session = state.session.borrow_mut();
    let (ids, families) = session
        .document
        .active_slide()
        .map(|slide| selection_font_families(slide, &session.selected_elements))
        .unwrap_or_default();
    let mixed = families
        .split_first()
        .is_some_and(|(first, rest)| rest.iter().any(|candidate| candidate != first));
    if family.is_none() && mixed && !allow_mixed_reset {
        return Ok(None);
    }
    if ids.is_empty() {
        return Ok(None);
    }
    if ids.len() == 1 {
        if let Some(range) = active_text_range_for(&ids[0]) {
            let changed = apply_range_change(
                &mut session,
                &ids[0],
                range,
                TextRangeStyleChange {
                    font_family: Some(family.clone()),
                    ..Default::default()
                },
            );
            return Ok(changed.then(|| match family {
                Some(family) => format!("Font family {family}"),
                None => "Font family follows the theme".to_string(),
            }));
        }
    }
    let changed = session.restyle_elements_and_runs(
        &ids,
        |style| style.font_family = family.clone(),
        |run| run.font_family = family.clone(),
    );
    Ok(changed.then(|| match family {
        Some(family) => format!("Font family {family}"),
        None => "Font family follows the theme".to_string(),
    }))
}

/// Ask for a style change as the inspector's controls do; the shortcuts and the
/// palette go through the same callback.
pub(crate) fn request(app: &PresentApp, kind: &str, value: i32) {
    app.global::<ElementInk>()
        .invoke_requested(kind.into(), value);
}

pub(crate) fn wire(app: &PresentApp, state: &Rc<GuiState>) {
    parity_ui::wire(app, state);
    {
        let state = state.clone();
        app.on_element_text_selection_changed(move |index, anchor, cursor| {
            if index < 0 {
                clear_active_text_range();
                return;
            }
            let element_id = state
                .session
                .borrow()
                .document
                .active_slide()
                .and_then(|slide| slide.elements.get(index as usize))
                .map(|element| element.id.clone());
            match element_id {
                Some(id) => set_active_text_range(&id, anchor, cursor),
                None => clear_active_text_range(),
            }
        });
    }
    let ink = app.global::<ElementInk>();
    ink.set_palette(ModelRc::new(VecModel::from(
        PALETTE.iter().map(|hex| color(hex)).collect::<Vec<_>>(),
    )));
    ink.set_color_swatches(ModelRc::new(VecModel::from(
        LOOM_SWATCHES
            .iter()
            .map(|swatch| LoomColorSwatch {
                swatch: color_from_rgb(swatch.rgb),
                hex: swatch.hex.into(),
                name: swatch.name.into(),
            })
            .collect::<Vec<_>>(),
    )));
    {
        let app_ref = app.as_weak();
        ink.on_color_toggled(move |kind| {
            let Some(app) = app_ref.upgrade() else { return };
            let ink = app.global::<ElementInk>();
            let cur = ink.get_active_palette();
            if cur == kind {
                ink.set_active_palette("".into());
            } else {
                ink.set_active_palette(kind);
                ink.set_hex_error("".into());
            }
        });
    }
    {
        let (state, app_ref) = (state.clone(), app.as_weak());
        ink.on_arrange_requested(move |action| {
            let Some(app) = app_ref.upgrade() else { return };
            if parity_ui::handle_arrange_parity(&app, &state, action.as_str()) {
                return;
            }
            let mut session = state.session.borrow_mut();
            let changed = match action.as_str() {
                "front" => session.bring_to_front(),
                "forward" => session.bring_forward(),
                "backward" => session.send_backward(),
                "back" => session.send_to_back(),
                "align-left" => session.align_selected(loom_present_core::arrange::AlignMode::Left),
                "align-center" => {
                    session.align_selected(loom_present_core::arrange::AlignMode::Center)
                }
                "align-right" => {
                    session.align_selected(loom_present_core::arrange::AlignMode::Right)
                }
                "align-top" => session.align_selected(loom_present_core::arrange::AlignMode::Top),
                "align-middle" => {
                    session.align_selected(loom_present_core::arrange::AlignMode::Middle)
                }
                "align-bottom" => {
                    session.align_selected(loom_present_core::arrange::AlignMode::Bottom)
                }
                "dist-h" => session
                    .distribute_selected(loom_present_core::arrange::DistributeAxis::Horizontal),
                "dist-v" => session
                    .distribute_selected(loom_present_core::arrange::DistributeAxis::Vertical),
                "rot-ccw" => session.rotate_selected_by(-90.0),
                "rot-cw" => session.rotate_selected_by(90.0),
                _ => false,
            };
            drop(session);
            if changed {
                refresh(&app, &state);
            }
        });
    }
    {
        let (state, app_ref) = (state.clone(), app.as_weak());
        ink.on_layout_picked(move |layout| {
            let Some(app) = app_ref.upgrade() else { return };
            let mut session = state.session.borrow_mut();
            session.checkpoint();
            if let Some(slide) = session.document.active_slide_mut() {
                crate::slide_layouts::apply_layout(slide, layout.as_str());
            }
            drop(session);
            refresh(&app, &state);
        });
    }
    {
        let (state, app_ref) = (state.clone(), app.as_weak());
        ink.on_aspect_requested(move |ratio| {
            let Some(app) = app_ref.upgrade() else { return };
            let wide = ratio.as_str() != "4:3";
            state.session.borrow_mut().set_aspect_ratio_wide(wide);
            app.set_aspect_ratio_wide(wide);
            refresh(&app, &state);
        });
    }
    {
        let (state, app_ref) = (state.clone(), app.as_weak());
        ink.on_theme_preset_requested(move |idx| {
            let Some(app) = app_ref.upgrade() else { return };
            let theme_id = match idx {
                1 => "executive-pitch",
                2 => "editorial-portfolio",
                _ => "blank",
            };
            let changed = {
                let mut session = state.session.borrow_mut();
                loom_present_core::templates::apply_theme_preset(&mut session, theme_id).is_ok()
            };
            if changed {
                refresh(&app, &state);
            }
        });
    }
    {
        let (state, app_ref) = (state.clone(), app.as_weak());
        ink.on_color_picked(move |kind, hex| {
            let Some(app) = app_ref.upgrade() else { return };
            let hex_val = if hex.is_empty() {
                None
            } else {
                Some(hex.to_string())
            };
            let mut session = state.session.borrow_mut();
            let changed = match kind.as_str() {
                "text" => {
                    let ids: Vec<String> = session.selected_elements.clone();
                    match ids.as_slice() {
                        [id] => match active_text_range_for(id) {
                            Some(range) => apply_range_change(
                                &mut session,
                                id,
                                range,
                                TextRangeStyleChange {
                                    color: Some(hex_val.clone()),
                                    ..Default::default()
                                },
                            ),
                            None => session.restyle_elements_and_runs(
                                &ids,
                                |s| s.color = hex_val.clone(),
                                |r| r.color = hex_val.clone(),
                            ),
                        },
                        _ => session.restyle_elements_and_runs(
                            &ids,
                            |s| s.color = hex_val.clone(),
                            |r| r.color = hex_val.clone(),
                        ),
                    }
                }
                "fill" => {
                    let ids: Vec<String> = session.selected_elements.clone();
                    session.restyle_elements(&ids, |s| {
                        s.fill = hex_val.clone();
                        s.no_fill = false;
                    })
                }
                "bg" => session.set_slide_background(hex_val.as_deref().unwrap_or("#ffffff")),
                _ => false,
            };
            drop(session);
            app.global::<ElementInk>().set_active_palette("".into());
            if changed {
                refresh(&app, &state);
            }
        });
    }
    {
        let app_ref = app.as_weak();
        ink.on_hex_edited(move |_val| {
            if let Some(app) = app_ref.upgrade() {
                app.global::<ElementInk>().set_hex_error("".into());
            }
        });
    }
    {
        let app_ref = app.as_weak();
        ink.on_hex_submitted(move |kind, val| {
            let Some(app) = app_ref.upgrade() else { return };
            let trimmed = val.trim().trim_start_matches('#');
            if trimmed.len() == 6 && trimmed.chars().all(|c| c.is_ascii_hexdigit()) {
                let normalized = format!("#{}", trimmed.to_ascii_uppercase());
                app.global::<ElementInk>()
                    .invoke_color_picked(kind, normalized.into());
            } else {
                app.global::<ElementInk>()
                    .set_hex_error("Enter #RRGGBB".into());
            }
        });
    }
    {
        let (state, app_ref) = (state.clone(), app.as_weak());
        ink.on_geometry_requested(move |field, text| {
            let Some(app) = app_ref.upgrade() else { return };
            let locked = app.global::<ElementInk>().get_aspect_locked();
            let message =
                apply_geometry_with_aspect(&state, field.as_str(), text.as_str(), locked).err();
            // Whatever happened, the fields show the object's real values again.
            refresh(&app, &state);
            if let Some(message) = message {
                crate::set_failure_status(&app, &message);
            }
        });
    }
    {
        let (state, app_ref) = (state.clone(), app.as_weak());
        ink.on_font_requested(move |text| {
            let Some(app) = app_ref.upgrade() else { return };
            match apply_font(&state, text.as_str()) {
                Ok(words) => {
                    // The field shows the document's canonical family again.
                    refresh(&app, &state);
                    if let Some(words) = words {
                        set_status(&app, &words);
                    }
                }
                Err(message) => {
                    // A rejected name changes nothing and the field shows the truth again.
                    refresh(&app, &state);
                    crate::set_failure_status(&app, &message);
                }
            }
        });
    }
    {
        let (state, app_ref) = (state.clone(), app.as_weak());
        ink.on_font_cancelled(move || {
            if let Some(app) = app_ref.upgrade() {
                refresh(&app, &state);
            }
        });
    }
    let (state, app_ref) = (state.clone(), app.as_weak());
    ink.on_requested(move |kind, value| {
        let Some(app) = app_ref.upgrade() else { return };
        if kind.as_str() == "list-bullet" {
            parity_ui::toggle_list_style(
                &app,
                &state,
                loom_present_core::list_text::ListStyle::Bullet,
            );
            return;
        }
        if kind.as_str() == "list-numbered" {
            parity_ui::toggle_list_style(
                &app,
                &state,
                loom_present_core::list_text::ListStyle::Numbered,
            );
            return;
        }
        if let Some(words) = apply(&state, kind.as_str(), value) {
            refresh(&app, &state);
            set_status(&app, &words);
        }
    });
}
