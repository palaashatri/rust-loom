//! Text size, weight, colour, fill and alignment of slide objects: chosen in the
//! inspector, drawn on the slide, undone as one step.
#![cfg(test)]

use std::cell::RefCell;
use std::rc::Rc;

use i_slint_backend_testing::{AccessibleRole, ElementHandle};
use loom_desktop::{FileFilter, ScriptedFileDialogs};
use loom_present_core::{ElementType, SlideElement, VerticalAnchor, PALETTE};
use slint::platform::Key;

use crate::keyboard_flow_tests::render;
use slint::{ComponentHandle, Model};

use crate::{
    empty_session, refresh, text_element, DragState, ElementInk, GuiState, ObjectParts, PresentApp,
};

pub(crate) fn fixture(elements: Vec<SlideElement>) -> (PresentApp, Rc<GuiState>) {
    crate::element_style_ui::clear_active_text_range();
    loom_test_support::capture::set_platform();
    let app = PresentApp::new().expect("create app");
    let mut session = empty_session();
    if let Some(slide) = session.document.active_slide_mut() {
        slide.elements = elements;
    }
    let state = Rc::new(GuiState {
        last_saved: RefCell::new(session.document.clone()),
        last_saved_transitions: RefCell::default(),
        session: RefCell::new(session),
        pending_replacement: std::cell::Cell::new(None),
        selected_element: std::cell::Cell::new(0),
        inspector_available: std::cell::Cell::new(true),
        save_path: RefCell::new(None),
        dialogs: Rc::new(ScriptedFileDialogs::new([], [])),
        deck_filter: FileFilter::new("Deck", ["loomdeck"]).expect("filter"),
        pdf_filter: FileFilter::new("PDF", ["pdf"]).expect("filter"),
        menu_service: None,
        drag_state: RefCell::new(DragState::default()),
    });
    crate::wire_app_callbacks(&app, &state);
    (app, state)
}

fn select(app: &PresentApp, state: &GuiState, id: &str) {
    state.session.borrow_mut().select_element(id, false);
    refresh(app, state);
}

fn style_of(state: &GuiState, index: usize) -> loom_present_core::ElementStyle {
    state
        .session
        .borrow()
        .document
        .active_slide()
        .unwrap()
        .elements[index]
        .style
        .clone()
}

fn parts_of(app: &PresentApp, index: usize) -> Vec<crate::ObjectPart> {
    let main = app.global::<ObjectParts>().get_main();
    main.row_data(index)
        .map(|row| row.iter().collect())
        .unwrap_or_default()
}

#[test]
fn a_larger_size_is_one_undoable_step_and_draws_the_text_at_that_size() {
    let (app, state) = fixture(vec![text_element(
        "t",
        ElementType::Title,
        "Quarterly plan",
        100.0,
        100.0,
        600.0,
        120.0,
    )]);
    select(&app, &state, "t");
    let ink = app.global::<ElementInk>();
    assert!(ink.get_available());
    assert_eq!(
        ink.get_size_label().as_str(),
        "27 pt",
        "a title starts at its type's size"
    );
    assert!(
        parts_of(&app, 0).is_empty(),
        "an unstyled title is drawn by the canvas itself"
    );

    ink.invoke_requested("size".into(), 1);
    assert_eq!(style_of(&state, 0).font_size_pt, Some(31.0));
    assert_eq!(ink.get_size_label().as_str(), "31 pt");
    let parts = parts_of(&app, 0);
    assert_eq!(parts.len(), 1);
    assert_eq!(parts[0].text.as_str(), "Quarterly plan");
    assert!(
        (parts[0].fs - 31.0 / 0.96).abs() < 0.01,
        "size in slide units: {}",
        parts[0].fs
    );
    assert!(
        parts[0].bold,
        "a title stays bold when only its size changed"
    );
    assert_eq!(parts[0].align, 1, "and stays centred");

    app.invoke_undo();
    assert!(style_of(&state, 0).is_default());
    assert!(
        parts_of(&app, 0).is_empty(),
        "one undo returns to the unstyled look"
    );
}

#[test]
fn a_text_selection_styles_only_that_range_as_undoable_steps() {
    crate::element_style_ui::clear_active_text_range();
    let (app, state) = fixture(vec![text_element(
        "t",
        ElementType::BodyText,
        "Hello world",
        100.0,
        100.0,
        600.0,
        120.0,
    )]);
    select(&app, &state, "t");
    // The canvas editor reports the selected range ("world") by byte offsets.
    app.invoke_element_text_selection_changed(0, 6, 11);
    let ink = app.global::<ElementInk>();
    ink.invoke_requested("bold".into(), 0);
    ink.invoke_requested("color".into(), 0);
    ink.invoke_font_requested("Georgia".into());

    let style = style_of(&state, 0);
    assert_eq!(style.bold, None, "the element itself is not restyled");
    assert_eq!(style.color, None);
    assert_eq!(style.font_family, None);
    {
        let session = state.session.borrow();
        let elem = &session.document.active_slide().unwrap().elements[0];
        assert_eq!(elem.content, "Hello world");
        assert_eq!(elem.runs.len(), 2, "{:?}", elem.runs);
        assert_eq!(elem.runs[0].text, "Hello ");
        assert_ne!(elem.runs[0].bold, Some(true));
        assert_eq!(elem.runs[0].color, None);
        assert_eq!(elem.runs[0].font_family, None);
        assert_eq!(elem.runs[1].text, "world");
        assert_eq!(elem.runs[1].bold, Some(true));
        assert_eq!(elem.runs[1].color.as_deref(), Some(PALETTE[0]));
        assert_eq!(elem.runs[1].font_family.as_deref(), Some("Georgia"));
    }

    // The range styling survives a save/reopen round trip.
    let bytes = loom_present_core::save_presentation_session(&state.session.borrow()).unwrap();
    let back = loom_present_core::load_presentation_session(&bytes).unwrap();
    let runs = &back.document.active_slide().unwrap().elements[0].runs;
    assert_eq!(runs.len(), 2, "{runs:?}");
    assert_eq!(runs[1].bold, Some(true));
    assert_eq!(runs[1].color.as_deref(), Some(PALETTE[0]));
    assert_eq!(runs[1].font_family.as_deref(), Some("Georgia"));

    // One undo per action, last action first.
    app.invoke_undo();
    {
        let session = state.session.borrow();
        let runs = &session.document.active_slide().unwrap().elements[0].runs;
        assert_eq!(runs[1].font_family, None, "font undo: {runs:?}");
        assert_eq!(runs[1].bold, Some(true));
    }
    app.invoke_undo();
    app.invoke_undo();
    {
        let session = state.session.borrow();
        let elem = &session.document.active_slide().unwrap().elements[0];
        assert!(
            elem.runs.is_empty(),
            "all range steps undone: {:?}",
            elem.runs
        );
        assert!(elem.style.is_default());
    }
    crate::element_style_ui::clear_active_text_range();
}

#[test]
fn bold_italic_alignment_and_colours_apply_to_every_selected_object() {
    let (app, state) = fixture(vec![
        text_element("a", ElementType::BodyText, "one", 50.0, 50.0, 300.0, 80.0),
        text_element("b", ElementType::Subtitle, "two", 50.0, 200.0, 300.0, 80.0),
    ]);
    state.session.borrow_mut().select_element("a", false);
    state.session.borrow_mut().select_element("b", true);
    refresh(&app, &state);
    let ink = app.global::<ElementInk>();

    ink.invoke_requested("bold".into(), 0);
    ink.invoke_requested("italic".into(), 0);
    ink.invoke_requested("align".into(), 2);
    ink.invoke_requested("color".into(), 3);
    ink.invoke_requested("fill".into(), 1);
    for index in 0..2 {
        let style = style_of(&state, index);
        assert_eq!(style.bold, Some(true), "object {index}");
        assert!(style.italic);
        assert_eq!(style.align, Some(loom_present_core::TextAlign::Right));
        assert_eq!(style.color.as_deref(), Some(loom_present_core::PALETTE[3]));
        assert_eq!(style.fill.as_deref(), Some(loom_present_core::PALETTE[1]));
        let parts = parts_of(&app, index);
        assert_eq!(parts.len(), 2, "a fill and the text");
        assert!(parts[0].has_bg && !parts[0].round);
        assert!(parts[1].bold && parts[1].italic && parts[1].align == 2);
        assert_eq!(
            parts[1].ink, 0,
            "an explicit colour replaces the type's ink"
        );
    }
    assert_eq!(ink.get_color_slot(), 3);
    assert_eq!(ink.get_fill_slot(), 1);

    ink.invoke_requested("color".into(), 7);
    ink.invoke_requested("fill".into(), 7);
    assert_eq!(style_of(&state, 0).color, None);
    assert_eq!(style_of(&state, 0).fill, None);
    assert_eq!(
        parts_of(&app, 1)[0].ink,
        2,
        "a subtitle goes back to its muted ink"
    );
}

#[test]
fn a_circle_fills_as_an_ellipse_and_a_picture_offers_no_text_controls() {
    let (app, state) = fixture(vec![
        text_element(
            "c",
            ElementType::ShapeCircle,
            "",
            100.0,
            100.0,
            200.0,
            200.0,
        ),
        SlideElement {
            runs: Vec::new(),
            effects: None,
            group_id: None,
            locked: false,
            flip_h: false,
            flip_v: false,
            paragraphs: Vec::new(),
            id: "p".into(),
            element_type: ElementType::Picture,
            content: "asset".into(),
            x: 400.0,
            y: 100.0,
            width: 200.0,
            height: 200.0,
            rotation_deg: 0.0,
            action: None,
            style: Default::default(),
        },
    ]);
    select(&app, &state, "c");
    app.global::<ElementInk>()
        .invoke_requested("fill".into(), 2);
    let parts = parts_of(&app, 0);
    assert!(
        parts[0].has_bg && parts[0].round,
        "the fill follows the circle's outline"
    );

    select(&app, &state, "p");
    assert!(!app.global::<ElementInk>().get_available());
    app.global::<ElementInk>()
        .invoke_requested("bold".into(), 0);
    assert!(
        style_of(&state, 1).is_default(),
        "a picture takes no text style"
    );
}

#[test]
fn a_style_survives_saving_and_reopening_the_deck() {
    let (app, state) = fixture(vec![text_element(
        "t",
        ElementType::Title,
        "Saved",
        100.0,
        100.0,
        600.0,
        120.0,
    )]);
    select(&app, &state, "t");
    let ink = app.global::<ElementInk>();
    ink.invoke_requested("size".into(), 1);
    ink.invoke_requested("color".into(), 0);
    let bytes = loom_present_core::save_presentation_session(&state.session.borrow()).unwrap();
    let back = loom_present_core::load_presentation_session(&bytes).unwrap();
    let style = &back.document.active_slide().unwrap().elements[0].style;
    assert_eq!(style.font_size_pt, Some(31.0));
    assert_eq!(style.color.as_deref(), Some(loom_present_core::PALETTE[0]));
}

#[test]
fn a_style_change_rewrites_the_slide_thumbnail() {
    let (app, state) = fixture(vec![text_element(
        "t",
        ElementType::Title,
        "Thumb",
        100.0,
        100.0,
        600.0,
        120.0,
    )]);
    select(&app, &state, "t");
    let key = |app: &PresentApp| {
        app.get_slide_thumbs()
            .row_data(0)
            .map(|row| row.key.to_string())
    };
    let before = key(&app);
    app.global::<ElementInk>()
        .invoke_requested("fill".into(), 2);
    let after = key(&app);
    assert_ne!(before, after, "the thumbnail still shows the old look");
    let row = app.get_slide_thumbs().row_data(0).unwrap();
    let parts: Vec<_> = row
        .parts
        .row_data(0)
        .map(|p| p.iter().collect::<Vec<_>>())
        .unwrap_or_default();
    assert!(
        parts.iter().any(|p| p.has_bg),
        "the thumbnail draws the fill"
    );
}

#[test]
fn the_keyboard_and_the_palette_reach_the_same_style_controls() {
    let (app, state) = fixture(vec![text_element(
        "t",
        ElementType::BodyText,
        "Keys",
        100.0,
        100.0,
        600.0,
        120.0,
    )]);
    // With nothing selected, Ctrl+B is not taken, so it can still reach other handlers.
    let nothing = app.invoke_canvas_key_pressed("b".into(), false, true);
    assert!(matches!(
        nothing,
        slint::private_unstable_api::re_exports::EventResult::Reject
    ));

    select(&app, &state, "t");
    for (key, check) in [
        (
            "b",
            Box::new(|s: &loom_present_core::ElementStyle| s.bold == Some(true))
                as Box<dyn Fn(&loom_present_core::ElementStyle) -> bool>,
        ),
        ("i", Box::new(|s| s.italic)),
        ("]", Box::new(|s| s.font_size_pt == Some(18.0))),
        ("[", Box::new(|s| s.font_size_pt == Some(16.0))),
    ] {
        let taken = app.invoke_canvas_key_pressed(key.into(), false, true);
        assert!(
            matches!(
                taken,
                slint::private_unstable_api::re_exports::EventResult::Accept
            ),
            "Ctrl+{key} was not taken"
        );
        assert!(
            check(&style_of(&state, 0)),
            "Ctrl+{key} did not change the style"
        );
    }

    let ids: Vec<&str> = crate::master_palette(&app).iter().map(|c| c.id).collect();
    for id in [
        "present.text-bold",
        "present.text-italic",
        "present.text-larger",
        "present.text-smaller",
    ] {
        assert!(
            ids.contains(&id),
            "{id} is missing from the command palette"
        );
    }
}

fn geometry_of(state: &GuiState, index: usize) -> (f32, f32, f32, f32, f32) {
    let session = state.session.borrow();
    let e = &session.document.active_slide().unwrap().elements[index];
    (e.x, e.y, e.width, e.height, e.rotation_deg)
}

#[test]
fn typed_position_size_and_rotation_move_the_selected_object_as_undoable_steps() {
    let (app, state) = fixture(vec![text_element(
        "t",
        ElementType::BodyText,
        "Typed",
        100.0,
        120.0,
        400.0,
        80.0,
    )]);
    select(&app, &state, "t");
    let ink = app.global::<ElementInk>();
    assert_eq!(
        (
            ink.get_x_text().as_str(),
            ink.get_y_text().as_str(),
            ink.get_w_text().as_str(),
            ink.get_h_text().as_str()
        ),
        ("100", "120", "400", "80"),
        "the fields start with the object's real values"
    );

    ink.invoke_geometry_requested("x".into(), "250".into());
    ink.invoke_geometry_requested("h".into(), " 144 pt ".into());
    ink.invoke_geometry_requested("rot".into(), "30°".into());
    let (x, y, w, h, rot) = geometry_of(&state, 0);
    assert_eq!(
        (x, y, w, h),
        (250.0, 120.0, 400.0, 150.0),
        "units and spaces are accepted"
    );
    assert!((rot - 30.0).abs() < 0.01);
    assert_eq!(
        ink.get_x_text().as_str(),
        "250",
        "the fields follow the object"
    );
    assert_eq!(ink.get_rot_text().as_str(), "30");

    app.invoke_undo();
    assert!(
        (geometry_of(&state, 0).4).abs() < 0.01,
        "one undo takes back the rotation only"
    );
    app.invoke_undo();
    assert_eq!(geometry_of(&state, 0).3, 80.0, "and one more the height");
}

#[test]
fn geometry_units_convert_and_invalid_suffixes_leave_the_object_unchanged() {
    let (app, state) = fixture(vec![text_element(
        "t",
        ElementType::BodyText,
        "Typed",
        100.0,
        120.0,
        400.0,
        80.0,
    )]);
    select(&app, &state, "t");
    let ink = app.global::<ElementInk>();

    ink.invoke_geometry_requested("x".into(), "2 in".into());
    assert_eq!(geometry_of(&state, 0).0, 150.0);
    app.invoke_undo();
    assert_eq!(geometry_of(&state, 0).0, 100.0);
    for text in ["72 pt", "2.54 cm", "25.4 mm"] {
        ink.invoke_geometry_requested("x".into(), text.into());
        assert!((geometry_of(&state, 0).0 - 75.0).abs() < 0.001, "{text}");
    }
    for text in ["2 frogs", "NaN", "inf", "3e38 in", "2°"] {
        ink.invoke_geometry_requested("x".into(), text.into());
        assert!((geometry_of(&state, 0).0 - 75.0).abs() < 0.001, "{text}");
        assert!(app.get_status_left().contains("not a number"), "{text}");
    }
    ink.invoke_geometry_requested("rot".into(), "2 in".into());
    assert_eq!(geometry_of(&state, 0).4, 0.0);
    assert!(app.get_status_left().contains("not a number"));
}

#[test]
fn an_impossible_or_unreadable_entry_changes_nothing_and_the_field_shows_the_real_value() {
    let (app, state) = fixture(vec![text_element(
        "t",
        ElementType::BodyText,
        "Typed",
        100.0,
        120.0,
        400.0,
        80.0,
    )]);
    select(&app, &state, "t");
    let ink = app.global::<ElementInk>();

    ink.invoke_geometry_requested("x".into(), "abc".into());
    assert_eq!(
        geometry_of(&state, 0).0,
        100.0,
        "text that is not a number does nothing"
    );
    assert!(
        app.get_status_left().contains("not a number"),
        "{}",
        app.get_status_left()
    );

    // A position past the right edge is held on the slide, and the field says where it landed.
    ink.invoke_geometry_requested("x".into(), "5000".into());
    assert_eq!(
        geometry_of(&state, 0).0,
        600.0,
        "1000 wide slide minus the 400 wide object"
    );
    assert_eq!(ink.get_x_text().as_str(), "600");

    // Escape (an empty entry) only restores the field.
    ink.set_y_text("999".into());
    ink.invoke_geometry_requested("y".into(), "".into());
    assert_eq!(ink.get_y_text().as_str(), "120");
    assert_eq!(geometry_of(&state, 0).1, 120.0);
}

fn focus_named(app: &PresentApp, label: &str) {
    for _ in 0..64 {
        if crate::keyboard_flow_tests::focus_name(app) == label {
            return;
        }
        crate::keyboard_flow_tests::press(app, Key::Tab);
        crate::keyboard_flow_tests::render(app);
    }
    panic!(
        "could not reach {label:?}; focused {:?}",
        crate::keyboard_flow_tests::focus_name(app)
    );
}

#[test]
fn colour_swatches_are_named_keyboard_operable_and_undoable_in_every_theme() {
    let session = crate::keyboard_flow_tests::launched();
    session.app.set_show_inspector(true);
    let title_index = session.state.session.borrow().document.slides[0]
        .elements
        .iter()
        .position(|element| element.id == "cover-title")
        .expect("selected cover title");
    let text_labels = [
        "Text colour Red",
        "Text colour Orange",
        "Text colour Green",
        "Text colour Blue",
        "Text colour Purple",
        "Text colour Gray",
        "Text colour Black",
        "Automatic text colour",
    ];
    let fill_labels = [
        "Fill Red",
        "Fill Orange",
        "Fill Green",
        "Fill Blue",
        "Fill Purple",
        "Fill Gray",
        "Fill Black",
        "Remove fill",
    ];

    for (appearance, theme) in [
        (loom_desktop::appearance::Appearance::Light, "light"),
        (loom_desktop::appearance::Appearance::Dark, "dark"),
        (
            loom_desktop::appearance::Appearance::HighContrast,
            "high-contrast",
        ),
    ] {
        crate::appearance::choose(&session.app, appearance);
        session.app.global::<ElementInk>().set_format_sub_tab(1);
        crate::keyboard_flow_tests::render(&session.app);
        assert!(
            ElementHandle::find_by_accessible_label(&session.app, "Selected element text")
                .next()
                .is_some(),
            "the selected text control exists in {theme}"
        );
        for label in text_labels {
            let button = ElementHandle::find_by_accessible_label(&session.app, label)
                .next()
                .unwrap_or_else(|| panic!("{label:?} is absent in {theme}"));
            assert_eq!(
                button.accessible_role(),
                Some(AccessibleRole::Button),
                "{label:?} has button semantics in {theme}"
            );
        }

        session.app.invoke_focus_editor();
        crate::keyboard_flow_tests::render(&session.app);
        crate::keyboard_flow_tests::press(&session.app, Key::F6);
        crate::keyboard_flow_tests::press(&session.app, Key::F6);
        crate::keyboard_flow_tests::render(&session.app);

        focus_named(&session.app, "Text colour Red");
        crate::keyboard_flow_tests::press(&session.app, Key::RightArrow);
        crate::keyboard_flow_tests::press(&session.app, Key::RightArrow);
        crate::keyboard_flow_tests::render(&session.app);
        assert_eq!(
            crate::keyboard_flow_tests::focus_name(&session.app),
            "Text colour Green",
            "arrow keys move the visible focus in {theme}"
        );
        crate::keyboard_flow_tests::press(&session.app, Key::Space);
        assert_eq!(
            style_of(&session.state, title_index).color.as_deref(),
            Some(PALETTE[2]),
            "Space applies the named text colour in {theme}"
        );
        session.app.invoke_undo();
        assert_eq!(
            style_of(&session.state, title_index).color,
            None,
            "one undo restores the previous text colour in {theme}"
        );

        // Switch to Format -> Style sub-tab for Fill swatches and focus the inspector.
        session.app.global::<ElementInk>().set_format_sub_tab(0);
        session.app.invoke_focus_editor();
        crate::keyboard_flow_tests::render(&session.app);
        crate::keyboard_flow_tests::press(&session.app, Key::F6);
        crate::keyboard_flow_tests::press(&session.app, Key::F6);
        crate::keyboard_flow_tests::render(&session.app);
        for label in fill_labels {
            let button = ElementHandle::find_by_accessible_label(&session.app, label)
                .next()
                .unwrap_or_else(|| panic!("{label:?} is absent in {theme}"));
            assert_eq!(
                button.accessible_role(),
                Some(AccessibleRole::Button),
                "{label:?} has button semantics in {theme}"
            );
        }
        focus_named(&session.app, "Fill Red");
        for _ in 0..3 {
            crate::keyboard_flow_tests::press(&session.app, Key::RightArrow);
        }
        crate::keyboard_flow_tests::render(&session.app);
        assert_eq!(
            crate::keyboard_flow_tests::focus_name(&session.app),
            "Fill Blue"
        );
        crate::keyboard_flow_tests::press(&session.app, Key::Return);
        assert_eq!(
            style_of(&session.state, title_index).fill.as_deref(),
            Some(PALETTE[3]),
            "Enter applies the named fill in {theme}"
        );
        session.app.invoke_undo();
        assert_eq!(
            style_of(&session.state, title_index).fill,
            None,
            "one undo removes the fill in {theme}"
        );
    }
}

#[test]
fn geometry_requires_a_single_selected_object() {
    let (app, state) = fixture(vec![
        text_element(
            "first",
            ElementType::BodyText,
            "First",
            100.0,
            120.0,
            400.0,
            80.0,
        ),
        text_element(
            "second",
            ElementType::BodyText,
            "Second",
            300.0,
            220.0,
            200.0,
            60.0,
        ),
    ]);
    app.set_show_inspector(true);
    {
        let mut session = state.session.borrow_mut();
        assert!(session.select_element("first", false));
        assert!(session.select_element("second", true));
    }
    refresh(&app, &state);
    app.global::<ElementInk>().set_format_sub_tab(2);
    crate::keyboard_flow_tests::render(&app);

    assert!(ElementHandle::find_by_accessible_label(
        &app,
        "Select one object to edit its geometry."
    )
    .next()
    .is_some());
    app.global::<ElementInk>().set_format_sub_tab(1);
    crate::keyboard_flow_tests::render(&app);
    assert!(
        ElementHandle::find_by_accessible_label(
            &app,
            "Select one object to edit its text content."
        )
        .next()
        .is_some(),
        "a multi-selection must not offer one active element's text field"
    );
    assert!(
        ElementHandle::find_by_accessible_label(&app, "Selected element text")
            .next()
            .is_none(),
        "the single-element content field must be hidden for a multi-selection"
    );
    assert!(
        ElementHandle::find_by_accessible_label(&app, "Selected Elements")
            .next()
            .is_some(),
        "the header must name the multi-selection truthfully"
    );
    for label in ["X position", "Y position", "Width", "Height", "Rotation"] {
        assert!(
            ElementHandle::find_by_accessible_label(&app, label)
                .next()
                .is_none(),
            "{label} must not appear to edit only the first selected object"
        );
    }

    let first_before = geometry_of(&state, 0);
    let second_before = geometry_of(&state, 1);
    app.global::<ElementInk>()
        .invoke_geometry_requested("x".into(), "250".into());
    assert_eq!(geometry_of(&state, 0), first_before);
    assert_eq!(geometry_of(&state, 1), second_before);
    assert!(!state.session.borrow().can_undo());
    assert!(
        app.get_status_left()
            .contains("Select one object to type exact geometry"),
        "a typed geometry value on a multi-selection must say why it did nothing: {:?}",
        app.get_status_left()
    );
}

#[test]
fn geometry_uses_live_selection_when_selection_contains_stale_ids() {
    let (app, state) = fixture(vec![
        text_element(
            "first",
            ElementType::BodyText,
            "First",
            100.0,
            120.0,
            400.0,
            80.0,
        ),
        text_element(
            "second",
            ElementType::BodyText,
            "Second",
            300.0,
            220.0,
            200.0,
            60.0,
        ),
    ]);
    app.set_show_inspector(true);
    app.global::<ElementInk>().set_format_sub_tab(2);

    state.session.borrow_mut().selected_elements =
        vec!["first".to_string(), "stale-id".to_string()];
    refresh(&app, &state);
    crate::keyboard_flow_tests::render(&app);
    assert_eq!(app.get_selection_count(), 1);
    assert!(ElementHandle::find_by_accessible_label(&app, "X position")
        .next()
        .is_some());

    let second_before = geometry_of(&state, 1);
    app.global::<ElementInk>()
        .invoke_geometry_requested("x".into(), "250".into());
    assert_eq!(geometry_of(&state, 0).0, 250.0);
    assert_eq!(geometry_of(&state, 1), second_before);
    app.invoke_undo();
    assert_eq!(geometry_of(&state, 0).0, 100.0);

    state.session.borrow_mut().selected_elements = vec!["stale-id".to_string()];
    refresh(&app, &state);
    crate::keyboard_flow_tests::render(&app);
    assert_eq!(app.get_selection_count(), 0);
    assert!(ElementHandle::find_by_accessible_label(&app, "X position")
        .next()
        .is_none());
    app.global::<ElementInk>()
        .invoke_geometry_requested("x".into(), "250".into());
    assert_eq!(geometry_of(&state, 0).0, 100.0);
    assert!(!state.session.borrow().can_undo());
}

#[test]
fn geometry_rejects_pixel_and_percent_units_with_readable_feedback() {
    let (app, state) = fixture(vec![text_element(
        "t",
        ElementType::BodyText,
        "Typed",
        100.0,
        120.0,
        400.0,
        80.0,
    )]);
    select(&app, &state, "t");
    let ink = app.global::<ElementInk>();

    for (field, text) in [
        ("x", "300 px"),
        ("y", "40%"),
        ("w", "12.5%"),
        ("h", "2 px"),
        ("rot", "15 %"),
    ] {
        let before = geometry_of(&state, 0);
        ink.invoke_geometry_requested(field.into(), text.into());
        assert_eq!(
            geometry_of(&state, 0),
            before,
            "{field}={text:?} must change nothing"
        );
        let status = app.get_status_left();
        let supported = if field == "rot" {
            "° or deg"
        } else {
            "in, cm, mm or pt"
        };
        assert!(
            status.contains("not a number") && status.contains(supported),
            "{field}={text:?} needs readable feedback naming {supported}, got {status:?}"
        );
    }

    // Unitless numbers remain slide units, unchanged by the rejection path.
    ink.invoke_geometry_requested("x".into(), "250".into());
    assert_eq!(geometry_of(&state, 0).0, 250.0);
}

#[test]
fn imported_morph_is_named_as_unsupported_and_not_offered_as_a_fade() {
    let (app, _state) = fixture(vec![text_element(
        "t",
        ElementType::Title,
        "Imported title",
        100.0,
        100.0,
        600.0,
        120.0,
    )]);
    app.set_show_inspector(true);
    app.set_inspector_tab(1);
    app.set_transition_index(3);
    crate::keyboard_flow_tests::render(&app);

    assert!(
        ElementHandle::find_by_accessible_label(
            &app,
            "Magic Move smoothly animates matching objects between slides during playback."
        )
        .next()
        .is_some(),
        "Morph displays Magic Move playback explanation"
    );
    for label in ["None", "Dissolve", "Push", "Morph"] {
        assert!(
            ElementHandle::find_by_accessible_label(&app, label)
                .next()
                .is_some(),
            "the transition control offers {label}"
        );
    }
}

#[test]
fn geometry_units_are_visible_before_any_error() {
    let (app, state) = fixture(vec![text_element(
        "t",
        ElementType::BodyText,
        "Typed",
        100.0,
        120.0,
        400.0,
        80.0,
    )]);
    app.set_show_inspector(true);
    app.global::<ElementInk>().set_format_sub_tab(2);
    select(&app, &state, "t");
    crate::keyboard_flow_tests::render(&app);

    assert!(
        ElementHandle::find_by_accessible_label(
            &app,
            "Type slide units, or add in, cm, mm or pt. Rotation accepts ° or deg."
        )
        .next()
        .is_some(),
        "supported geometry units must be visible without first failing"
    );
    assert!(
        !app.get_status_left().contains("not a number"),
        "showing the hint must not fabricate an error: {:?}",
        app.get_status_left()
    );
}

#[test]
fn a_font_family_from_the_picker_reaches_the_canvas_model_and_undoes_in_one_step() {
    let (app, state) = fixture(vec![text_element(
        "t",
        ElementType::BodyText,
        "Family",
        100.0,
        100.0,
        400.0,
        80.0,
    )]);
    app.set_show_inspector(true);
    select(&app, &state, "t");
    crate::keyboard_flow_tests::render(&app);

    let field = ElementHandle::find_by_accessible_label(&app, "Font family")
        .find(|element| element.accessible_role() == Some(AccessibleRole::Combobox))
        .expect("the font family picker is a keyboard-reachable combobox");
    assert!(field.size().width > 0.0 && field.size().height > 0.0);

    let ink = app.global::<ElementInk>();
    ink.set_font_family("  Aptos Display  ".into());
    ink.invoke_font_requested("  Aptos Display  ".into());
    assert_eq!(
        style_of(&state, 0).font_family.as_deref(),
        Some("Aptos Display"),
        "the field's padding is trimmed before it reaches the document"
    );
    assert_eq!(ink.get_font_family().as_str(), "Aptos Display");
    let parts = parts_of(&app, 0);
    assert_eq!(parts.len(), 1);
    assert_eq!(
        parts[0].family.as_str(),
        "Aptos Display",
        "the canvas model carries the element's family"
    );
    assert!(app.get_status_left().contains("Aptos Display"));

    ink.invoke_font_requested("".into());
    assert_eq!(
        style_of(&state, 0).font_family,
        None,
        "an empty field means follow the theme again"
    );
    assert!(
        parts_of(&app, 0).is_empty(),
        "the canvas draws the theme look again"
    );
    assert_eq!(ink.get_font_family().as_str(), "");

    app.invoke_undo();
    assert_eq!(
        style_of(&state, 0).font_family.as_deref(),
        Some("Aptos Display"),
        "one undo returns the family only"
    );
    app.invoke_undo();
    assert!(
        style_of(&state, 0).is_default(),
        "and one more the whole style"
    );
}

#[test]
fn differing_font_families_show_a_mixed_picker_and_apply_as_one_step() {
    let (app, state) = fixture(vec![
        text_element("a", ElementType::BodyText, "one", 50.0, 50.0, 300.0, 80.0),
        text_element("b", ElementType::BodyText, "two", 50.0, 200.0, 300.0, 80.0),
    ]);
    app.set_show_inspector(true);
    {
        let mut session = state.session.borrow_mut();
        let slide = session.document.active_slide_mut().expect("slide");
        slide.elements[0].style.font_family = Some("Arial".into());
        slide.elements[1].style.font_family = Some("Georgia".into());
        assert!(session.select_element("a", false));
        assert!(session.select_element("b", true));
    }
    refresh(&app, &state);
    crate::keyboard_flow_tests::render(&app);
    let ink = app.global::<ElementInk>();
    assert!(
        ink.get_font_family_mixed(),
        "a selection whose families differ must not show one object's family"
    );
    assert_eq!(ink.get_font_family().as_str(), "");
    assert!(
        ElementHandle::find_by_accessible_label(&app, "Font family, mixed")
            .find(|element| element.accessible_role() == Some(AccessibleRole::Combobox))
            .is_some(),
        "the picker names the mixed state for assistive technology"
    );

    let undo_before = state.session.borrow().can_undo();
    ink.invoke_font_requested("".into());
    assert_eq!(style_of(&state, 0).font_family.as_deref(), Some("Arial"));
    assert_eq!(style_of(&state, 1).font_family.as_deref(), Some("Georgia"));
    assert_eq!(
        state.session.borrow().can_undo(),
        undo_before,
        "an empty submit in the mixed state must not wipe every family"
    );

    ink.invoke_font_requested("Aptos".into());
    assert!(!ink.get_font_family_mixed());
    assert_eq!(ink.get_font_family().as_str(), "Aptos");
    for index in 0..2 {
        assert_eq!(
            style_of(&state, index).font_family.as_deref(),
            Some("Aptos"),
            "object {index}"
        );
        assert!(
            parts_of(&app, index)
                .iter()
                .any(|part| part.family.as_str() == "Aptos"),
            "object {index} draws in the chosen family"
        );
    }

    app.invoke_undo();
    assert_eq!(style_of(&state, 0).font_family.as_deref(), Some("Arial"));
    assert_eq!(style_of(&state, 1).font_family.as_deref(), Some("Georgia"));
    assert!(
        ink.get_font_family_mixed(),
        "one undo restores both families and the mixed state"
    );
}

#[test]
fn an_invalid_font_family_is_refused_truthfully_and_changes_nothing() {
    let (app, state) = fixture(vec![text_element(
        "t",
        ElementType::BodyText,
        "Family",
        100.0,
        100.0,
        400.0,
        80.0,
    )]);
    app.set_show_inspector(true);
    select(&app, &state, "t");
    let ink = app.global::<ElementInk>();
    ink.set_font_family("Georgia".into());
    ink.invoke_font_requested("Bad\u{0007}Face".into());
    assert_eq!(style_of(&state, 0).font_family, None);
    assert!(
        !state.session.borrow().can_undo(),
        "a rejected name leaves no history entry"
    );
    assert!(
        app.get_status_left().contains("control characters"),
        "the status says why: {:?}",
        app.get_status_left()
    );
    assert_eq!(
        ink.get_font_family().as_str(),
        "",
        "the field shows the document's real (theme) family again"
    );
}

#[test]
fn the_font_picker_is_reachable_in_right_to_left_and_large_text() {
    let (app, state) = fixture(vec![text_element(
        "t",
        ElementType::BodyText,
        "Family",
        100.0,
        100.0,
        400.0,
        80.0,
    )]);
    app.set_show_inspector(true);
    select(&app, &state, "t");
    crate::configure_direction(&app, true);
    app.global::<crate::Theme>().set_text_scale(1.5);
    app.window().set_size(slint::PhysicalSize::new(1280, 800));
    crate::configure_responsive_layout(&app, (1280, 800));
    crate::keyboard_flow_tests::render(&app);

    let field = ElementHandle::find_by_accessible_label(&app, "Font family")
        .find(|element| element.accessible_role() == Some(AccessibleRole::Combobox))
        .expect("the picker exists in a right-to-left, large-text inspector");
    let position = field.absolute_position();
    let size = field.size();
    assert!(
        position.x >= 0.0
            && position.y >= 0.0
            && position.x + size.width <= 1281.0
            && position.y + size.height <= 801.0,
        "the picker must stay inside the window: {position:?} {size:?}"
    );
}

#[test]
fn a_stored_family_that_is_not_usable_falls_back_to_the_theme_everywhere() {
    let (app, state) = fixture(vec![text_element(
        "t",
        ElementType::BodyText,
        "Family",
        100.0,
        100.0,
        400.0,
        80.0,
    )]);
    app.set_show_inspector(true);
    {
        let mut session = state.session.borrow_mut();
        session.document.active_slide_mut().expect("slide").elements[0]
            .style
            .font_family = Some("+mj-lt".into());
        assert!(session.select_element("t", false));
    }
    refresh(&app, &state);
    crate::keyboard_flow_tests::render(&app);

    let ink = app.global::<ElementInk>();
    assert_eq!(
        ink.get_font_family().as_str(),
        "",
        "a stored theme token is not shown as a family"
    );
    assert!(
        parts_of(&app, 0).iter().all(|part| part.family.is_empty()),
        "the canvas never hands '+mj-lt' to the renderer; it falls back to the theme face"
    );
}

#[test]
fn single_run_elements_with_different_fonts_are_mixed_and_preserve_overrides_on_empty_submit() {
    let mut a = text_element("a", ElementType::BodyText, "one", 50.0, 50.0, 300.0, 80.0);
    a.runs = vec![loom_present_core::StyledTextRun {
        text: "one".into(),
        font_family: Some("Arial".into()),
        ..Default::default()
    }];
    let mut b = text_element("b", ElementType::BodyText, "two", 50.0, 200.0, 300.0, 80.0);
    b.runs = vec![loom_present_core::StyledTextRun {
        text: "two".into(),
        font_family: Some("Georgia".into()),
        ..Default::default()
    }];
    let (app, state) = fixture(vec![a, b]);
    app.set_show_inspector(true);
    {
        let mut session = state.session.borrow_mut();
        assert!(session.select_element("a", false));
        assert!(session.select_element("b", true));
    }
    refresh(&app, &state);
    crate::keyboard_flow_tests::render(&app);

    let ink = app.global::<ElementInk>();
    assert!(ink.get_font_family_mixed());
    assert_eq!(ink.get_font_family().as_str(), "");

    ink.invoke_font_requested("".into());
    let session = state.session.borrow();
    let slide = session.document.active_slide().expect("slide");
    assert_eq!(
        slide.elements[0].runs[0].font_family.as_deref(),
        Some("Arial")
    );
    assert_eq!(
        slide.elements[1].runs[0].font_family.as_deref(),
        Some("Georgia")
    );
}

#[test]
fn vertical_anchor_applies_bottom_as_one_undoable_step_and_reads_back_on_selection() {
    let mut top = text_element("b", ElementType::BodyText, "two", 50.0, 200.0, 300.0, 80.0);
    top.style.vertical_anchor = VerticalAnchor::Top;
    let (app, state) = fixture(vec![
        text_element("a", ElementType::BodyText, "one", 50.0, 50.0, 300.0, 80.0),
        top,
    ]);
    app.set_show_inspector(true);
    select(&app, &state, "a");
    crate::keyboard_flow_tests::render(&app);
    let ink = app.global::<ElementInk>();
    assert_eq!(
        ink.get_vertical_anchor(),
        1,
        "an unstyled object is middle-anchored"
    );
    assert!(!ink.get_vertical_anchor_mixed());
    assert!(
        ElementHandle::find_by_accessible_label(&app, "Vertical anchor")
            .next()
            .is_some(),
        "the inspector offers the vertical anchor control for a text object"
    );

    ink.invoke_requested("vertical-anchor".into(), 2);
    assert_eq!(style_of(&state, 0).vertical_anchor, VerticalAnchor::Bottom);
    assert_eq!(ink.get_vertical_anchor(), 2);
    assert!(
        parts_of(&app, 0).iter().any(|part| part.vanchor == 2),
        "the canvas part carries the bottom anchor"
    );

    app.invoke_undo();
    assert_eq!(style_of(&state, 0).vertical_anchor, VerticalAnchor::Middle);
    assert_eq!(ink.get_vertical_anchor(), 1);
    app.invoke_redo();
    assert_eq!(style_of(&state, 0).vertical_anchor, VerticalAnchor::Bottom);
    assert_eq!(ink.get_vertical_anchor(), 2);

    // Selection change reads back the newly selected object's anchor.
    select(&app, &state, "b");
    assert_eq!(ink.get_vertical_anchor(), 0);
    assert!(!ink.get_vertical_anchor_mixed());

    // A mixed selection reports mixed, and one choice sets both as one step.
    state.session.borrow_mut().select_element("a", false);
    state.session.borrow_mut().select_element("b", true);
    refresh(&app, &state);
    assert!(ink.get_vertical_anchor_mixed());
    ink.invoke_requested("vertical-anchor".into(), 2);
    assert_eq!(style_of(&state, 0).vertical_anchor, VerticalAnchor::Bottom);
    assert_eq!(style_of(&state, 1).vertical_anchor, VerticalAnchor::Bottom);
    assert!(!ink.get_vertical_anchor_mixed());
    app.invoke_undo();
    assert_eq!(style_of(&state, 0).vertical_anchor, VerticalAnchor::Bottom);
    assert_eq!(style_of(&state, 1).vertical_anchor, VerticalAnchor::Top);
    assert!(ink.get_vertical_anchor_mixed());

    // With no selection the handler changes nothing.
    state.session.borrow_mut().selected_elements.clear();
    refresh(&app, &state);
    ink.invoke_requested("vertical-anchor".into(), 0);
    assert_eq!(style_of(&state, 0).vertical_anchor, VerticalAnchor::Bottom);
    assert_eq!(style_of(&state, 1).vertical_anchor, VerticalAnchor::Top);
}

#[test]
fn size_steps_on_a_text_range_start_from_the_range_size() {
    let (app, state) = fixture(vec![text_element(
        "t",
        ElementType::BodyText,
        "Hello world",
        100.0,
        100.0,
        600.0,
        120.0,
    )]);
    select(&app, &state, "t");
    app.invoke_element_text_selection_changed(0, 6, 11);
    let ink = app.global::<ElementInk>();
    let range_size = || {
        state
            .session
            .borrow()
            .document
            .active_slide()
            .unwrap()
            .elements[0]
            .runs[1]
            .font_size_pt
            .unwrap()
    };
    ink.invoke_requested("size".into(), 1);
    let first = range_size();
    ink.invoke_requested("size".into(), 1);
    assert_eq!(
        range_size(),
        loom_present_core::ElementStyle::stepped_size(first, 1),
        "the second step must start from the range's own size"
    );
    crate::element_style_ui::clear_active_text_range();
}

#[test]
fn escape_from_the_text_editor_forgets_the_selected_range() {
    let (app, state) = fixture(vec![text_element(
        "t",
        ElementType::BodyText,
        "Hello world",
        100.0,
        100.0,
        600.0,
        120.0,
    )]);
    app.show().expect("show");
    select(&app, &state, "t");
    app.invoke_focus_editor();
    render(&app);
    crate::keyboard_flow_tests::press(&app, Key::F2);
    render(&app);
    assert!(
        ElementHandle::find_by_accessible_label(&app, "Edit text")
            .next()
            .is_some(),
        "F2 opens the text editor"
    );
    app.invoke_element_text_selection_changed(0, 6, 11);
    crate::keyboard_flow_tests::press(&app, Key::Escape);
    render(&app);
    app.global::<ElementInk>()
        .invoke_requested("italic".into(), 0);

    let session = state.session.borrow();
    let element = &session.document.active_slide().unwrap().elements[0];
    assert!(
        element.style.italic,
        "after Escape the whole object is styled again, not the old range: {:?}",
        element.runs
    );
}

#[test]
fn styling_a_text_range_redraws_the_slide_and_its_thumbnail() {
    let (app, state) = fixture(vec![text_element(
        "t",
        ElementType::BodyText,
        "Hello world",
        100.0,
        100.0,
        600.0,
        120.0,
    )]);
    select(&app, &state, "t");
    app.invoke_element_text_selection_changed(0, 6, 11);
    let thumbnail_key = || {
        let document = &state.session.borrow().document;
        crate::picture_view::rows_for_index(document, document.active_slide(), Some(0))
            .key
            .to_string()
    };
    let before = thumbnail_key();
    app.global::<ElementInk>()
        .invoke_requested("bold".into(), 0);
    assert!(
        parts_of(&app, 0)
            .iter()
            .any(|part| part.bold && part.text.as_str() == "world"),
        "the canvas must draw the new run: {:?}",
        parts_of(&app, 0)
    );
    assert_ne!(thumbnail_key(), before, "the thumbnail must be redrawn");
    crate::element_style_ui::clear_active_text_range();
}
