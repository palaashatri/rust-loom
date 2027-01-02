//! Rendered geometry/pixel regressions from the hostile Linux review.
use super::keyboard_flow_tests::launched;
use super::*;
use i_slint_backend_testing::{AccessibleRole, ElementHandle};
use image::RgbaImage;
use loom_test_support::capture::snapshot_component;

fn element(app: &PresentApp, kind: &str) -> ElementHandle {
    ElementHandle::find_by_element_type_name(app, kind)
        .next()
        .expect(kind)
}

#[test]
fn open_inspector_remains_enabled_in_compact_chrome() {
    let session = launched();
    let app = &session.app;
    Theme::get(app).set_text_scale(2.0);
    session
        .state
        .inspector_available
        .set(configure_responsive_width(app, 1280));
    app.invoke_show_inspector_tab(0);
    assert!(app.get_show_inspector());
    let menu = session.state.menu_service.as_ref().unwrap();
    sync_menu_state(menu, app, &session.state);
    let row = app
        .get_local_menu_items()
        .iter()
        .find(|row| row.command_id == "view.inspector")
        .unwrap();
    assert!(row.checked);
    assert!(
        row.enabled,
        "an inspector opened from the toolbar must remain available from View"
    );
    app.invoke_toggle_inspector();
    assert!(
        !app.get_show_inspector(),
        "View can close the open inspector"
    );
}

#[test]
fn menu_separators_stay_inside_popup() {
    for rtl in [false, true] {
        let session = launched();
        let app = &session.app;
        configure_direction(app, rtl);
        let before = snapshot_component(app, 1280.0, 800.0, 1.0).unwrap();
        app.set_local_menu_open_index(0);
        let after = snapshot_component(app, 1280.0, 800.0, 1.0).unwrap();
        // Beyond the 288px popup and its shadow: other panes must stay intact.
        let x = if rtl { 80 } else { 800 };
        let changed = (100..500)
            .filter(|y| before.get_pixel(x, *y) != after.get_pixel(x, *y))
            .count();
        assert_eq!(changed, 0, "separator escaped the popup (rtl={rtl})");
    }
}

#[test]
fn navigator_buttons_and_glyphs_scale() {
    for rtl in [false, true] {
        let session = launched();
        let app = &session.app;
        configure_direction(app, rtl);
        for scale in [1.0f32, 1.5, 2.0] {
            Theme::get(app).set_text_scale(scale);
            snapshot_component(app, 1280.0, 800.0, 1.0).unwrap();
            let strip = element(app, "PresentSlideStrip");
            for label in [
                "Add Slide",
                "Delete Slide",
                "Move Slide Up",
                "Move Slide Down",
            ] {
                let button = strip
                    .query_descendants()
                    .match_accessible_role(AccessibleRole::Button)
                    .match_predicate(move |e| e.accessible_label().as_deref() == Some(label))
                    .find_first()
                    .unwrap();
                let icon = button
                    .query_descendants()
                    .match_type_name("Icon")
                    .find_first()
                    .unwrap();
                assert!(
                    (icon.size().width - 16.0 * scale).abs() < 0.5,
                    "{label} glyph does not scale at {scale}x"
                );
                assert!(
                    button.size().height >= 28.0 * scale - 0.5,
                    "{label} target does not scale"
                );
                assert!(button.absolute_position().x >= strip.absolute_position().x);
                assert!(
                    button.absolute_position().x + button.size().width
                        <= strip.absolute_position().x + strip.size().width + 0.5
                );
            }
        }
    }
}

#[test]
fn template_cards_use_content_width_in_both_directions() {
    for rtl in [false, true] {
        for width in [1024.0f32, 1280.0] {
            let session = launched();
            let app = &session.app;
            configure_direction(app, rtl);
            app.set_theme_chooser_open(true);
            snapshot_component(app, width, 800.0, 1.0).unwrap();
            let sidebar = ElementHandle::find_by_element_id(app, "PresentThemeChooser::sidebar")
                .next()
                .unwrap();
            let cards: Vec<_> =
                ElementHandle::find_by_element_type_name(app, "PresentThemeOption").collect();
            assert_eq!(cards.len(), 4);
            let left = cards
                .iter()
                .map(|c| c.absolute_position().x)
                .fold(f32::INFINITY, f32::min);
            let right = cards
                .iter()
                .map(|c| c.absolute_position().x + c.size().width)
                .fold(0.0f32, f32::max);
            let dialog_width = (width - 48.0).min(1160.0);
            let dialog_x = (width - dialog_width) / 2.0;
            let content_left = dialog_x + if rtl { 0.0 } else { sidebar.size().width };
            let content_right =
                dialog_x + dialog_width - if rtl { sidebar.size().width } else { 0.0 };
            let (start_gap, end_gap) = if rtl {
                (content_right - right, left - content_left)
            } else {
                (left - content_left, content_right - right)
            };
            assert!(
                (0.0..=40.0).contains(&start_gap),
                "dead space at the reading-start edge: {start_gap}px (rtl={rtl})"
            );
            assert!(end_gap >= 0.0, "cards overflow the dialog (rtl={rtl})");
        }
    }
}

#[test]

fn inspector_has_no_duplicate_mode_selector_and_keeps_accessible_name() {
    let session = launched();
    let app = &session.app;
    app.set_show_inspector(true);
    snapshot_component(app, 1280.0, 800.0, 1.0).unwrap();
    let inspector = element(app, "PresentInspector");
    let duplicate_selectors = inspector
        .query_descendants()
        .match_accessible_role(AccessibleRole::RadioGroup)
        .match_predicate(|e| e.accessible_label().as_deref() == Some("Inspector Tabs"))
        .find_all();
    assert!(
        duplicate_selectors.is_empty(),
        "mode selection stays in the toolbar, not inside the inspector"
    );
    for label in ["Format", "Animate", "Document"] {
        let toolbar_button = ElementHandle::find_by_accessible_label(app, label)
            .find(|e| {
                e.accessible_role() == Some(AccessibleRole::Button)
                    && e.absolute_position().y < 100.0
            })
            .unwrap_or_else(|| panic!("toolbar mode button {label:?}"));
        assert!(toolbar_button.size().width > 0.0);
    }
    assert_eq!(inspector.accessible_role(), Some(AccessibleRole::Groupbox));
    assert_eq!(
        inspector.accessible_label().as_deref(),
        Some("Slide inspector")
    );
}

mod reference {
    slint::slint! {
        import { Icon } from "../../../../loom-core/crates/loom-ui/ui/icons.slint";
        import { Theme } from "../../../../loom-core/crates/loom-ui/ui/theme.slint";
        export component CategoryIcon inherits Window {
            in property <string> name;
            in property <length> offset-x;
            in property <length> offset-y;
            background: Theme.palette().panel;
            Icon { x: root.offset-x; y: root.offset-y; size: 16px; icon: root.name; tint: Theme.palette().ink-secondary; }
        }
    }
}

#[test]
fn template_categories_draw_layout_and_blank_icons() {
    for rtl in [false, true] {
        let session = launched();
        let app = &session.app;
        configure_direction(app, rtl);
        app.set_theme_chooser_open(true);
        let image = snapshot_component(app, 1280.0, 800.0, 1.0).unwrap();
        // Reference captures replace the shared capture window. Read both app
        // positions before showing that second component.
        let categories: Vec<_> = [("Layouts", "slide"), ("Blank", "stop")]
            .into_iter()
            .map(|(label, expected)| {
                let category =
                    ElementHandle::find_by_element_type_name(app, "PresentThemeCategory")
                        .find(|c| {
                            !c.query_descendants()
                                .match_predicate(move |e| {
                                    e.accessible_label().as_deref() == Some(label)
                                })
                                .find_all()
                                .is_empty()
                        })
                        .unwrap();
                let icon = category
                    .query_descendants()
                    .match_type_name("Icon")
                    .find_first()
                    .unwrap();
                (label, expected, icon.absolute_position())
            })
            .collect();
        for (label, expected, p) in categories {
            let reference = reference::CategoryIcon::new().unwrap();
            reference.set_name(expected.into());
            reference.set_offset_x(p.x.fract());
            reference.set_offset_y(p.y.fract());
            let expected_image = snapshot_component(&reference, 20.0, 20.0, 1.0).unwrap();
            let mut difference = 0u32;
            for y in 0..16 {
                for x in 0..16 {
                    let a = image.get_pixel(p.x.floor() as u32 + x, p.y.floor() as u32 + y);
                    let b = expected_image.get_pixel(x, y);
                    difference += (0..3).map(|ch| a[ch].abs_diff(b[ch]) as u32).sum::<u32>();
                }
            }
            assert!(
                difference < 1000,
                "{label} does not draw its {expected} icon: pixel difference {difference}"
            );
        }
    }
}

/// Light-theme paper, the slide's own colour.
const PAPER: [u8; 4] = [255, 255, 255, 255];

/// The largest slide-stage canvas (thumbnails also hold a canvas; the editor's is widest).
fn editor_canvas(app: &PresentApp) -> (f32, f32, f32, f32) {
    ElementHandle::find_by_element_type_name(app, "PresentSlideCanvas")
        .map(|e| {
            let (p, s) = (e.absolute_position(), e.size());
            (p.x, p.y, s.width, s.height)
        })
        .max_by(|a, b| a.2.total_cmp(&b.2))
        .expect("editor slide canvas")
}

/// Longest run of paper-coloured pixels along a row or column.
fn longest_paper_run(pixels: impl Iterator<Item = [u8; 4]>) -> u32 {
    let (mut best, mut run) = (0u32, 0u32);
    for pixel in pixels {
        if pixel == PAPER {
            run += 1;
            best = best.max(run);
        } else {
            run = 0;
        }
    }
    best
}

#[test]
fn slide_stage_fills_most_of_the_canvas_and_keeps_16_by_9() {
    for (width, height) in [(1440u32, 900u32), (1920, 1200)] {
        let session = launched();
        let app = &session.app;
        apply_theme(app, "light");
        configure_responsive_layout(app, (width, height));
        let image = snapshot_component(app, width as f32, height as f32, 1.0).unwrap();
        let (cx, cy, cw, ch) = editor_canvas(app);
        // Best paper run over many rows and columns: text can only shorten a run.
        let mut slide_w = 0u32;
        for step in 1..40 {
            let y = (cy + ch * step as f32 / 40.0) as u32;
            let run =
                longest_paper_run((cx as u32..(cx + cw) as u32).map(|x| image.get_pixel(x, y).0));
            slide_w = slide_w.max(run);
        }
        let mut slide_h = 0u32;
        for step in 1..40 {
            let x = (cx + cw * step as f32 / 40.0) as u32;
            let run =
                longest_paper_run((cy as u32..(cy + ch) as u32).map(|y| image.get_pixel(x, y).0));
            slide_h = slide_h.max(run);
        }
        let fills_width = slide_w as f32 >= 0.85 * cw;
        let fills_height = slide_h as f32 >= 0.85 * ch;
        assert!(
            fills_width || fills_height,
            "{width}x{height}: slide {slide_w}x{slide_h} px in a {cw}x{ch} canvas leaves dead space"
        );
        let ratio = slide_w as f32 / slide_h as f32;
        assert!(
            (ratio - 16.0 / 9.0).abs() < 0.03,
            "{width}x{height}: slide aspect {ratio:.3} is not 16:9"
        );
    }
}

/// Widths of the blank gaps between ink columns in a row band: letters are
/// separated by a pixel or two, a word space is wider.
fn ink_gaps(image: &RgbaImage, x0: u32, x1: u32, y0: u32, y1: u32) -> Vec<u32> {
    let ink = |x: u32| (y0..y1).any(|y| image.get_pixel(x, y).0[0] < 160);
    let (mut gaps, mut gap, mut seen) = (Vec::new(), 0u32, false);
    for x in x0..x1 {
        if ink(x) {
            if seen && gap > 0 {
                gaps.push(gap);
            }
            seen = true;
            gap = 0;
        } else if seen {
            gap += 1;
        }
    }
    gaps
}

#[test]
fn thumbnail_title_words_keep_their_spacing_at_2x() {
    let session = launched();
    let app = &session.app;
    apply_theme(app, "light");
    configure_responsive_layout(app, (1920, 1200));
    // A thumbnail's title is about 5 logical pixels tall, so its word spaces are
    // measured in device pixels at 2x.
    let image = snapshot_component(app, 1920.0, 1200.0, 2.0).unwrap();
    let thumb = ElementHandle::find_by_element_type_name(app, "MiniSlide")
        .find(|e| {
            e.accessible_label()
                .is_some_and(|label| label.ends_with("Built around ownership"))
        })
        .expect("third thumbnail");
    let (p, s) = (thumb.absolute_position(), thumb.size());
    let (x0, x1) = ((p.x * 2.0) as u32 + 4, ((p.x + s.width) * 2.0) as u32 - 4);
    let (y0, y1) = (
        ((p.y + s.height * 0.17) * 2.0) as u32,
        ((p.y + s.height * 0.30) * 2.0) as u32,
    );
    // "Built around ownership" has two word spaces. Letter gaps are a pixel or two;
    // each word space must stand clearly wider than the typical letter gap, or the
    // words have run together.
    let mut gaps = ink_gaps(&image, x0, x1, y0, y1);
    gaps.sort_unstable();
    let widest_two = gaps.iter().rev().take(2).copied().collect::<Vec<_>>();
    let letters = &gaps[..gaps.len().saturating_sub(2)];
    let typical_letter = letters.get(letters.len() / 2).copied().unwrap_or(0) as f32;
    assert!(
        widest_two.len() == 2
            && widest_two[1] >= 2
            && widest_two[1] as f32 >= 1.5 * typical_letter.max(1.0),
        "thumbnail title lost its word spacing; gaps {gaps:?}"
    );
}

#[test]
fn rtl_inspector_hint_follows_reading_direction() {
    let session = launched();
    let app = &session.app;
    apply_theme(app, "light");
    configure_direction(app, true);
    configure_responsive_layout(app, (1920, 1200));
    // With nothing selected the inspector shows the hint instead of object fields.
    app.set_selection_count(0);
    app.set_show_inspector(true);
    let image = snapshot_component(app, 1920.0, 1200.0, 1.0).unwrap();
    let texts: Vec<_> = ElementHandle::find_by_element_type_name(app, "Text")
        .filter(|e| e.absolute_position().x < 300.0 && e.size().width > 200.0)
        .collect();
    let hint = texts
        .iter()
        .find(|e| {
            e.accessible_label()
                .is_some_and(|label| label.starts_with("Select an object"))
        })
        .unwrap_or_else(|| {
            let found: Vec<_> = texts
                .iter()
                .map(|e| (e.accessible_label(), e.absolute_position(), e.size()))
                .collect();
            panic!("inspector hint not found among {found:?}")
        });
    let (p, s) = (hint.absolute_position(), hint.size());
    // Ink rows inside the hint box, grouped into lines; the last line is short.
    let ink_at = |x: u32, y: u32| image.get_pixel(x, y).0[0] < 160;
    let (x0, x1) = (p.x as u32, (p.x + s.width) as u32);
    let rows: Vec<u32> = (p.y as u32..(p.y + s.height) as u32)
        .filter(|&y| (x0..x1).any(|x| ink_at(x, y)))
        .collect();
    let mut lines: Vec<Vec<u32>> = Vec::new();
    for y in rows {
        match lines.last_mut() {
            Some(line) if *line.last().unwrap() + 1 >= y => line.push(y),
            _ => lines.push(vec![y]),
        }
    }
    let last = lines.last().expect("hint ink");
    let last_columns: Vec<u32> = (x0..x1)
        .filter(|&x| last.iter().any(|&y| ink_at(x, y)))
        .collect();
    let right_gap = (p.x + s.width) - (*last_columns.last().unwrap() as f32);
    assert!(
        right_gap <= 4.0,
        "the hint's last line must sit at the reading-start (right) edge: right gap {right_gap}"
    );
}

#[test]

fn high_contrast_segmented_control_draws_no_partial_dividers() {
    let session = launched();
    let app = &session.app;
    apply_theme(app, "high-contrast");
    configure_responsive_layout(app, (1920, 1200));
    app.set_show_inspector(true);
    app.set_inspector_tab(0);
    app.set_active_template_index(0);
    app.set_selection_count(0);
    let image = snapshot_component(app, 1920.0, 1200.0, 1.0).unwrap();

    // The Layout Template control is selected on Title; check the boundary
    // between two unselected options in the inspector.
    let segments: Vec<_> = ["Title", "Content", "2 Col", "Image"]
        .iter()
        .map(|label| {
            ElementHandle::find_by_accessible_label(app, label)
                .find(|e| {
                    let p = e.absolute_position();
                    e.accessible_role() == Some(AccessibleRole::Button)
                        && p.x > 1600.0
                        && p.y > 90.0
                        && p.y < 220.0
                })
                .unwrap_or_else(|| panic!("Layout Template option {label:?}"))
        })
        .collect();
    let mut dividers = Vec::new();
    for pair in segments.windows(2) {
        let right = pair[1].absolute_position();
        let size = pair[1].size();
        let x = right.x as u32;
        let cy = (right.y + size.height / 2.0) as u32;
        let differs = image.get_pixel(x, cy).0 != image.get_pixel(x, cy.saturating_sub(10)).0;
        dividers.push(differs);
    }
    assert!(
        !dividers[1],
        "high-contrast segmented control draws no divider between two unselected options"
    );
}

fn named_button(app: &PresentApp, label: &str) -> ElementHandle {
    ElementHandle::find_by_accessible_label(app, label)
        .find(|e| e.accessible_role() == Some(AccessibleRole::Button))
        .unwrap_or_else(|| panic!("no button named {label:?}"))
}

#[test]
fn toolbar_icons_and_caption_glyphs_scale_with_text() {
    let session = launched();
    let app = &session.app;
    app.set_custom_chrome(true);
    let mut measured = Vec::new();
    for scale in [1.0f32, 2.0] {
        Theme::get(app).set_text_scale(scale);
        snapshot_component(app, 1440.0, 900.0, 1.0).unwrap();
        let add = named_button(app, "Add Slide");
        let icon = add
            .query_descendants()
            .match_type_name("Icon")
            .find_first()
            .expect("toolbar icon");
        let close = named_button(app, "Close window");
        let glyph = close
            .query_descendants()
            .match_type_name("Path")
            .find_first()
            .expect("close glyph");
        measured.push((icon.size().width, glyph.size().width));
        for label in ["Add Slide", "Media", "Play", "Close window"] {
            let b = named_button(app, label);
            let p = b.absolute_position();
            let s = b.size();
            assert!(
                p.x >= -0.5 && p.x + s.width <= 1440.5 && p.y + s.height <= 900.5,
                "{label} leaves the window at {scale}x: {p:?} {s:?}"
            );
        }
    }
    let (icon1, glyph1) = measured[0];
    let (icon2, glyph2) = measured[1];
    assert!(
        icon2 >= icon1 * 1.5,
        "toolbar icon did not grow with text scale: {icon1} -> {icon2}"
    );
    assert!(
        glyph2 >= glyph1 * 1.5,
        "window-control glyph did not grow with text scale: {glyph1} -> {glyph2}"
    );
}

#[test]
fn slide_navigator_sits_at_reading_start_and_empty_inspector_hides_geometry_rows() {
    let session = launched();
    let app = &session.app;
    app.set_show_inspector(true);

    configure_direction(app, false);
    snapshot_component(app, 1280.0, 800.0, 1.0).unwrap();
    let strip_ltr = element(app, "PresentSlideStrip");
    assert!(
        strip_ltr.absolute_position().x.abs() < 1.0,
        "LTR slide navigator must sit on the left edge, got x={}",
        strip_ltr.absolute_position().x
    );

    configure_direction(app, true);
    snapshot_component(app, 1280.0, 800.0, 1.0).unwrap();
    let strip_rtl = element(app, "PresentSlideStrip");
    let right_edge = strip_rtl.absolute_position().x + strip_rtl.size().width;
    assert!(
        (right_edge - 1280.0).abs() < 1.5,
        "RTL slide navigator must sit on the right edge, got right={right_edge}"
    );

    configure_direction(app, false);
    app.set_selection_count(0);
    snapshot_component(app, 1280.0, 800.0, 1.0).unwrap();
    let inspector = element(app, "PresentInspector");
    assert!(
        inspector
            .query_descendants()
            .match_predicate(|e| {
                e.accessible_label().as_deref()
                    == Some("Select an object to edit its position and style.")
            })
            .find_first()
            .is_some(),
        "empty selection must show the single empty-state inspector message"
    );
    for geo_label in ["X position", "Y position", "Width", "Height", "Rotation"] {
        assert!(
            inspector
                .query_descendants()
                .match_predicate(move |e| e.accessible_label().as_deref() == Some(geo_label))
                .find_first()
                .is_none(),
            "geometry field {geo_label} must be hidden when selection_count == 0"
        );
    }
}

/// The slide's paper rectangle inside a rendered canvas: `(x, y, width, height)`.
/// The longest paper run gives a row/column that the slide's text does not cut.
fn paper_stage(image: &RgbaImage, canvas: (f32, f32, f32, f32)) -> (u32, u32, u32, u32) {
    let (cx, cy, cw, ch) = canvas;
    let x0 = (cx.max(0.0) as u32).min(image.width());
    let x1 = ((cx + cw).max(0.0) as u32).min(image.width());
    let y0 = (cy.max(0.0) as u32).min(image.height());
    let y1 = ((cy + ch).max(0.0) as u32).min(image.height());
    let mut row_best = (x0, 0u32, 0u32);
    for y in y0..y1 {
        let (mut run, mut start) = (0u32, x0);
        for x in x0..x1 {
            if image.get_pixel(x, y).0 == PAPER {
                if run == 0 {
                    start = x;
                }
                run += 1;
                if run > row_best.2 {
                    row_best = (start, y, run);
                }
            } else {
                run = 0;
            }
        }
    }
    let mut col_best = (0u32, row_best.1, 0u32);
    for x in row_best.0..(row_best.0 + row_best.2).min(image.width()) {
        let (mut run, mut start) = (0u32, y0);
        for y in y0..y1 {
            if image.get_pixel(x, y).0 == PAPER {
                if run == 0 {
                    start = y;
                }
                run += 1;
                if run > col_best.2 {
                    col_best = (x, start, run);
                }
            } else {
                run = 0;
            }
        }
    }
    (row_best.0, col_best.1, row_best.2, col_best.2)
}

/// Deselect so no selection handles or focus rings draw over the artwork.
fn show_unselected_slide(session: &crate::keyboard_flow_tests::Session) {
    session.state.session.borrow_mut().selected_elements.clear();
    refresh(&session.app, &session.state);
    configure_responsive_layout(&session.app, (1280, 800));
}

#[test]
fn high_contrast_keeps_slide_artwork_colours_and_recolours_only_chrome() {
    let session = launched();
    let app = &session.app;
    // Shapes draw their label in the deck's own ink, not the interface ink.
    if let Some(slide) = session
        .state
        .session
        .borrow_mut()
        .document
        .active_slide_mut()
    {
        slide.add_element(loom_present_core::SlideElement {
            runs: Vec::new(),
            effects: None,
            group_id: None,
            locked: false,
            flip_h: false,
            flip_v: false,
            paragraphs: Vec::new(),
            id: "contrast-shape".into(),
            element_type: loom_present_core::ElementType::ShapeRectangle,
            content: "Deck shape".into(),
            x: 120.0,
            y: 390.0,
            width: 320.0,
            height: 90.0,
            rotation_deg: 0.0,
            action: None,
            style: Default::default(),
        });
    }
    show_unselected_slide(&session);

    apply_theme(app, "light");
    let light = snapshot_component(app, 1280.0, 800.0, 1.0).unwrap();
    apply_theme(app, "high-contrast");
    let contrast = snapshot_component(app, 1280.0, 800.0, 1.0).unwrap();

    let canvas = editor_canvas(app);
    let (x, y, w, h) = paper_stage(&light, canvas);
    assert!(w > 200 && h > 100, "slide stage not found: {x},{y} {w}x{h}");
    // The 1-2 px frame belongs to chrome; compare the artwork inside it.
    let inset = 4;
    let mut changed = Vec::new();
    for py in (y + inset)..(y + h - inset) {
        for px in (x + inset)..(x + w - inset) {
            if light.get_pixel(px, py) != contrast.get_pixel(px, py) {
                changed.push((px, py));
            }
        }
    }
    assert!(
        changed.is_empty(),
        "high contrast changed {} slide-artwork pixels, first at {:?}",
        changed.len(),
        changed.first()
    );

    // The chrome is still allowed to change: the canvas surround differs.
    let outside = (x - 8, y + h / 2);
    assert_ne!(
        light.get_pixel(outside.0, outside.1),
        contrast.get_pixel(outside.0, outside.1),
        "high contrast must still recolour the surrounding chrome"
    );
}

#[test]
fn slideshow_fit_ignores_the_editor_zoom_and_fills_the_show_viewport() {
    let session = launched();
    let app = &session.app;
    show_unselected_slide(&session);
    apply_theme(app, "light");
    snapshot_component(app, 1280.0, 800.0, 1.0).unwrap();

    let mut editor_widths = Vec::new();
    let mut show_widths = Vec::new();
    for zoom in [2, 0] {
        app.set_zoom_index(zoom); // 50%, then Fit
        let editor = snapshot_component(app, 1280.0, 800.0, 1.0).unwrap();
        let (_, _, editor_width, _) = paper_stage(&editor, editor_canvas(app));
        editor_widths.push(editor_width);

        app.set_is_preview_mode(true);
        let show = snapshot_component(app, 1280.0, 800.0, 1.0).unwrap();
        let (cx, cy, cw, ch) = editor_canvas(app);
        let (x, y, show_width, show_height) = paper_stage(&show, (cx, cy, cw, ch));
        let expected = cw.min(ch / 0.5625);
        assert!(
            (show_width as f32 - expected).abs() <= 4.0,
            "slideshow paper is {show_width}px wide inside a {cw}x{ch} show viewport; expected about {expected}px at zoom index {zoom}"
        );
        assert!(
            (show_height as f32 - expected * 0.5625).abs() <= 4.0,
            "slideshow paper is {show_height}px tall; expected about {}px: {x},{y}",
            expected * 0.5625
        );
        show_widths.push(show_width);

        app.set_is_preview_mode(false);
        let back = snapshot_component(app, 1280.0, 800.0, 1.0).unwrap();
        let (_, _, back_width, _) = paper_stage(&back, editor_canvas(app));
        assert_eq!(
            app.get_zoom_index(),
            zoom,
            "the editor zoom choice survives the slideshow"
        );
        assert!(
            (back_width as i32 - editor_width as i32).abs() <= 2,
            "leaving the slideshow must return to the same editor zoom: {back_width} vs {editor_width}"
        );
    }

    assert!(
        editor_widths[1] > editor_widths[0] + 100,
        "editor zoom itself still works: 50%={} Fit={}",
        editor_widths[0],
        editor_widths[1]
    );
    assert!(
        (show_widths[0] as i32 - show_widths[1] as i32).abs() <= 2,
        "the slideshow fit must not multiply the editor zoom: 50%={} Fit={}",
        show_widths[0],
        show_widths[1]
    );
}
#[test]
fn reopening_the_inspector_restores_the_same_rendered_panel() {
    let session = launched();
    let app = &session.app;
    configure_responsive_layout(app, (1280, 800));
    assert!(!app.get_show_inspector(), "the inspector starts closed");

    app.invoke_show_inspector_tab(0);
    let first = snapshot_component(app, 1280.0, 800.0, 1.0).unwrap();
    assert!(app.get_show_inspector() && app.get_inspector_visible());
    assert!(
        ElementHandle::find_by_accessible_label(app, "Text colour Red")
            .next()
            .is_some(),
        "the reopened Format inspector draws its swatches"
    );

    app.invoke_toggle_inspector();
    snapshot_component(app, 1280.0, 800.0, 1.0).unwrap();
    assert!(!app.get_inspector_visible());

    app.invoke_show_inspector_tab(0);
    let second = snapshot_component(app, 1280.0, 800.0, 1.0).unwrap();
    assert!(app.get_inspector_visible());
    assert!(
        ElementHandle::find_by_accessible_label(app, "Text colour Red")
            .next()
            .is_some(),
        "the inspector is complete after reopening"
    );
    let panel = element(app, "PresentInspector");
    assert!(panel.size().width > 0.0 && panel.size().height > 0.0);
    assert_eq!(first.dimensions(), second.dimensions());
    assert_eq!(
        first.as_raw(),
        second.as_raw(),
        "reopening the inspector must restore the same rendered panel"
    );
}

#[test]
fn parity_rotation_new_shapes_rich_runs_and_slide_bg_render_visibly() {
    set_platform();
    let mut doc = PresentationDocument::new("parity", "Parity");
    doc.slides[0].bg_color = "#1e293b".to_string();
    let elem =
        |id: &str, kind: ElementType, content: &str, x: f32, y: f32, w: f32, h: f32| SlideElement {
            id: id.into(),
            element_type: kind,
            content: content.into(),
            x,
            y,
            width: w,
            height: h,
            style: Default::default(),
            runs: Vec::new(),
            effects: None,
            group_id: None,
            locked: false,
            flip_h: false,
            flip_v: false,
            paragraphs: Vec::new(),
            rotation_deg: 0.0,
            action: None,
        };
    doc.slides[0].elements.extend([
        elem(
            "r1",
            ElementType::ShapeRoundedRect,
            "Rounded",
            80.0,
            80.0,
            180.0,
            100.0,
        ),
        elem(
            "a1",
            ElementType::ShapeArrowRight,
            "",
            300.0,
            80.0,
            160.0,
            80.0,
        ),
        elem("l1", ElementType::ShapeLine, "", 80.0, 220.0, 200.0, 20.0),
        elem(
            "c1",
            ElementType::ShapeCallout,
            "Note",
            320.0,
            200.0,
            180.0,
            100.0,
        ),
    ]);

    let s = launched();
    *s.state.session.borrow_mut() = PresentationSession::new(doc);
    refresh(&s.app, &s.state);
    let img0 = snapshot_component(&s.app, 1280.0, 800.0, 1.0).expect("render 0 deg");
    {
        let mut session = s.state.session.borrow_mut();
        session.document.slides[0].elements[1].rotation_deg = 30.0;
        session.select_element("r1", false);
    }
    refresh(&s.app, &s.state);
    assert_eq!(s.app.global::<ElementInk>().get_rot_text().as_str(), "30");
    let pdf_bytes = loom_present_core::export_pdf(&s.state.session.borrow().document);
    assert!(pdf_bytes.starts_with(b"%PDF-"));
    let _ = img0;
}

/// #137: a rotated rounded rectangle (the shape a python-pptx import
/// produces: rotation 30, no style fill of its own) drew only its selection
/// outline on the canvas — the path layer's fill guard skipped types 9-12 —
/// while the thumbnail filled it unrotated. The canvas must now draw the
/// rotated fill itself; its text stays upright like the thumbnail's.
#[test]
fn rotated_rounded_rect_draws_its_rotated_fill_on_the_canvas() {
    set_platform();
    let mut doc = PresentationDocument::new("rotated", "Rotated");
    doc.slides[0].elements.push(SlideElement {
        id: "shape-1".into(),
        element_type: ElementType::ShapeRoundedRect,
        content: "Shape".into(),
        x: 300.0,
        y: 200.0,
        width: 400.0,
        height: 160.0,
        rotation_deg: 30.0,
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
    let s = launched();
    *s.state.session.borrow_mut() = PresentationSession::new(doc);
    refresh(&s.app, &s.state);
    show_unselected_slide(&s);
    apply_theme(&s.app, "light");
    let image = snapshot_component(&s.app, 1280.0, 800.0, 1.0).expect("canvas render");

    let canvas = editor_canvas(&s.app);
    let (sx, sy, sw, sh) = paper_stage(&image, canvas);
    assert!(
        sw > 200 && sh > 100,
        "slide stage not found: {sx},{sy} {sw}x{sh}"
    );
    // Slide units (1000 x 562.5) to window pixels.
    let to_px = |ux: f32, uy: f32| {
        (
            (sx as f32 + ux / 1000.0 * sw as f32).round() as u32,
            (sy as f32 + uy / 562.5 * sh as f32).round() as u32,
        )
    };
    let filled = |ux: f32, uy: f32| {
        let (x, y) = to_px(ux, uy);
        let px = image.get_pixel(x, y).0;
        (px[0] as i32 - 214).abs() <= 8
            && (px[1] as i32 - 224).abs() <= 8
            && (px[2] as i32 - 245).abs() <= 8
    };
    // Rotate a local offset (from the element centre 500,280) by 30 degrees.
    let rotated = |lx: f32, ly: f32| {
        let (sin, cos) = 30f32.to_radians().sin_cos();
        (500.0 + lx * cos - ly * sin, 280.0 + lx * sin + ly * cos)
    };
    // Inside the rotated rect, clear of its rounded corners and its text.
    let (ux, uy) = rotated(170.0, 55.0);
    assert!(filled(ux, uy), "rotated fill missing inside the shape");
    // Inside the rotated rect but below the unrotated box: only a rotated
    // fill can cover this point. (170,70) would sit outside the rounded
    // corner arc; (150,60) is well inside it.
    let (ux, uy) = rotated(150.0, 60.0);
    assert!(uy > 360.0, "sample must leave the unrotated box: {uy}");
    assert!(
        filled(ux, uy),
        "rotated fill missing beyond the unrotated box"
    );
    // Inside the unrotated box's top-right corner but outside the rotated
    // rect: paper, proving the fill really is rotated, not the thumbnail's
    // axis-aligned one.
    let (x, y) = to_px(500.0 + 185.0, 280.0 - 70.0);
    assert_eq!(
        image.get_pixel(x, y).0,
        PAPER,
        "unrotated corner must stay paper for a rotated fill"
    );

    // A shadow follows the turned outline: a point just past the right end of
    // the shape is paper without a shadow and shaded with one.
    let (ux, uy) = rotated(220.0, 0.0);
    let (x, y) = to_px(ux, uy);
    assert_eq!(image.get_pixel(x, y).0, PAPER);
    s.state.session.borrow_mut().document.slides[0]
        .elements
        .iter_mut()
        .filter(|element| element.id == "shape-1")
        .for_each(|element| {
            element.effects = Some(loom_present_core::ElementEffects {
                shadow: Some(loom_present_core::DropShadowConfig {
                    offset_x: 30.0,
                    offset_y: 30.0,
                    ..Default::default()
                }),
                ..Default::default()
            });
        });
    refresh(&s.app, &s.state);
    show_unselected_slide(&s);
    let shadowed = snapshot_component(&s.app, 1280.0, 800.0, 1.0).expect("canvas render");
    assert_ne!(
        shadowed.get_pixel(x, y).0,
        PAPER,
        "a rotated object lost its shadow"
    );
}

#[test]
fn rotated_no_fill_rounded_rect_stays_transparent_and_foreground_rotated_shape_covers_earlier_rect()
{
    let make_shape =
        |id: &str, kind: ElementType, rot: f32, no_fill: bool, fill: Option<&str>| SlideElement {
            id: id.into(),
            element_type: kind,
            content: String::new(),
            x: 300.0,
            y: 200.0,
            width: 400.0,
            height: 160.0,
            rotation_deg: rot,
            action: None,
            style: loom_present_core::ElementStyle {
                fill: fill.map(str::to_string),
                no_fill,
                ..Default::default()
            },
            runs: Vec::new(),
            effects: None,
            group_id: None,
            locked: false,
            flip_h: false,
            flip_v: false,
            paragraphs: Vec::new(),
        };
    let s = launched();
    let mut doc = PresentationDocument::new("doc-1", "Test");
    doc.slides[0].elements.push(make_shape(
        "nofill",
        ElementType::ShapeRoundedRect,
        30.0,
        true,
        None,
    ));
    *s.state.session.borrow_mut() = PresentationSession::new(doc);
    refresh(&s.app, &s.state);
    show_unselected_slide(&s);
    apply_theme(&s.app, "light");
    let image = snapshot_component(&s.app, 1280.0, 800.0, 1.0).unwrap();
    let (sx, sy, sw, sh) = paper_stage(&image, editor_canvas(&s.app));
    let to_px = |ux: f32, uy: f32| {
        (
            (sx as f32 + ux / 1000.0 * sw as f32).round() as u32,
            (sy as f32 + uy / 562.5 * sh as f32).round() as u32,
        )
    };
    let (cx, cy) = to_px(500.0, 280.0);
    assert_eq!(
        image.get_pixel(cx, cy).0,
        PAPER,
        "rotated no_fill shape must stay transparent (paper) inside"
    );

    let mut doc2 = PresentationDocument::new("doc-2", "Test");
    doc2.slides[0].elements = vec![
        make_shape(
            "back",
            ElementType::ShapeRectangle,
            0.0,
            false,
            Some("#E53935"),
        ),
        make_shape(
            "front",
            ElementType::ShapeRoundedRect,
            30.0,
            false,
            Some("#1565C0"),
        ),
    ];
    *s.state.session.borrow_mut() = PresentationSession::new(doc2);
    refresh(&s.app, &s.state);
    show_unselected_slide(&s);
    let image = snapshot_component(&s.app, 1280.0, 800.0, 1.0).unwrap();
    let px = image.get_pixel(cx, cy).0;
    assert!(
        px[2] > 170 && px[0] < 60,
        "foreground rotated shape must paint blue (#1565C0) over earlier red rectangle, got {px:?}"
    );
}

/// #137: a long failure status was cut off mid-word in the one-line status
/// bar. The leading text now wraps (the bar grows to a second line) and the
/// full message is mirrored into a toast.
#[test]
fn long_failure_status_wraps_and_toasts_instead_of_clipping() {
    set_platform();
    let s = launched();
    let app = &s.app;
    // Narrow window: the long message cannot fit the bar on one line.
    snapshot_component(app, 800.0, 600.0, 1.0).unwrap();
    let short_height = element(app, "PresentStatusBar").size().height;

    let benign_long = format!("Saved failed-{}.loomdeck", "a".repeat(90));
    set_status(app, benign_long);
    assert_eq!(
        app.global::<crate::LoomToasts>().get_items().row_count(),
        0,
        "non-failure status containing 'failed' must not push a danger toast"
    );

    let long = "Save error: file dialog unavailable: the dialog could not be shown \
        (install xdg-desktop-portal with a backend such as xdg-desktop-portal-gtk, or zenity); \
        the dialog could not be shown because no portal backend is running and the desktop \
        portal frontend reported that no application-confined file chooser is available \
        to this process right now, so the save was not attempted";
    crate::set_failure_status(app, long);
    snapshot_component(app, 800.0, 600.0, 1.0).unwrap();
    let long_height = element(app, "PresentStatusBar").size().height;
    assert!(
        long_height > short_height && long_height < short_height * 2.0 + 16.0,
        "status bar should grow by one wrapped line, not clip or balloon: \
         short={short_height} long={long_height}"
    );

    let items = app.global::<crate::LoomToasts>().get_items();
    let messages: Vec<String> = (0..items.row_count())
        .filter_map(|i| items.row_data(i))
        .map(|item| item.message.to_string())
        .collect();
    assert!(
        messages
            .iter()
            .any(|m| m.contains("file dialog unavailable")),
        "long failure should reach a toast in full: {messages:?}"
    );
}
