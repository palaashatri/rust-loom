//! Dialogs, menus, the find bar, the command palette and the inspector at
//! 1.0/1.5/2.0 text scale: every control must stay inside the window and no two
//! controls may partly overlap. Each surface is opened by setting real state.
use super::*;
use i_slint_backend_testing::{AccessibleRole, ElementHandle};

pub(super) type Rect = (String, f32, f32, f32, f32);

const ROLES: [AccessibleRole; 7] = [
    AccessibleRole::Button,
    AccessibleRole::Checkbox,
    AccessibleRole::Combobox,
    AccessibleRole::Tab,
    AccessibleRole::TextInput,
    AccessibleRole::Switch,
    AccessibleRole::ListItem,
];

pub(super) fn rects(app: &WriterApp) -> Vec<Rect> {
    let roots: Vec<_> = [
        "Rectangle",
        "WriterApp",
        "Window",
        "VerticalLayout",
        "FocusScope",
    ]
    .iter()
    .flat_map(|name| ElementHandle::find_by_element_type_name(app, name).collect::<Vec<_>>())
    .collect();
    let mut clipped_in_flickable: Vec<(String, f32, f32, f32, f32)> = Vec::new();
    for f in ElementHandle::find_by_element_type_name(app, "Flickable") {
        let (fp, fs) = (f.absolute_position(), f.size());
        if fs.width <= 0.5 || fs.height <= 0.5 {
            continue;
        }
        for role in ROLES {
            for desc in f.query_descendants().match_accessible_role(role).find_all() {
                let (dp, ds) = (desc.absolute_position(), desc.size());
                let ny = dp.y.max(fp.y);
                let nb = (dp.y + ds.height).min(fp.y + fs.height);
                let nh = (nb - ny).max(0.0);
                clipped_in_flickable.push((
                    desc.accessible_label().unwrap_or_default().to_string(),
                    dp.x,
                    dp.y,
                    ny,
                    nh,
                ));
            }
        }
    }
    let mut out: Vec<Rect> = Vec::new();
    for role in ROLES {
        for element in roots.iter().flat_map(|root| {
            root.query_descendants()
                .match_accessible_role(role)
                .find_all()
        }) {
            let (p, s) = (element.absolute_position(), element.size());
            if s.width > 0.5 && s.height > 0.5 {
                let label = element.accessible_label().unwrap_or_default().to_string();
                let (y, h) = if let Some((_, _, _, ny, nh)) =
                    clipped_in_flickable.iter().find(|(l, ox, oy, _, _)| {
                        *l == label && (*ox - p.x).abs() < 0.5 && (*oy - p.y).abs() < 0.5
                    }) {
                    if *nh <= 0.5 {
                        continue;
                    }
                    (*ny, *nh)
                } else {
                    (p.y, s.height)
                };
                let item = (label, p.x, y, s.width, h);
                // The page is a scrolling surface and may extend past the window.
                if item.0.starts_with("Document body") {
                    continue;
                }
                if !out.iter().any(|o| {
                    o.0 == item.0 && (o.1 - item.1).abs() < 0.5 && (o.2 - item.2).abs() < 0.5
                }) {
                    out.push(item);
                }
            }
        }
    }
    out
}

fn overlap(a: &Rect, b: &Rect) -> bool {
    let ox = (a.1 + a.3).min(b.1 + b.3) - a.1.max(b.1);
    let oy = (a.2 + a.4).min(b.2 + b.4) - a.2.max(b.2);
    let inside = |p: &Rect, q: &Rect| {
        p.1 <= q.1 + 1.0
            && p.2 <= q.2 + 1.0
            && p.1 + p.3 >= q.1 + q.3 - 1.0
            && p.2 + p.4 >= q.2 + q.4 - 1.0
    };
    ox > 1.0 && oy > 1.0 && !inside(a, b) && !inside(b, a)
}

fn assert_clean(items: &[Rect], background: &[Rect], width: f32, height: f32, what: &str) {
    // The template chooser is a scrolling list: cards below the fold are reached
    // by scrolling, so only their horizontal extent is checked.
    let scrolls = what.starts_with("templates");
    for (label, x, y, w, h) in items {
        assert!(
            *x >= -1.0 && *y >= -1.0 && x + w <= width + 1.0 && (scrolls || y + h <= height + 1.0),
            "{what}: {label:?} leaves the {width}x{height} window: ({x}, {y}, {w}, {h})"
        );
    }
    if scrolls {
        return;
    }
    for (i, a) in items.iter().enumerate() {
        for b in items.iter().skip(i + 1) {
            let behind = |r: &Rect| background.contains(r);
            if !background.is_empty() && (behind(a) || behind(b)) {
                continue;
            }
            assert!(!overlap(a, b), "{what}: {a:?} and {b:?} overlap");
        }
    }
}

pub(super) fn editor(width: f32, height: f32, scale: f32) -> WriterApp {
    set_platform();
    let app = WriterApp::new().expect("create app");
    templates::install_catalog(&app);
    app.window()
        .set_size(PhysicalSize::new(width as u32, height as u32));
    apply_theme(&app, "light");
    apply_shortcut_labels(&app);
    Theme::get(&app).set_text_scale(scale);
    apply_layout_breakpoints(&app, width as u32);
    app
}

pub(super) fn open_surface(app: &WriterApp, surface: &str) {
    match surface {
        "save-changes" => {
            app.set_save_changes_document("Quarterly report".into());
            app.set_save_changes_open(true);
        }
        "save-changes-closing" => {
            app.set_save_changes_document("Quarterly report".into());
            app.set_save_changes_closing(true);
            app.set_save_changes_open(true);
        }
        "picture-description" => {
            let dialog = app.global::<crate::PictureAlt>();
            dialog.set_value("A red square photographed at the harbour".into());
            dialog.set_open(true);
        }
        "templates" => app.set_template_chooser_open(true),
        "palette" => {
            let item = |label: &str, shortcut: &str| LoomCommandPaletteItem {
                id: label.into(),
                label: label.into(),
                shortcut: shortcut.into(),
                enabled: true,
            };
            app.set_palette_commands(slint::ModelRc::new(VecModel::from(vec![
                item("Insert Table", ""),
                item("Export as PDF", "Ctrl+Shift+E"),
                item("Find and Replace", "Ctrl+H"),
            ])));
            app.set_palette_open(true);
        }
        "find" => {
            let find = app.global::<FindBar>();
            find.set_open(true);
            find.set_query("pricing".into());
            find.set_status("2 of 14".into());
        }
        "find-replace" => {
            let find = app.global::<FindBar>();
            find.set_open(true);
            find.set_show_replace(true);
            find.set_query("pricing".into());
            find.set_replacement("cost".into());
            find.set_status("14 replaced".into());
        }
        "inspector" => app.set_show_inspector(true),
        "inspector-document" => {
            app.set_show_inspector(true);
            app.set_inspector_tab(1);
            app.set_comment_entries(slint::ModelRc::new(VecModel::from(vec![
                WriterCommentEntry {
                    id: "c1".into(),
                    author: "Palaash".into(),
                    body: "Check the pricing figures against the latest quote.".into(),
                    resolved: false,
                    orphaned: false,
                },
            ])));
        }
        "navigator" => app.set_show_navigator(true),
        "menu-1" | "menu-2" | "menu-3" | "menu-4" | "menu-5" | "menu-6" | "menu-7" => {
            app.set_toolbar_menu(surface[5..].parse().expect("menu kind"));
        }
        "overflow" => app.set_toolbar_overflow_open(true),
        _ => {}
    }
}

#[test]
fn dialogs_menus_find_bar_and_palette_fit_at_every_text_scale() {
    for surface in [
        "none",
        "save-changes",
        "save-changes-closing",
        "picture-description",
        "templates",
        "palette",
        "find",
        "find-replace",
        "inspector",
        "inspector-document",
        "navigator",
        "menu-1",
        "menu-2",
        "menu-3",
        "menu-4",
        "menu-5",
        "menu-6",
        "menu-7",
        "overflow",
    ] {
        for (width, height) in [(1024.0f32, 720.0f32), (1280.0, 800.0)] {
            for scale in [1.0f32, 1.5, 2.0] {
                let app = editor(width, height, scale);
                open_surface(&app, surface);
                let image = snapshot_component(&app, width, height, 1.0).expect("render");
                if let Ok(dir) = std::env::var("LOOM_SCALE_DUMP") {
                    let _ = image.save(format!("{dir}/writer-{surface}-{width}-{scale}.png"));
                }
                let items = rects(&app);
                let docked = [
                    "none",
                    "inspector",
                    "inspector-document",
                    "navigator",
                    "find",
                    "find-replace",
                ]
                .contains(&surface);
                let background = if docked {
                    Vec::new()
                } else {
                    let plain = editor(width, height, scale);
                    let _ = snapshot_component(&plain, width, height, 1.0).expect("render");
                    rects(&plain)
                };
                assert!(
                    docked || items.len() > background.len() || surface == "overflow",
                    "{surface} at {scale}x shows no controls of its own"
                );
                assert_clean(
                    &items,
                    &background,
                    width,
                    height,
                    &format!("{surface} at {scale}x"),
                );
            }
        }
    }
}

#[test]
fn toolbar_captions_scale_and_the_row_grows_to_hold_them() {
    let mut previous = 0.0f32;
    for scale in [1.0f32, 1.5, 2.0] {
        let app = editor(1440.0, 900.0, scale);
        let _ = snapshot_component(&app, 1440.0, 900.0, 1.0).expect("render");
        let item = rects(&app)
            .iter()
            .filter(|i| i.2 < 80.0 && i.4 > 40.0)
            .map(|i| i.4)
            .fold(0.0f32, f32::max);
        // icon 18 + gap 2 + padding 8 + one caption line (about 1.2 em at 10 px * scale)
        let needed = 28.0 + 12.0 * scale;
        assert!(
            item + 0.5 >= needed,
            "caption clipped at {scale}x: item {item} < {needed}"
        );
        assert!(
            item > previous,
            "toolbar row must grow with the caption at {scale}x"
        );
        previous = item;
    }
}

/// The element with `label` that is furthest right, as (label, x, y, w, h).
fn rightmost(items: &[Rect], label: &str) -> Rect {
    items
        .iter()
        .filter(|item| item.0 == label)
        .max_by(|a, b| a.1.total_cmp(&b.1))
        .cloned()
        .unwrap_or_else(|| panic!("no element labelled {label:?} in {items:?}"))
}

#[test]
fn lists_control_is_reachable_by_scrolling_at_double_text_at_1024() {
    let (width, height) = (1024.0f32, 720.0f32);
    let app = editor(width, height, 2.0);
    open_surface(&app, "inspector");
    app.set_inspector_tab(0);
    let _ = snapshot_component(&app, width, height, 1.0).expect("render");

    assert!(
        ElementHandle::find_by_accessible_label(&app, "None")
            .next()
            .is_none(),
        "the Lists control starts below the compact inspector viewport at double text size"
    );
    let inspector = ElementHandle::find_by_element_type_name(&app, "WriterInspector")
        .find(|element| element.size().width > 0.0)
        .expect("the compact inspector drawer is open");
    let scroll = inspector
        .query_descendants()
        .match_inherits("Flickable")
        .find_all()
        .into_iter()
        .next()
        .expect("the inspector content is scrollable");
    let inspector_position = inspector.absolute_position();
    let inspector_size = inspector.size();
    let scroll_position = scroll.absolute_position();
    let scroll_size = scroll.size();
    assert!(
        scroll_position.x >= inspector_position.x
            && scroll_position.y >= inspector_position.y
            && scroll_position.x + scroll_size.width
                <= inspector_position.x + inspector_size.width
            && scroll_position.y + scroll_size.height
                <= inspector_position.y + inspector_size.height,
        "the inspector Flickable {scroll_position:?} {scroll_size:?} must sit inside the inspector {inspector_position:?} {inspector_size:?}"
    );

    let mut lists_became_visible = false;
    for _ in 0..8 {
        scroll.scroll(0.0, -120.0);
        lists_became_visible |= ElementHandle::find_by_accessible_label(&app, "None")
            .next()
            .is_some();
    }
    let _ = snapshot_component(&app, width, height, 1.0).expect("render scrolled inspector");
    assert!(
        lists_became_visible
            || ElementHandle::find_by_accessible_label(&app, "None")
                .next()
                .is_some(),
        "wheel scrolling must reveal the Lists control"
    );

    let items = rects(&app);
    let status_top = ElementHandle::find_by_element_type_name(&app, "WriterStatusBar")
        .next()
        .expect("the status bar is in the element tree")
        .absolute_position()
        .y;
    for label in ["None", "Bulleted", "Numbered"] {
        let segment = rightmost(&items, label);
        assert!(
            segment.2 >= 0.0 && segment.2 + segment.4 <= status_top,
            "the Lists control {label} {segment:?} must end above the status bar at {status_top}"
        );
        if let Some(cover) = items
            .iter()
            .find(|other| other.0 != label && overlap(&segment, other))
        {
            panic!("the Lists control {label} {segment:?} is covered by {cover:?}");
        }
    }
}

#[test]
fn inspector_icon_buttons_and_font_stepper_grow_with_text_and_stay_inside_the_window() {
    let (width, height) = (1280.0f32, 800.0f32);
    let mut bold_widths = Vec::new();
    for scale in [1.0f32, 2.0] {
        let app = editor(width, height, scale);
        open_surface(&app, "inspector");
        let _ = snapshot_component(&app, width, height, 1.0).expect("render");
        let items = rects(&app);
        bold_widths.push(rightmost(&items, "Bold").3);
        for label in [
            "Bold",
            "Italic",
            "Underline",
            "Strikethrough",
            "Outdent",
            "Indent",
            "Smaller",
            "Larger",
        ] {
            let (_, x, _, w, _) = rightmost(&items, label);
            assert!(
                x >= 0.0 && x + w <= width - 16.0,
                "{label} at {scale}x ends at {} inside a {width} px window",
                x + w
            );
        }
    }
    assert!(
        bold_widths[1] > bold_widths[0] + 8.0,
        "the B/I/U/S buttons grow with text scale: {bold_widths:?}"
    );
}

/// Issue #167: the Font size stepper reads field, then minus, then plus, the same
/// order as the Sheets inspector, at both text scales.
#[test]
fn font_size_stepper_reads_field_then_minus_then_plus() {
    let (width, height) = (1280.0f32, 800.0f32);
    for scale in [1.0f32, 2.0] {
        let app = editor(width, height, scale);
        open_surface(&app, "inspector");
        let _ = snapshot_component(&app, width, height, 1.0).expect("render");
        let items = rects(&app);
        let field_x = rightmost(&items, "Font size").1;
        let minus_x = rightmost(&items, "Smaller").1;
        let plus_x = rightmost(&items, "Larger").1;
        assert!(
            field_x < minus_x && minus_x < plus_x,
            "Font size stepper must read field, minus, plus at {scale}x ({field_x}, {minus_x}, {plus_x})"
        );
    }
}

#[test]
fn inspector_tab_strip_keeps_clear_of_the_toolbar_divider() {
    let (width, height) = (1280.0f32, 800.0f32);
    for scale in [1.0f32, 1.5, 2.0] {
        let app = editor(width, height, scale);
        open_surface(&app, "inspector");
        let _ = snapshot_component(&app, width, height, 1.0).expect("render");
        let items = rects(&app);
        // The inspector's header ("Close inspector") sits below the toolbar row.
        let tabs = items
            .iter()
            .find(|item| item.0 == "Close inspector" && item.2 > 40.0)
            .cloned()
            .unwrap_or_else(|| panic!("no inspector Close inspector button in {items:?}"));
        // The toolbar is the row of items at the top of the window.
        let toolbar_bottom = items
            .iter()
            .filter(|item| item.2 < 50.0)
            .map(|item| item.2 + item.4)
            .fold(0.0f32, f32::max);
        assert!(
            tabs.2 - toolbar_bottom >= 2.0,
            "the tab strip at y {} touches the toolbar that ends at {toolbar_bottom} ({scale}x)",
            tabs.2
        );
    }
}

#[test]
fn line_spacing_control_spans_the_full_row_like_the_heading_control() {
    let (width, height) = (1280.0f32, 800.0f32);
    let app = editor(width, height, 1.0);
    open_surface(&app, "inspector");
    let _ = snapshot_component(&app, width, height, 1.0).expect("render");
    let items = rects(&app);
    let heading = rightmost(&items, "H3");
    let spacing = rightmost(&items, "2.0");
    let heading_end = heading.1 + heading.3;
    let spacing_end = spacing.1 + spacing.3;
    assert!(
        (spacing_end - heading_end).abs() < 1.0,
        "line spacing ends at {spacing_end} but the heading row ends at {heading_end}"
    );
}

/// At 1280 px with the inspector docked (text scale 1.0), every comment marker on
/// the page lies left of the panel. Below the docking width the inspector is a
/// compact overlay instead, which this test does not cover.
#[test]
fn a_comment_marker_stays_clear_of_the_docked_inspector_at_1280() {
    let mut document = super::actions_tests::text_document(
        "A paragraph with a remark on some of the words in it.",
    );
    let block_id = document.blocks[0].id;
    document
        .add_comment_thread(block_id, 2, 30, "Check this wording")
        .expect("comment");
    let (app, state) = super::actions_tests::test_state(
        document,
        std::rc::Rc::new(loom_desktop::ScriptedFileDialogs::new([], [])),
    );
    app.window().set_size(PhysicalSize::new(1280, 800));
    apply_layout_breakpoints(&app, 1280);
    crate::toolbar_commands::start_with_inspector_open(&app, 1280);
    apply_state(&app, &state);
    let _ = snapshot_component(&app, 1280.0, 800.0, 1.0).expect("render");
    // The inspector's "Format" tab marks where the docked panel starts.
    let tabs: Vec<f32> = ElementHandle::find_by_accessible_label(&app, "Format")
        .filter(|element| element.absolute_position().y > 40.0)
        .map(|element| element.absolute_position().x)
        .collect();
    assert!(!tabs.is_empty(), "the docked inspector shows its tabs");
    let inspector_left = tabs.iter().copied().fold(f32::MAX, f32::min);
    let markers: Vec<_> =
        ElementHandle::find_by_accessible_label(&app, "Show comment by You on page")
            .filter(|element| element.size().width > 0.0)
            .collect();
    assert!(!markers.is_empty(), "the comment has a page marker");
    for marker in markers {
        let (position, size) = (marker.absolute_position(), marker.size());
        assert!(
            position.x + size.width <= inspector_left,
            "the comment marker spans {}..{} and the inspector starts at {inspector_left}",
            position.x,
            position.x + size.width
        );
    }
}

/// At 1.5x zoom the comment chip is an icon whose label is spoken, not a
/// sentence drawn beside it. Nothing the chip draws may cross the page's edges.
#[test]
fn a_comment_chip_stays_inside_the_page_at_zoom_one_and_a_half() {
    let mut document = super::actions_tests::text_document(
        "A paragraph with a remark on some of the words in it.",
    );
    let block_id = document.blocks[0].id;
    document
        .add_comment_thread(block_id, 2, 30, "Check this wording")
        .expect("comment");
    let (app, state) = super::actions_tests::test_state(
        document,
        std::rc::Rc::new(loom_desktop::ScriptedFileDialogs::new([], [])),
    );
    app.window().set_size(PhysicalSize::new(1280, 800));
    apply_layout_breakpoints(&app, 1280);
    apply_state(&app, &state);
    app.invoke_page_zoom_changed(1.5);
    let _ = snapshot_component(&app, 1280.0, 800.0, 1.0).expect("render");

    // The editor sits inside one page margin on each side (72 pt, at 1.5x),
    // so the page's edges are the editor's edges widened by that margin.
    let editor = ElementHandle::find_by_accessible_label(&app, "Document body")
        .next()
        .expect("the editor");
    let margin = 72.0 * 1.5;
    let left = editor.absolute_position().x - margin;
    let right = editor.absolute_position().x + editor.size().width + margin;

    let chip = ElementHandle::find_by_accessible_label(&app, "Show comment by You on page")
        .find(|element| element.size().width > 0.0)
        .expect("the comment has a page chip");
    let mut parts = vec![(chip.absolute_position(), chip.size())];
    chip.visit_descendants(|part| {
        parts.push((part.absolute_position(), part.size()));
        std::ops::ControlFlow::<()>::Continue(())
    });
    for (position, size) in parts {
        assert!(
            position.x >= left - 0.5 && position.x + size.width <= right + 0.5,
            "a part of the comment chip spans {}..{} but the page spans {left}..{right}",
            position.x,
            position.x + size.width
        );
    }
}

#[test]
fn inspector_shortcut_hints_name_the_platform_modifier() {
    let (width, height) = (1280.0f32, 800.0f32);
    let app = editor(width, height, 1.0);
    open_surface(&app, "inspector");
    let _ = snapshot_component(&app, width, height, 1.0).expect("render");
    let modifier = if cfg!(target_os = "macos") {
        "Cmd"
    } else {
        "Ctrl"
    };
    for (label, key) in [("Bold", "B"), ("Italic", "I"), ("Underline", "U")] {
        let hints: Vec<String> = ElementHandle::find_by_accessible_label(&app, label)
            .filter_map(|element| element.accessible_description())
            .map(|hint| hint.to_string())
            .collect();
        let want = format!("{label} ({modifier}+{key})");
        assert!(
            hints.contains(&want),
            "the {label} hint is {want:?}; the hints found are {hints:?}"
        );
    }
}

/// The overflow glyph is the `Icon` drawn inside the "More actions" button. Its
/// box is the glyph's box, so its size is what a user sees grow or not.
fn overflow_glyph(app: &WriterApp) -> ElementHandle {
    let button = ElementHandle::find_by_accessible_label(app, "More actions")
        .find(|element| element.size().width > 0.0)
        .expect("the toolbar has a More actions button");
    button
        .query_descendants()
        .match_inherits("Icon")
        .find_all()
        .into_iter()
        .next()
        .expect("the More actions button draws a glyph")
}

#[test]
fn the_overflow_glyph_grows_with_text_scale_and_stays_inside_the_toolbar() {
    let (width, height) = (1280.0f32, 800.0f32);
    let mut glyph_heights = Vec::new();
    for scale in [1.0f32, 2.0] {
        let app = editor(width, height, scale);
        let _ = snapshot_component(&app, width, height, 1.0).expect("render");
        let glyph = overflow_glyph(&app);
        let toolbar = ElementHandle::find_by_element_type_name(&app, "WriterActionToolbar")
            .next()
            .expect("the toolbar is in the element tree");
        let (top, bottom) = (
            glyph.absolute_position().y,
            glyph.absolute_position().y + glyph.size().height,
        );
        let toolbar_bottom = toolbar.absolute_position().y + toolbar.size().height;
        assert!(
            top >= toolbar.absolute_position().y && bottom <= toolbar_bottom,
            "the overflow glyph at {top}..{bottom} at {scale}x leaves the toolbar ending at {toolbar_bottom}"
        );
        glyph_heights.push(glyph.size().height);
    }
    assert!(
        glyph_heights[1] >= 1.5 * glyph_heights[0],
        "the overflow glyph is {}px at 1.0x and {}px at 2.0x; it must grow with text scale",
        glyph_heights[0],
        glyph_heights[1]
    );
}

#[test]
fn the_compact_inspector_drawer_ends_above_the_status_bar_at_1024() {
    let (width, height) = (1024.0f32, 720.0f32);
    for scale in [1.0f32, 2.0] {
        let app = editor(width, height, scale);
        open_surface(&app, "inspector");
        let _ = snapshot_component(&app, width, height, 1.0).expect("render");
        // Only the compact drawer has a width at 1024 px; the docked one is hidden.
        // The drawer's own rectangle is as tall as this panel, so the panel's
        // bottom is the drawer's bottom.
        let drawer = ElementHandle::find_by_element_type_name(&app, "WriterInspector")
            .find(|element| element.size().width > 0.0)
            .expect("the compact inspector drawer is open");
        let status = ElementHandle::find_by_element_type_name(&app, "WriterStatusBar")
            .next()
            .expect("the status bar is in the element tree");
        let drawer_bottom = drawer.absolute_position().y + drawer.size().height;
        let status_top = status.absolute_position().y;
        let status_bottom = status_top + status.size().height;
        assert!(
            drawer_bottom <= status_top + 0.5,
            "at {scale}x the drawer ends at {drawer_bottom} and covers the status bar at {status_top}"
        );
        assert!(
            status_bottom <= height + 0.5,
            "at {scale}x the status bar ends at {status_bottom}, below the {height} px window"
        );
    }
}
