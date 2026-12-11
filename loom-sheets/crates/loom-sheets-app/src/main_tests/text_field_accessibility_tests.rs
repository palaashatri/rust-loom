use super::*;
use i_slint_backend_testing::{AccessibleRole, ElementHandle};

const INTERACTIVE_ROLES: [AccessibleRole; 6] = [
    AccessibleRole::Button,
    AccessibleRole::TextInput,
    AccessibleRole::Checkbox,
    AccessibleRole::Combobox,
    AccessibleRole::Slider,
    AccessibleRole::Tab,
];

fn render(app: &SheetsApp) {
    let _ = snapshot_component(app, 1280.0, 800.0, 1.0).expect("render the accessibility tree");
}

fn test_app() -> SheetsApp {
    set_platform();
    let app = SheetsApp::new().expect("create SheetsApp");
    app.window().set_size(PhysicalSize::new(1280, 800));
    render(&app);
    app
}

/// The element that holds the whole window tree.
fn window_root(app: &SheetsApp) -> ElementHandle {
    // Elements with a type name that is not unique are probed; the root that
    // reaches the most descendants is the main-window content tree.
    [
        "Rectangle",
        "SheetsApp",
        "Window",
        "VerticalLayout",
        "FocusScope",
    ]
    .iter()
    .flat_map(|name| ElementHandle::find_by_element_type_name(app, name).collect::<Vec<_>>())
    .max_by_key(|candidate| candidate.query_descendants().find_all().len())
    .expect("root element")
}

/// Describe every interactive element that has no accessible name.
fn unnamed(app: &SheetsApp) -> Vec<String> {
    let root = window_root(app);
    let mut reached = 0;
    let mut bad = Vec::new();
    for role in INTERACTIVE_ROLES {
        for element in root
            .query_descendants()
            .match_accessible_role(role)
            .find_all()
        {
            reached += 1;
            if element
                .accessible_label()
                .unwrap_or_default()
                .trim()
                .is_empty()
            {
                bad.push(format!(
                    "{role:?} {:?} at {:?} size {:?}",
                    element.type_name(),
                    element.absolute_position(),
                    element.size()
                ));
            }
        }
    }
    assert!(reached > 5, "the walk must reach the toolbar controls");
    bad
}

#[test]
fn name_box_and_formula_bar_are_named_and_described_for_assistive_technology() {
    let app = test_app();
    for (label, description) in [
        (
            "Name box",
            "Type a cell address such as D50 or B2:C3 and press Enter",
        ),
        (
            "Formula bar",
            "Edit the selected cell's value or formula. Enter commits, Escape cancels",
        ),
    ] {
        let matches: Vec<_> = ElementHandle::find_by_accessible_label(&app, label).collect();
        assert_eq!(matches.len(), 1, "exactly one {label:?} in the tree");
        let field = &matches[0];
        assert_eq!(field.accessible_role(), Some(AccessibleRole::TextInput));
        assert_eq!(
            field.accessible_description().unwrap().as_str(),
            description
        );
    }
}

#[test]
fn every_interactive_element_has_an_accessible_name() {
    let app = test_app();
    let bad = unnamed(&app);
    assert!(bad.is_empty(), "unnamed (default view): {bad:#?}");

    app.set_show_inspector(true);
    for tab in [0, 1] {
        app.set_inspector_tab(tab);
        render(&app);
        let bad = unnamed(&app);
        assert!(bad.is_empty(), "unnamed (inspector tab {tab}): {bad:#?}");
    }

    app.set_palette_open(true);
    render(&app);
    let bad = unnamed(&app);
    assert!(bad.is_empty(), "unnamed (palette open): {bad:#?}");
    app.set_palette_open(false);

    app.set_welcome_open(true);
    render(&app);
    let bad = unnamed(&app);
    assert!(bad.is_empty(), "unnamed (welcome open): {bad:#?}");
    app.set_welcome_open(false);

    for kind in 1..=5 {
        app.set_toolbar_menu(kind);
        render(&app);
        let bad = unnamed(&app);
        assert!(
            bad.is_empty(),
            "unnamed (toolbar menu {kind} open): {bad:#?}"
        );
    }
    app.set_toolbar_menu(0);
    app.set_toolbar_overflow_open(true);
    render(&app);
    let bad = unnamed(&app);
    assert!(bad.is_empty(), "unnamed (More actions open): {bad:#?}");
}

/// Buttons on screen sharing a name, as `name xN at type@pos, ...`. Case is
/// folded and whitespace trimmed: assistive technology announces "Add Sheet"
/// and "Add sheet" indistinguishably, so they count as one shared name.
fn duplicate_buttons(app: &SheetsApp) -> Vec<String> {
    let mut places: std::collections::BTreeMap<String, Vec<String>> = Default::default();
    for el in window_root(app)
        .query_descendants()
        .match_accessible_role(AccessibleRole::Button)
        .find_all()
    {
        let name = el
            .accessible_label()
            .unwrap_or_default()
            .trim()
            .to_lowercase();
        let (pos, size) = (el.absolute_position(), el.size());
        let on_screen = size.width > 0.0
            && size.height > 0.0
            && pos.x >= 0.0
            && pos.y >= 0.0
            && pos.x + size.width <= 1280.0
            && pos.y + size.height <= 800.0;
        if on_screen && !name.is_empty() {
            places.entry(name).or_default().push(format!(
                "{:?} id={:?} at ({:.0},{:.0})",
                el.type_name(),
                el.id(),
                pos.x,
                pos.y
            ));
        }
    }
    places
        .iter()
        .filter(|(_, at)| at.len() > 1)
        .map(|(name, at)| format!("{name:?} x{} at {}", at.len(), at.join(", ")))
        .collect()
}

/// Two buttons on screen with the same name leave a screen-reader user unable
/// to tell them apart (the live macOS/Windows walks found "Add Sheet",
/// "Format", "Organize", "View", "Table" and "Close" shared), so the name of
/// each button in view must be unique in every state the unnamed-elements
/// walk covers. Mirrors Writer's
/// `no_two_buttons_on_screen_share_an_accessible_name`.
#[test]
fn no_two_buttons_on_screen_share_an_accessible_name() {
    let app = test_app();
    let mut failures = Vec::new();
    let mut check = |state: &str| {
        let duplicates = duplicate_buttons(&app);
        if !duplicates.is_empty() {
            failures.push(format!("{state}: {}", duplicates.join("; ")));
        }
    };

    check("default view");

    app.set_show_inspector(true);
    for tab in [0, 1] {
        app.set_inspector_tab(tab);
        render(&app);
        check(&format!("inspector tab {tab}"));
    }

    app.set_palette_open(true);
    render(&app);
    check("palette open");
    app.set_palette_open(false);

    app.set_welcome_open(true);
    render(&app);
    check("welcome open");
    app.set_welcome_open(false);

    for kind in 1..=5 {
        app.set_toolbar_menu(kind);
        render(&app);
        check(&format!("toolbar menu {kind} open"));
    }
    app.set_toolbar_menu(0);
    app.set_toolbar_overflow_open(true);
    render(&app);
    check("More actions open");

    assert!(
        failures.is_empty(),
        "buttons on screen share a name:\n{}",
        failures.join("\n")
    );
}
