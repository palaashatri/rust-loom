//! Keyboard-only operation of Present: menus, palette, toolbar, theme chooser,
//! Save Changes, the slide editor and the slideshow. Every step sends real key
//! events through `Window::dispatch_event`, so Slint's own focus handling and
//! key bubbling decide the result. Focus is read from the window, then matched
//! to the named accessibility element under it.

use super::*;
use i_slint_backend_testing::{AccessibleRole, ElementHandle, ElementRoot};
use loom_test_support::capture::{set_platform, snapshot_component};
use slint::platform::{Key, WindowEvent};
use slint::private_unstable_api::re_exports::{ItemWeak, WindowInner};

const WIDTH: f32 = 1280.0;
const HEIGHT: f32 = 800.0;

/// Where keyboard focus is: its accessible name, role and window rectangle.
#[derive(Clone, Debug)]
struct Stop {
    name: String,
    role: Option<AccessibleRole>,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    visible: bool,
    /// The focused item is the named control itself: same rectangle, not a surface around it.
    matched: bool,
}

impl Stop {
    fn on_screen(&self) -> bool {
        self.visible
            && self.w > 0.0
            && self.h > 0.0
            && self.x >= -0.5
            && self.y >= -0.5
            && self.x + self.w <= WIDTH + 0.5
            && self.y + self.h <= HEIGHT + 0.5
    }
}

pub(super) struct Session {
    pub(super) app: PresentApp,
    pub(super) state: Rc<GuiState>,
    pub(super) actions: Rc<RefCell<Vec<String>>>,
}

pub(super) fn launched_with(dialogs: Rc<dyn FileDialogService>) -> Session {
    set_platform();
    let app = PresentApp::new().expect("create PresentApp");
    window_chrome::install(&app);
    let session = sample_session();
    let menu = Rc::new(NativeMenuBar::new());
    let state = Rc::new(GuiState {
        last_saved: RefCell::new(session.document.clone()),
        // The saved baseline starts as the opened deck, as at launch: its transitions
        // are part of the deck, so an untouched sample is not treated as edited.
        last_saved_transitions: RefCell::new(session.transitions.clone()),
        session: RefCell::new(session),
        pending_replacement: Cell::new(None),
        selected_element: Cell::new(0),
        inspector_available: Cell::new(true),
        save_path: RefCell::new(None),
        dialogs,
        deck_filter: FileFilter::new("Loom Present deck", ["loomdeck"]).expect("filter"),
        pdf_filter: FileFilter::new("PDF document", ["pdf"]).expect("filter"),
        menu_service: Some(menu.clone()),
        drag_state: RefCell::new(DragState::default()),
    });
    app.window().set_size(slint::PhysicalSize::new(1280, 800));
    configure_responsive_width(&app, 1280);
    wire_app_callbacks(&app, &state);
    wire_close_guard(&app, &state);
    menu.install_menu_bar(&build_present_menu_bar())
        .expect("install menu bar");
    local_menu::wire_keyboard(&app);
    let actions = Rc::new(RefCell::new(Vec::new()));
    let seen = actions.clone();
    app.on_local_menu_action(move |id| seen.borrow_mut().push(id.to_string()));
    wire_palette(&app);
    state
        .session
        .borrow_mut()
        .select_element("cover-title", false);
    refresh_without_recovery(&app, &state);
    local_menu::sync(&app, &menu).expect("project menu");
    render(&app);
    focus_editor_at_launch(&app);
    render(&app);
    Session {
        app,
        state,
        actions,
    }
}

pub(super) fn launched() -> Session {
    launched_with(Rc::new(loom_desktop::ScriptedFileDialogs::default()))
}

fn record_test_recovery(directory: &std::path::Path, payload: &[u8]) {
    let mut recovery = loom_production::snapshot::SnapshotRecovery::open_at(directory)
        .expect("open test recovery");
    recovery
        .record("test recovery", payload.to_vec())
        .expect("record test recovery");
    drop(recovery);
    let recovery = loom_production::snapshot::SnapshotRecovery::open_at(directory)
        .expect("reopen test recovery");
    crate::PRESENT_RECOVERY.with(|slot| *slot.borrow_mut() = Some(recovery));
}

pub(super) fn read_test_recovery(directory: &std::path::Path) -> Option<Vec<u8>> {
    loom_production::snapshot::SnapshotRecovery::open_at(directory)
        .expect("read test recovery")
        .restored_payload()
        .map(ToOwned::to_owned)
}

pub(super) struct RecoveryScratch(std::path::PathBuf);

impl RecoveryScratch {
    fn new(payload: &[u8]) -> Self {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock after Unix epoch")
            .as_nanos();
        let directory = std::env::temp_dir().join(format!(
            "loom-present-import-recovery-{}-{stamp}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).expect("create test recovery directory");
        record_test_recovery(&directory, payload);
        Self(directory)
    }

    pub(super) fn new_checkpoint(payload: &[u8]) -> Self {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock after Unix epoch")
            .as_nanos();
        let directory = std::env::temp_dir().join(format!(
            "loom-present-import-recovery-{}-{stamp}",
            std::process::id()
        ));
        std::fs::create_dir_all(&directory).expect("create test recovery directory");
        let mut recovery = loom_production::snapshot::SnapshotRecovery::open_at(&directory)
            .expect("open test recovery");
        recovery
            .checkpoint("loom.present/1", payload.to_vec())
            .expect("checkpoint test recovery");
        drop(recovery);
        let recovery = loom_production::snapshot::SnapshotRecovery::open_at(&directory)
            .expect("reopen test recovery");
        crate::PRESENT_RECOVERY.with(|slot| *slot.borrow_mut() = Some(recovery));
        Self(directory)
    }

    pub(super) fn directory(&self) -> &std::path::Path {
        &self.0
    }
}

impl Drop for RecoveryScratch {
    fn drop(&mut self) {
        crate::PRESENT_RECOVERY.with(|slot| drop(slot.borrow_mut().take()));
        table_actions::PENDING_PPTX_IMPORT.with(|slot| drop(slot.borrow_mut().take()));
        recovery_deferred::invalidate();
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub(super) fn make_unreadable_pending_import(path: std::path::PathBuf, bytes: Vec<u8>) {
    table_actions::PENDING_PPTX_IMPORT.with(|slot| {
        *slot.borrow_mut() = Some(table_actions::PendingPptxImport {
            path,
            session: sample_session(),
            warnings: vec!["SmartArt diagrams will be skipped".into()],
            kept: Some(startup_recovery::KeptDraft {
                name: "Unreadable recovered draft".into(),
                bytes,
                readable: false,
            }),
            preserved_path: None,
            cancel_must_checkpoint_visible_session: false,
        });
    });
    recovery_deferred::hold_for_import_warning();
}

fn unique_kept_draft_name(label: &str) -> String {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock after Unix epoch")
        .as_nanos();
    format!("{label} {}-{stamp}", std::process::id())
}

fn name_pending_kept_draft(name: String) {
    table_actions::PENDING_PPTX_IMPORT.with(|slot| {
        slot.borrow_mut()
            .as_mut()
            .and_then(|pending| pending.kept.as_mut())
            .expect("pending kept draft")
            .name = name;
    });
}

fn find_preserved_test_draft(name: &str, extension: &str) -> std::path::PathBuf {
    let directory = startup_recovery::kept_drafts_directory().expect("test kept-draft folder");
    std::fs::read_dir(directory)
        .expect("read test kept-draft folder")
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .find(|path| {
            path.file_name()
                .is_some_and(|file_name| file_name.to_string_lossy().starts_with(name))
                && path.extension().is_some_and(|value| value == extension)
        })
        .unwrap_or_else(|| panic!("no .{extension} draft was preserved"))
}

pub(super) fn render(app: &PresentApp) {
    let _ = snapshot_component(app, WIDTH, HEIGHT, 1.0).expect("render");
}

pub(super) fn key_down(app: &PresentApp, text: impl Into<SharedString>) {
    app.window()
        .dispatch_event(WindowEvent::KeyPressed { text: text.into() });
}

pub(super) fn key_up(app: &PresentApp, text: impl Into<SharedString>) {
    app.window()
        .dispatch_event(WindowEvent::KeyReleased { text: text.into() });
}

pub(super) fn tap(app: &PresentApp, text: impl Into<SharedString>) {
    let text = text.into();
    key_down(app, text.clone());
    key_up(app, text);
    render(app);
}

pub(super) fn press(app: &PresentApp, key: Key) {
    tap(app, SharedString::from(key));
}

pub(super) fn chord(app: &PresentApp, modifiers: &[Key], text: &str) {
    for m in modifiers {
        key_down(app, SharedString::from(*m));
    }
    tap(app, text);
    for m in modifiers.iter().rev() {
        key_up(app, SharedString::from(*m));
    }
}

fn ctrl(app: &PresentApp, text: &str) {
    chord(app, &[Key::Control], text);
}

fn alt(app: &PresentApp, letter: &str) {
    chord(app, &[Key::Alt], letter);
}

fn shift_key(app: &PresentApp, key: Key) {
    chord(app, &[Key::Shift], &String::from(char::from(key)));
}

fn type_text(app: &PresentApp, text: &str) {
    for c in text.chars() {
        tap(app, c.to_string());
    }
}

fn tab(app: &PresentApp) {
    press(app, Key::Tab);
}

fn shift_tab(app: &PresentApp) {
    shift_key(app, Key::Tab);
}

pub(super) fn focus_weak(app: &PresentApp) -> ItemWeak {
    WindowInner::from_pub(app.window())
        .focus_item
        .borrow()
        .clone()
}

pub(super) fn same_focus(a: &ItemWeak, b: &ItemWeak) -> bool {
    match (a.upgrade(), b.upgrade()) {
        (Some(a), Some(b)) => a == b,
        (None, None) => true,
        _ => false,
    }
}

/// The focused item, described by the named accessible element whose
/// rectangle is closest to it (a FocusScope usually fills the control it
/// serves). An empty name means nothing under the focus is named.
fn stop(app: &PresentApp) -> Option<Stop> {
    let item = focus_weak(app).upgrade()?;
    let geometry = item.geometry();
    let origin = item.map_to_window(geometry.origin);
    let (cx, cy) = (
        origin.x + geometry.size.width / 2.0,
        origin.y + geometry.size.height / 2.0,
    );
    let mut best: Option<((f32, f32), ElementHandle)> = None;
    for element in app
        .root_element()
        .query_descendants()
        .match_predicate(|_| true)
        .find_all()
    {
        if element.accessible_label().is_none_or(|l| l.is_empty()) {
            continue;
        }
        let (p, s) = (element.absolute_position(), element.size());
        if !(cx >= p.x && cx <= p.x + s.width && cy >= p.y && cy <= p.y + s.height) {
            continue;
        }
        let distance = (p.x - origin.x).abs()
            + (p.y - origin.y).abs()
            + (s.width - geometry.size.width).abs()
            + (s.height - geometry.size.height).abs()
            // Prefer a control over a caption that happens to share its rectangle.
            + if element.accessible_role() == Some(AccessibleRole::Text) { 0.5 } else { 0.0 };
        let score = (distance, s.width * s.height);
        if best.as_ref().is_none_or(|(b, _)| score < *b) {
            best = Some((score, element));
        }
    }
    let (name, role, matched) = best
        .map(|(_, e)| {
            let (p, s) = (e.absolute_position(), e.size());
            let matched = (p.x - origin.x).abs() < 1.0
                && (p.y - origin.y).abs() < 1.0
                && (s.width - geometry.size.width).abs() < 1.0
                && (s.height - geometry.size.height).abs() < 1.0;
            (
                e.accessible_label().unwrap().to_string(),
                e.accessible_role(),
                matched,
            )
        })
        .unwrap_or((String::new(), None, false));
    Some(Stop {
        name,
        role,
        x: origin.x,
        y: origin.y,
        w: geometry.size.width,
        h: geometry.size.height,
        visible: item.is_visible(),
        matched,
    })
}

pub(super) fn focus_name(app: &PresentApp) -> String {
    stop(app).map(|s| s.name).unwrap_or_default()
}

fn labels(app: &PresentApp) -> Vec<String> {
    app.get_local_menu_labels()
        .iter()
        .map(|l| l.to_string())
        .collect()
}

fn popup_labels(app: &PresentApp) -> Vec<String> {
    app.get_local_menu_popup_items()
        .iter()
        .map(|i| i.label.to_string())
        .collect()
}

fn selected_row(app: &PresentApp) -> String {
    let index = app.get_local_menu_popup_selected_index();
    app.get_local_menu_popup_items()
        .row_data(index as usize)
        .map(|i| i.label.to_string())
        .unwrap_or_default()
}

fn slide_count(s: &Session) -> usize {
    s.state.session.borrow().document.slides.len()
}

fn active_slide(s: &Session) -> usize {
    s.state.session.borrow().document.active_index
}

pub(super) fn tab_to(app: &PresentApp, name: &str) {
    let starting_focus = focus_weak(app);
    loop {
        if focus_name(app) == name {
            return;
        }
        tab(app);
        if same_focus(&focus_weak(app), &starting_focus) {
            panic!("Tab never reached {name:?}");
        }
    }
}

#[test]
fn alt_letters_open_every_menu_and_arrows_walk_them() {
    let s = launched();
    let page = focus_weak(&s.app);
    let menus = labels(&s.app);
    // On macOS the standard bar leads with the application menu (its Quit
    // command is supported now), shifting every document menu by one.
    let offset: i32 = if cfg!(target_os = "macos") { 1 } else { 0 };
    let expected_menus: Vec<&str> = if cfg!(target_os = "macos") {
        vec![
            "Loom Present",
            "File",
            "Edit",
            "View",
            "Insert",
            "Slide",
            "Format",
            "Arrange",
            "Help",
        ]
    } else {
        vec![
            "File", "Edit", "View", "Insert", "Slide", "Format", "Arrange", "Help",
        ]
    };
    assert_eq!(menus, expected_menus);

    for (index, letter) in [
        (0, "f"),
        (1, "e"),
        (2, "v"),
        (3, "i"),
        (4, "s"),
        (6, "a"),
        (7, "h"),
    ] {
        alt(&s.app, letter);
        assert_eq!(
            s.app.get_local_menu_open_index(),
            index as i32 + offset,
            "Alt+{letter}"
        );
        assert!(
            !popup_labels(&s.app).is_empty(),
            "{} has rows",
            menus[index + offset as usize]
        );
        press(&s.app, Key::Escape);
        assert_eq!(s.app.get_local_menu_open_index(), -1);
        assert!(
            same_focus(&focus_weak(&s.app), &page),
            "Escape returns to the slide editor"
        );
    }

    alt(&s.app, "f");
    let first = selected_row(&s.app);
    assert!(!first.is_empty());
    press(&s.app, Key::DownArrow);
    assert_ne!(selected_row(&s.app), first);
    press(&s.app, Key::UpArrow);
    assert_eq!(selected_row(&s.app), first);
    press(&s.app, Key::RightArrow);
    assert_eq!(s.app.get_local_menu_open_index(), 1 + offset);
    // Walk left past the first menu (the application menu on macOS) to wrap.
    for _ in 0..(2 + offset) {
        press(&s.app, Key::LeftArrow);
    }
    assert_eq!(
        s.app.get_local_menu_open_index(),
        7 + offset,
        "Left wraps to the last menu"
    );
    press(&s.app, Key::Escape);
    assert_eq!(slide_count(&s), 3, "walking menus changed nothing");
}

#[test]
fn f10_opens_and_closes_the_first_menu_and_enter_runs_a_row() {
    let s = launched();
    let page = focus_weak(&s.app);
    press(&s.app, Key::F10);
    assert_eq!(s.app.get_local_menu_open_index(), 0);
    press(&s.app, Key::F10);
    assert_eq!(s.app.get_local_menu_open_index(), -1, "F10 again closes");
    assert!(same_focus(&focus_weak(&s.app), &page));

    // Slide menu, New Slide: Alt+S, Enter runs the first enabled row.
    alt(&s.app, "s");
    assert_eq!(selected_row(&s.app), "New Slide");
    press(&s.app, Key::Return);
    assert_eq!(*s.actions.borrow(), ["slide.new"]);
    assert_eq!(s.app.get_local_menu_open_index(), -1);
    assert!(
        same_focus(&focus_weak(&s.app), &page),
        "focus is back on the slide editor"
    );
}

#[test]
fn menu_keys_do_nothing_while_a_modal_owns_the_keyboard() {
    let s = launched();
    s.app.invoke_open_palette();
    render(&s.app);
    alt(&s.app, "f");
    press(&s.app, Key::F10);
    assert_eq!(s.app.get_local_menu_open_index(), -1);
    assert!(s.app.get_palette_open());
}

#[test]
fn the_palette_ranks_word_starts_above_plain_substrings() {
    let s = launched();
    ctrl(&s.app, "k");
    type_text(&s.app, "ex");
    let labels: Vec<String> = s
        .app
        .get_palette_commands()
        .iter()
        .map(|item| item.label.to_string())
        .collect();
    let position = |label: &str| {
        labels
            .iter()
            .position(|found| found == label)
            .unwrap_or_else(|| panic!("{label:?} matches 'ex': {labels:?}"))
    };
    let add_text = position("Add Text");
    assert!(
        position("Export PDF") < add_text,
        "a prefix match: {labels:?}"
    );
    assert!(
        position("Start or Exit Slideshow") < add_text,
        "a word start beats a substring inside a word: {labels:?}"
    );
}

#[test]
fn ctrl_k_palette_runs_a_command_and_escape_closes_it_returning_focus() {
    let s = launched();
    let page = focus_weak(&s.app);
    ctrl(&s.app, "k");
    assert!(s.app.get_palette_open(), "Ctrl+K opens the palette");
    assert!(focus_name(&s.app).starts_with("Command palette"));
    type_text(&s.app, "add slide");
    assert!(s.app.get_palette_commands().row_count() > 0);
    press(&s.app, Key::Return);
    assert!(
        !s.app.get_palette_open(),
        "Enter runs the command and closes"
    );
    assert_eq!(slide_count(&s), 4, "the palette added a slide");
    assert!(
        same_focus(&focus_weak(&s.app), &page),
        "focus is back on the editor"
    );

    ctrl(&s.app, "k");
    press(&s.app, Key::DownArrow);
    press(&s.app, Key::Escape);
    assert!(!s.app.get_palette_open(), "Escape closes");
    assert!(same_focus(&focus_weak(&s.app), &page));
}

/// Put focus on the first toolbar item: the menu bar's last stop is followed by
/// the toolbar, so walk Tab from the menu bar.
fn focus_toolbar_item(app: &PresentApp, name: &str) {
    app.invoke_focus_editor();
    render(app);
    // Shift+Tab from the editor goes back through the slide strip and toolbar.
    for _ in 0..40 {
        if focus_name(app) == name && stop(app).is_some_and(|s| s.y < 100.0 && s.y > 36.0) {
            return;
        }
        shift_tab(app);
    }
    panic!("Shift+Tab never reached toolbar item {name:?}");
}

#[test]
fn toolbar_items_are_reachable_in_order_and_view_zoom_menus_work_by_keyboard() {
    let s = launched();
    focus_toolbar_item(&s.app, "View menu");
    let mut seen = vec![focus_name(&s.app)];
    for _ in 0..13 {
        tab(&s.app);
        seen.push(focus_name(&s.app));
    }
    assert_eq!(
        seen,
        [
            "View menu",
            "Zoom",
            "Add Slide",
            "Choose slide layout",
            "Media",
            "Choose media",
            "Text",
            "Shape",
            "Choose shape",
            "Play",
            "Format",
            "Animate",
            "Document",
            "More actions",
        ]
    );

    // View menu: Enter opens, Down moves to Speaker Notes, Enter toggles it.
    s.app.invoke_focus_editor();
    render(&s.app);
    let page = focus_weak(&s.app);
    focus_toolbar_item(&s.app, "View menu");
    press(&s.app, Key::Return);
    assert!(s.app.get_view_menu_open(), "Enter opens the View menu");
    press(&s.app, Key::DownArrow);
    press(&s.app, Key::Return);
    assert!(!s.app.get_view_menu_open(), "a row closes the menu");
    assert!(
        s.app.get_show_notes_drawer(),
        "Speaker Notes was toggled on"
    );
    assert!(
        same_focus(&focus_weak(&s.app), &page),
        "focus is back on the editor"
    );

    // Zoom menu: Down, Down, Enter picks 50%.
    focus_toolbar_item(&s.app, "Zoom");
    press(&s.app, Key::Return);
    assert!(s.app.get_zoom_menu_open());
    press(&s.app, Key::DownArrow);
    press(&s.app, Key::DownArrow);
    press(&s.app, Key::Return);
    assert_eq!(s.app.get_zoom_index(), 2, "50% chosen");

    // Escape closes either menu and returns focus to the item that opened it.
    focus_toolbar_item(&s.app, "View menu");
    press(&s.app, Key::Return);
    press(&s.app, Key::Escape);
    assert!(!s.app.get_view_menu_open());
    assert_eq!(
        focus_name(&s.app),
        "View menu",
        "focus returns to the trigger"
    );
    press(&s.app, Key::Tab);
    press(&s.app, Key::Return);
    assert!(s.app.get_zoom_menu_open());
    press(&s.app, Key::Escape);
    assert_eq!(focus_name(&s.app), "Zoom");
}

#[test]
fn inspector_tab_buttons_and_toolbar_commands_run_from_the_keyboard() {
    let s = launched();
    focus_toolbar_item(&s.app, "Add Slide");
    press(&s.app, Key::Return);
    assert_eq!(
        slide_count(&s),
        4,
        "Enter on the Add Slide item adds a slide"
    );

    focus_toolbar_item(&s.app, "Document");
    press(&s.app, Key::Return);
    assert_eq!(s.app.get_inspector_tab(), 2, "Document tab is showing");
    focus_toolbar_item(&s.app, "Animate");
    press(&s.app, Key::Return);
    assert_eq!(s.app.get_inspector_tab(), 1);
}

#[test]
fn a_typed_letter_closes_an_open_menu_instead_of_going_into_it() {
    let s = launched();
    let page = focus_weak(&s.app);
    alt(&s.app, "s");
    assert_eq!(
        s.app.get_local_menu_open_index(),
        // macOS leads with the application menu.
        if cfg!(target_os = "macos") { 5 } else { 4 },
        "the Slide menu is open"
    );
    tap(&s.app, "x");
    assert_eq!(
        s.app.get_local_menu_open_index(),
        -1,
        "a typed letter closes the menu"
    );
    assert!(
        same_focus(&focus_weak(&s.app), &page),
        "focus returns to the slide"
    );
    assert_eq!(slide_count(&s), 3, "nothing ran from the menu");
}

#[test]
fn escape_from_the_toolbar_returns_focus_to_the_slide() {
    let s = launched();
    let page = focus_weak(&s.app);
    focus_toolbar_item(&s.app, "Add Slide");
    press(&s.app, Key::Escape);
    assert!(
        same_focus(&focus_weak(&s.app), &page),
        "Escape returns focus to the slide, not the toolbar"
    );
}

#[test]
fn ctrl_shift_n_from_the_toolbar_moves_focus_to_the_new_slide() {
    let s = launched();
    let page = focus_weak(&s.app);
    focus_toolbar_item(&s.app, "Add Slide");
    chord(&s.app, &[Key::Control, Key::Shift], "N");
    assert_eq!(slide_count(&s), 4, "Ctrl+Shift+N adds a slide");
    assert!(
        same_focus(&focus_weak(&s.app), &page),
        "focus is on the new slide, not the toolbar"
    );
}

#[test]
fn after_a_slide_is_chosen_from_the_strip_tab_reaches_its_first_object() {
    let s = launched();
    let page = focus_weak(&s.app);
    tab_to(&s.app, "Slide 2 of 3, The creative system");
    press(&s.app, Key::Return);
    assert_eq!(
        active_slide(&s),
        1,
        "Enter on the thumbnail chooses slide 2"
    );
    assert!(
        same_focus(&focus_weak(&s.app), &page),
        "focus moves to the slide, not left on the thumbnail"
    );
    tab(&s.app);
    assert!(
        focus_name(&s.app).contains("Title: The creative system"),
        "Tab reaches the slide's first object, got {:?}",
        focus_name(&s.app)
    );
}

#[test]

fn f6_cycles_toolbar_inspector_strip_and_slide_and_shift_f6_goes_back() {
    let s = launched();
    s.app.set_show_inspector(true);
    let page = focus_weak(&s.app);
    press(&s.app, Key::F6);
    assert_eq!(
        focus_name(&s.app),
        "View menu",
        "F6 reaches the first toolbar item"
    );
    press(&s.app, Key::F6);
    assert_eq!(
        focus_name(&s.app),
        "Format Sections",
        "F6 again reaches the first control in the inspector"
    );
    press(&s.app, Key::F6);
    assert!(
        focus_name(&s.app).starts_with("Slide 1 of 3"),
        "F6 again reaches the slide strip, got {:?}",
        focus_name(&s.app)
    );
    press(&s.app, Key::F6);
    assert!(
        same_focus(&focus_weak(&s.app), &page),
        "F6 from the strip returns to the slide"
    );
    shift_key(&s.app, Key::F6);
    assert!(
        focus_name(&s.app).starts_with("Slide 1 of 3"),
        "Shift+F6 goes back to the strip, got {:?}",
        focus_name(&s.app)
    );
}

fn request_close(app: &PresentApp) {
    app.window().dispatch_event(WindowEvent::CloseRequested);
    render(app);
}

#[test]
fn import_warning_blocks_queued_and_direct_new_open_commands() {
    let directory = std::env::temp_dir().join(format!(
        "loom-present-import-command-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&directory);
    std::fs::create_dir_all(&directory).expect("create command fixture directory");
    let replacement_path = directory.join("replacement.loomdeck");
    let mut replacement = sample_session();
    replacement.document.title = "Different deck".into();
    let bytes = loom_present_core::save_presentation_session(&replacement)
        .expect("package replacement deck");
    std::fs::write(&replacement_path, bytes).expect("write replacement deck");
    let s = launched_with(Rc::new(loom_desktop::ScriptedFileDialogs::new(
        [Some(replacement_path)],
        [],
    )));
    let current = s.state.session.borrow().clone();
    let candidate_path = directory.join("lossy.pptx");
    make_unreadable_pending_import(candidate_path.clone(), b"unreadable draft".to_vec());
    s.app.set_pptx_import_warning_open(true);

    assert!(dispatch_command(&s.app, "file.new"));
    assert!(dispatch_command(&s.app, "file.open"));
    // Native menu actions run this callback on the event loop after scheduling;
    // invoking it now models a menu command that was queued before the warning.
    dispatch_scheduled_menu_action(&s.app, "file.new");
    dispatch_scheduled_menu_action(&s.app, "file.open");
    s.app.invoke_new_deck();
    s.app.invoke_open_deck();

    assert!(crate::deck_guard::content_matches(
        &s.state.session.borrow().document,
        &current.document
    ));
    assert_eq!(
        table_actions::PENDING_PPTX_IMPORT
            .with(|slot| { slot.borrow().as_ref().map(|pending| pending.path.clone()) }),
        Some(candidate_path),
        "the queued startup candidate remains pending"
    );
    table_actions::PENDING_PPTX_IMPORT.with(|slot| drop(slot.borrow_mut().take()));
    recovery_deferred::invalidate();
    let _ = std::fs::remove_dir_all(directory);
}

#[test]
fn closing_with_a_startup_import_warning_preserves_recovery_bytes() {
    let bytes = b"unreadable recovery bytes";
    let recovery = RecoveryScratch::new(bytes);
    let s = launched();
    make_unreadable_pending_import(recovery.directory().join("lossy.pptx"), bytes.to_vec());
    s.app.set_pptx_import_warning_open(true);
    let jobs_before = recovery_deferred::JOBS.with(std::cell::Cell::get);
    s.app.invoke_recovery_flush();
    assert_eq!(
        recovery_deferred::JOBS.with(std::cell::Cell::get),
        jobs_before,
        "a deferred snapshot cannot start while the import choice is open"
    );
    assert_eq!(
        read_test_recovery(recovery.directory()),
        Some(bytes.to_vec())
    );

    request_close(&s.app);

    assert_eq!(
        read_test_recovery(recovery.directory()),
        Some(bytes.to_vec()),
        "closing before choosing must leave the recovery payload byte-for-byte intact"
    );
}

#[test]
fn cancelling_a_startup_import_then_editing_preserves_recovery_bytes() {
    let bytes = b"unreadable recovery bytes";
    let kept_name = unique_kept_draft_name("Cancel edit recovery");
    let _state_directory = crate::test_environment::StateDirectoryScratch::new();
    let recovery = RecoveryScratch::new(bytes);
    let s = launched();
    let current = s.state.session.borrow().clone();
    make_unreadable_pending_import(recovery.directory().join("lossy.pptx"), bytes.to_vec());
    name_pending_kept_draft(kept_name.clone());
    s.app.set_pptx_import_warning_open(true);

    s.app.invoke_pptx_import_cancel();
    assert!(!s.app.get_pptx_import_warning_open());
    assert_eq!(
        read_test_recovery(recovery.directory()),
        Some(bytes.to_vec()),
        "Cancel itself must not reset the recovery store"
    );
    assert!(crate::deck_guard::content_matches(
        &s.state.session.borrow().document,
        &current.document
    ));
    let quarantine = find_preserved_test_draft(&kept_name, "recovered");
    assert_eq!(std::fs::read(&quarantine).expect("read quarantine"), bytes);

    let jobs_before = recovery_deferred::JOBS.with(std::cell::Cell::get);
    s.app.invoke_add_slide();
    s.app.invoke_recovery_flush();
    assert!(
        recovery_deferred::JOBS.with(std::cell::Cell::get) > jobs_before,
        "an ordinary edit after Cancel can publish a recovery snapshot"
    );
    let updated = recovery_draft::payload(
        &s.state.session.borrow(),
        s.state.save_path.borrow().as_deref(),
    )
    .expect("serialize post-Cancel edit");
    crate::record_snapshot_recovery("presentation state", updated)
        .expect("write post-Cancel recovery snapshot");
    assert_ne!(
        read_test_recovery(recovery.directory()),
        Some(bytes.to_vec()),
        "the ordinary post-Cancel snapshot replaces the recovery entry"
    );
    assert_eq!(
        std::fs::read(&quarantine).expect("read quarantine after recovery flush"),
        bytes,
        "the exact unreadable bytes remain recoverable after later writes"
    );
}

#[test]
fn normal_cancel_stays_open_if_recovery_service_is_unusable() {
    let bytes = b"existing recovery bytes";
    let _state_directory = crate::test_environment::StateDirectoryScratch::new();
    let recovery = RecoveryScratch::new_checkpoint(bytes);
    let s = launched();
    make_unreadable_pending_import(recovery.directory().join("lossy.pptx"), bytes.to_vec());
    s.app.set_pptx_import_warning_open(true);

    let lock_path = recovery.directory().join(".checkpoint.lock");
    std::fs::remove_file(&lock_path).expect("remove idle recovery lock file");
    std::fs::create_dir(&lock_path).expect("obstruct the real recovery lock path");

    s.app.invoke_pptx_import_cancel();

    assert!(s.app.get_pptx_import_warning_open());
    assert!(s
        .app
        .get_status_left()
        .contains("Cancel not completed: current presentation recovery could not be secured"));
    assert!(table_actions::PENDING_PPTX_IMPORT.with(|slot| slot.borrow().is_some()));

    std::fs::remove_dir(&lock_path).expect("release recovery lock obstruction");
    assert_eq!(
        read_test_recovery(recovery.directory()),
        Some(bytes.to_vec()),
        "normal Cancel must leave the prior recovery bytes untouched"
    );
}

#[test]
fn cancelling_a_startup_import_then_closing_preserves_recovery_bytes() {
    let bytes = b"unreadable recovery bytes";
    let kept_name = unique_kept_draft_name("Cancel close recovery");
    let _state_directory = crate::test_environment::StateDirectoryScratch::new();
    let recovery = RecoveryScratch::new(bytes);
    let s = launched();
    let current = s.state.session.borrow().clone();
    make_unreadable_pending_import(recovery.directory().join("lossy.pptx"), bytes.to_vec());
    name_pending_kept_draft(kept_name.clone());
    s.app.set_pptx_import_warning_open(true);

    s.app.invoke_pptx_import_cancel();
    assert!(!s.app.get_pptx_import_warning_open());
    assert_eq!(
        read_test_recovery(recovery.directory()),
        Some(bytes.to_vec())
    );
    assert!(crate::deck_guard::content_matches(
        &s.state.session.borrow().document,
        &current.document
    ));
    let quarantine = find_preserved_test_draft(&kept_name, "recovered");
    request_close(&s.app);

    assert_eq!(
        std::fs::read(&quarantine).expect("read quarantine after close"),
        bytes,
        "a clean close after Cancel leaves the unreadable bytes recoverable"
    );
    assert_eq!(
        read_test_recovery(recovery.directory()),
        None,
        "the cleanly closed live session can clear its recovery entry"
    );
}

#[test]
fn continuing_a_startup_import_quarantines_recovery_before_replacement() {
    let bytes = b"unreadable recovery bytes";
    let kept_name = unique_kept_draft_name("Continue recovery");
    let _state_directory = crate::test_environment::StateDirectoryScratch::new();
    let recovery = RecoveryScratch::new(bytes);
    let s = launched();
    let mut candidate = sample_session();
    candidate.document.title = "Imported candidate".into();
    make_unreadable_pending_import(recovery.directory().join("lossy.pptx"), bytes.to_vec());
    name_pending_kept_draft(kept_name.clone());
    table_actions::PENDING_PPTX_IMPORT.with(|slot| {
        slot.borrow_mut().as_mut().expect("pending import").session = candidate.clone();
    });
    s.app.set_pptx_import_warning_open(true);

    s.app.invoke_pptx_import_continue();

    assert!(!s.app.get_pptx_import_warning_open());
    assert!(crate::deck_guard::content_matches(
        &s.state.session.borrow().document,
        &candidate.document
    ));
    assert!(s
        .app
        .get_status_left()
        .contains("Import completed with losses: SmartArt diagrams will be skipped"));
    let quarantine = find_preserved_test_draft(&kept_name, "recovered");
    assert_eq!(
        std::fs::read(quarantine).expect("read preserved recovery bytes"),
        bytes
    );
    assert_eq!(
        read_test_recovery(recovery.directory())
            .and_then(|bytes| recovery_draft::read(&bytes).ok())
            .map(|(_, recovered)| recovered.document.title),
        Some(candidate.document.title.clone()),
        "the accepted candidate is checkpointed before the warning is released"
    );
}

#[test]
fn cancel_stays_open_after_import_checkpoint_failure_until_visible_deck_is_recoverable() {
    let bytes = b"unreadable recovery bytes";
    let kept_name = unique_kept_draft_name("Failed import checkpoint");
    let _state_directory = crate::test_environment::StateDirectoryScratch::new();
    let recovery = RecoveryScratch::new_checkpoint(bytes);
    let s = launched();
    let current = s.state.session.borrow().clone();
    let candidate_path = recovery.directory().join("lossy.pptx");
    let mut candidate = sample_session();
    candidate.document.title = "Imported candidate".into();
    make_unreadable_pending_import(candidate_path.clone(), bytes.to_vec());
    name_pending_kept_draft(kept_name.clone());
    table_actions::PENDING_PPTX_IMPORT.with(|slot| {
        slot.borrow_mut().as_mut().expect("pending import").session = candidate;
    });
    s.app.set_pptx_import_warning_open(true);

    // SnapshotRecovery scopes its lock to each operation, so replacing the
    // unused lock file with a directory makes the real service fail at lock
    // open without removing a lock held by the test.
    let lock_path = recovery.directory().join(".checkpoint.lock");
    std::fs::remove_file(&lock_path).expect("remove idle recovery lock file");
    std::fs::create_dir(&lock_path).expect("obstruct the real recovery lock path");
    assert!(lock_path.is_dir(), "the lock obstruction is in place");

    s.app.invoke_pptx_import_continue();

    assert!(s.app.get_pptx_import_warning_open());
    assert!(s.app.get_status_left().contains("Import not completed"));
    assert!(crate::deck_guard::content_matches(
        &s.state.session.borrow().document,
        &current.document
    ));
    let quarantine = find_preserved_test_draft(&kept_name, "recovered");
    assert_eq!(
        std::fs::read(&quarantine).expect("read quarantined bytes"),
        bytes
    );

    std::fs::remove_dir(&lock_path).expect("temporarily release recovery lock obstruction");
    assert_eq!(
        read_test_recovery(recovery.directory()),
        Some(bytes.to_vec()),
        "a failed acceptance leaves the original recovery bytes on disk"
    );
    std::fs::remove_file(&lock_path).expect("remove idle recovery lock file");
    std::fs::create_dir(&lock_path).expect("restore recovery lock obstruction");

    s.app.invoke_pptx_import_cancel();

    assert!(s.app.get_pptx_import_warning_open());
    assert!(s.app.get_status_left().contains("Cancel not completed"));
    assert_eq!(
        table_actions::PENDING_PPTX_IMPORT
            .with(|slot| slot.borrow().as_ref().map(|pending| pending.path.clone())),
        Some(candidate_path.clone()),
        "Cancel keeps the warning pending while recovery cannot cover the visible deck"
    );

    std::fs::remove_dir(&lock_path).expect("release recovery lock obstruction");
    s.app.invoke_pptx_import_cancel();

    assert!(!s.app.get_pptx_import_warning_open());
    assert!(table_actions::PENDING_PPTX_IMPORT.with(|slot| slot.borrow().is_none()));
    let recovered =
        read_test_recovery(recovery.directory()).expect("Cancel leaves a usable recovery snapshot");
    let (draft, recovered_session) =
        recovery_draft::read(&recovered).expect("decode visible-deck recovery");
    assert_eq!(draft.source, None);
    assert!(crate::deck_guard::content_matches(
        &recovered_session.document,
        &current.document
    ));
    assert_eq!(
        std::fs::read(&quarantine).expect("read final quarantine"),
        bytes
    );
}

#[test]
fn continue_keeps_candidate_and_session_when_recovery_quarantine_fails() {
    let bytes = b"unreadable recovery bytes";
    let kept_name = unique_kept_draft_name("Continue failed recovery");
    let _state_directory = crate::test_environment::StateDirectoryScratch::new();
    let recovery = RecoveryScratch::new(bytes);
    let s = launched();
    let current = s.state.session.borrow().clone();
    let candidate_path = recovery.directory().join("lossy.pptx");
    let missing_quarantine = recovery.directory().join("missing.recovered");
    let mut candidate = sample_session();
    candidate.document.title = "Imported candidate".into();
    make_unreadable_pending_import(candidate_path.clone(), bytes.to_vec());
    name_pending_kept_draft(kept_name);
    table_actions::PENDING_PPTX_IMPORT.with(|slot| {
        let mut pending = slot.borrow_mut();
        let pending = pending.as_mut().expect("pending import");
        pending.session = candidate;
        pending.preserved_path = Some(missing_quarantine);
    });
    s.app.set_pptx_import_warning_open(true);

    s.app.invoke_pptx_import_continue();

    assert!(s.app.get_pptx_import_warning_open());
    assert!(s.app.get_status_left().contains("Import not completed"));
    assert_eq!(
        table_actions::PENDING_PPTX_IMPORT
            .with(|slot| { slot.borrow().as_ref().map(|pending| pending.path.clone()) }),
        Some(candidate_path),
        "the candidate stays pending until recovery bytes are preserved"
    );
    assert!(crate::deck_guard::content_matches(
        &s.state.session.borrow().document,
        &current.document
    ));
    assert_eq!(
        read_test_recovery(recovery.directory()),
        Some(bytes.to_vec()),
        "a failed quarantine must leave the recovery entry untouched"
    );
}

#[test]
fn cancel_keeps_the_warning_open_when_quarantine_verification_fails() {
    let bytes = b"unreadable recovery bytes";
    let recovery = RecoveryScratch::new(bytes);
    let s = launched();
    let current = s.state.session.borrow().clone();
    let candidate_path = recovery.directory().join("lossy.pptx");
    let missing_quarantine = recovery.directory().join("missing.recovered");
    make_unreadable_pending_import(candidate_path.clone(), bytes.to_vec());
    table_actions::PENDING_PPTX_IMPORT.with(|slot| {
        slot.borrow_mut()
            .as_mut()
            .expect("pending import")
            .preserved_path = Some(missing_quarantine);
    });
    s.app.set_pptx_import_warning_open(true);

    s.app.invoke_pptx_import_cancel();

    assert!(s.app.get_pptx_import_warning_open());
    assert!(s.app.get_status_left().contains("Cancel not completed"));
    assert_eq!(
        table_actions::PENDING_PPTX_IMPORT
            .with(|slot| { slot.borrow().as_ref().map(|pending| pending.path.clone()) }),
        Some(candidate_path),
        "the import candidate remains available for another choice"
    );
    assert!(crate::deck_guard::content_matches(
        &s.state.session.borrow().document,
        &current.document
    ));
    assert_eq!(
        read_test_recovery(recovery.directory()),
        Some(bytes.to_vec())
    );
}

#[test]
fn save_changes_traps_tab_defaults_to_save_and_escape_cancels() {
    let s = launched();
    let page = focus_weak(&s.app);
    press(&s.app, Key::Delete);
    assert_eq!(
        s.state.session.borrow().document.slides[0].elements.len(),
        1
    );
    request_close(&s.app);
    assert!(
        s.app.get_save_changes_open(),
        "closing a dirty deck asks first"
    );
    assert_eq!(
        focus_name(&s.app),
        "Save and close",
        "the primary button has focus"
    );

    let mut order = Vec::new();
    for _ in 0..6 {
        tab(&s.app);
        order.push(focus_name(&s.app));
    }
    assert_eq!(
        order,
        [
            "Cancel",
            "Discard",
            "Save and close",
            "Cancel",
            "Discard",
            "Save and close"
        ]
    );
    shift_tab(&s.app);
    assert_eq!(focus_name(&s.app), "Discard");
    shift_tab(&s.app);
    assert_eq!(focus_name(&s.app), "Cancel");
    assert!(s.app.get_save_changes_open());

    press(&s.app, Key::Escape);
    assert!(
        !s.app.get_save_changes_open(),
        "Escape cancels from a button"
    );
    assert!(
        same_focus(&focus_weak(&s.app), &page),
        "focus returns to the editor"
    );

    // Enter on Cancel after one Shift+Tab from Save... Save is the default.
    request_close(&s.app);
    shift_tab(&s.app);
    shift_tab(&s.app);
    assert_eq!(focus_name(&s.app), "Cancel");
    press(&s.app, Key::Return);
    assert!(!s.app.get_save_changes_open());
    assert_eq!(
        s.state.session.borrow().document.slides[0].elements.len(),
        1,
        "nothing was discarded"
    );
}

#[test]
fn the_primary_button_names_what_it_does_when_replacing_and_when_closing() {
    let s = launched();
    press(&s.app, Key::Delete);
    s.app.invoke_new_deck();
    render(&s.app);
    assert!(s.app.get_save_changes_open(), "a new deck asks first");
    assert_eq!(
        focus_name(&s.app),
        "Save",
        "replacing the deck keeps the plain Save button"
    );
    press(&s.app, Key::Escape);

    request_close(&s.app);
    assert_eq!(
        focus_name(&s.app),
        "Save and close",
        "closing the window names the button for what it does"
    );
}

/// Presses and releases the pointer over object `index`, holding Shift when asked.
fn click_object(app: &PresentApp, index: usize, shift: bool) {
    let label = app
        .get_element_labels()
        .row_data(index)
        .expect("the object has a name")
        .to_string();
    let object = ElementHandle::find_by_accessible_label(app, &label)
        .next()
        .expect("the object is on screen");
    let (p, s) = (object.absolute_position(), object.size());
    let position = slint::LogicalPosition::new(p.x + s.width / 2.0, p.y + s.height / 2.0);
    if shift {
        key_down(app, SharedString::from(Key::Shift));
    }
    let button = slint::platform::PointerEventButton::Left;
    app.window()
        .dispatch_event(WindowEvent::PointerPressed { position, button });
    app.window()
        .dispatch_event(WindowEvent::PointerReleased { position, button });
    if shift {
        key_up(app, SharedString::from(Key::Shift));
    }
    render(app);
}

#[test]
fn a_click_selects_one_object_and_shift_click_adds_another() {
    let s = launched();
    click_object(&s.app, 1, false);
    assert_eq!(
        s.app.get_selection_count(),
        1,
        "a click selects the object it lands on"
    );
    assert_eq!(s.app.get_active_element_index(), 1);
    assert_eq!(
        bare(&focus_name(&s.app)),
        bare(&s.app.get_element_labels().row_data(1).unwrap()),
        "the clicked object takes keyboard focus"
    );

    click_object(&s.app, 0, true);
    assert_eq!(
        s.app.get_selection_count(),
        2,
        "shift-click adds the object to the selection rather than replacing it"
    );
}

#[test]
fn template_chooser_is_keyboard_complete_and_traps_tab() {
    let s = launched();
    let page = focus_weak(&s.app);
    // Reach it from the keyboard: Document tab, then New from Template.
    focus_toolbar_item(&s.app, "Document");
    press(&s.app, Key::Return);
    tab_to(&s.app, "New from Template...");
    press(&s.app, Key::Return);
    assert!(
        s.app.get_theme_chooser_open(),
        "Enter opens the template chooser"
    );
    assert_eq!(s.app.get_theme_selected(), 0);

    press(&s.app, Key::RightArrow);
    press(&s.app, Key::RightArrow);
    assert_eq!(s.app.get_theme_selected(), 2);
    press(&s.app, Key::LeftArrow);
    assert_eq!(s.app.get_theme_selected(), 1);
    press(&s.app, Key::DownArrow);
    assert_eq!(s.app.get_theme_category(), 1);
    press(&s.app, Key::UpArrow);
    assert_eq!(s.app.get_theme_category(), 0);

    // Tab walks Cancel and Create, then wraps to the chooser.
    let chooser = focus_weak(&s.app);
    let mut order = Vec::new();
    for _ in 0..3 {
        tab(&s.app);
        order.push(focus_name(&s.app));
    }
    assert_eq!(order[..2], ["Cancel", "Create Presentation"]);
    assert!(
        same_focus(&focus_weak(&s.app), &chooser),
        "Tab wrapped from Create back to the chooser"
    );
    shift_tab(&s.app);
    assert_eq!(
        focus_name(&s.app),
        "Create Presentation",
        "Shift+Tab wraps backwards"
    );
    assert!(s.app.get_theme_chooser_open());

    press(&s.app, Key::Escape);
    assert!(!s.app.get_theme_chooser_open(), "Escape cancels");
    assert!(
        same_focus(&focus_weak(&s.app), &page),
        "focus returns to the editor"
    );
}

#[test]
fn speaker_notes_drawer_is_reachable_editable_and_closable_without_a_pointer() {
    let s = launched();
    s.app.set_show_notes_drawer(true);
    render(&s.app);
    tab_to(&s.app, "Speaker notes");
    type_text(&s.app, "Remember the demo");
    assert_eq!(
        s.state.session.borrow().document.slides[0].speaker_notes,
        "Remember the demo"
    );
    // Tab leaves the notes instead of typing a tab character.
    tab(&s.app);
    assert_ne!(focus_name(&s.app), "Speaker notes");
    assert_eq!(
        s.state.session.borrow().document.slides[0].speaker_notes,
        "Remember the demo",
        "Tab did not type into the notes"
    );
    // The close button precedes the notes editor, so reverse through the
    // adjacent stops instead of cycling forward through the whole app.
    shift_tab(&s.app);
    assert_eq!(focus_name(&s.app), "Speaker notes");
    shift_tab(&s.app);
    assert_eq!(focus_name(&s.app), "Close speaker notes");
    press(&s.app, Key::Return);
    assert!(!s.app.get_show_notes_drawer(), "Enter closes the drawer");
}

#[test]
fn add_slide_edit_text_navigate_save_and_present_without_a_pointer() {
    let dir = std::env::temp_dir().join(format!("loom-present-keyboard-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let target = dir.join("keyboard.loomdeck");
    let dialogs = Rc::new(loom_desktop::ScriptedFileDialogs::new(
        [],
        [Some(target.clone())],
    ));
    let s = launched_with(dialogs);

    // Ctrl+Shift+N is the New Slide shortcut the Slide menu shows.
    chord(&s.app, &[Key::Control, Key::Shift], "N");
    assert_eq!(
        slide_count(&s),
        4,
        "Ctrl+Shift+N adds a slide, not a new deck"
    );
    assert_eq!(active_slide(&s), 3);
    press(&s.app, Key::PageUp);
    assert_eq!(active_slide(&s), 2, "Page Up goes to the previous slide");
    press(&s.app, Key::PageDown);
    assert_eq!(active_slide(&s), 3, "Page Down goes to the next slide");

    // Tab selects the first object, Enter edits its text in place.
    s.app.invoke_focus_editor();
    render(&s.app);
    press(&s.app, Key::Tab);
    assert_eq!(s.app.get_selection_count(), 1, "Tab selected an object");
    assert_eq!(s.app.get_active_element_index(), 0);
    press(&s.app, Key::Return);
    type_text(&s.app, "Typed by keyboard");
    press(&s.app, Key::Escape);
    let content = s.state.session.borrow().document.slides[3].elements[0]
        .content
        .clone();
    assert!(
        content.contains("Typed by keyboard"),
        "Enter then typing edited the title: {content:?}"
    );

    // Slide strip: Tab reaches each slide and Enter selects it.
    s.app.invoke_focus_editor();
    shift_key(&s.app, Key::Tab);
    tab_to(&s.app, "Slide 1 of 4, Create without compromise");
    press(&s.app, Key::Return);
    assert_eq!(active_slide(&s), 0, "Enter on a slide thumbnail selects it");

    // Save with Ctrl+S through the scripted dialog.
    s.app.invoke_focus_editor();
    ctrl(&s.app, "s");
    assert!(target.exists(), "Ctrl+S saved {}", target.display());

    // F5 starts the slideshow, Right advances, Escape leaves it.
    press(&s.app, Key::F5);
    assert!(s.app.get_is_preview_mode(), "F5 starts the slideshow");
    press(&s.app, Key::RightArrow);
    assert_eq!(active_slide(&s), 1, "Right advances the slideshow");
    press(&s.app, Key::LeftArrow);
    assert_eq!(active_slide(&s), 0);
    press(&s.app, Key::Escape);
    assert!(!s.app.get_is_preview_mode(), "Escape ends the slideshow");
    let _ = std::fs::remove_dir_all(&dir);
}

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
enum Part {
    Menu,
    Toolbar,
    Strip,
    Objects,
    Notes,
    Inspector,
}

/// A name without the "Selected " prefix the canvas adds to the selected object.
fn bare(name: &str) -> &str {
    name.strip_prefix("Selected ").unwrap_or(name)
}

/// Whether a focused item's name is one of the slide's objects.
fn is_object(app: &PresentApp, name: &str) -> bool {
    app.get_element_labels()
        .iter()
        .any(|label| bare(label.as_str()) == bare(name))
}

fn part_of(app: &PresentApp, stop: &Stop) -> Part {
    if is_object(app, &stop.name) {
        Part::Objects
    } else if stop.y < 36.0 {
        Part::Menu
    } else if stop.y < 90.0 {
        Part::Toolbar
    } else if stop.x >= 1000.0 {
        Part::Inspector
    } else if stop.x < 220.0 {
        Part::Strip
    } else {
        Part::Notes
    }
}

/// Within one row left to right, rows top to bottom.
fn reads_in_order(stops: &[&Stop]) -> bool {
    stops.windows(2).all(|w| {
        if (w[1].y - w[0].y).abs() < 6.0 {
            w[1].x > w[0].x
        } else {
            w[1].y > w[0].y
        }
    })
}

#[test]
fn tab_reaches_each_slide_object_in_order_then_leaves_the_slide() {
    let s = launched();
    let editor = focus_weak(&s.app);
    let names: Vec<String> = s
        .app
        .get_element_labels()
        .iter()
        .map(|label| bare(label.as_str()).to_string())
        .collect();
    assert!(names.len() >= 2, "the cover slide has several objects");
    for (index, name) in names.iter().enumerate() {
        tab(&s.app);
        assert!(
            !same_focus(&focus_weak(&s.app), &editor),
            "Tab {index} moved focus onto the object, not the slide surface"
        );
        assert_eq!(
            bare(&focus_name(&s.app)),
            name.as_str(),
            "Tab {index} focuses object {index}"
        );
    }
    tab(&s.app);
    assert!(
        !is_object(&s.app, &focus_name(&s.app)),
        "after the last object, Tab leaves the slide: {:?}",
        focus_name(&s.app)
    );
}

#[test]
fn tab_order_is_logical_named_visible_and_free_of_traps() {
    for (notes, inspector_tab) in [(false, 0), (true, 1), (false, 2)] {
        let s = launched();
        s.app.set_show_notes_drawer(notes);
        // The inspector starts closed; this test walks the full tab order, so
        // open it explicitly and keep its selected mode.
        s.app.set_show_inspector(true);
        s.app.set_inspector_tab(inspector_tab);
        render(&s.app);

        // One full cycle of Tab: from its first stop back to that stop.
        tab(&s.app);
        let first = focus_weak(&s.app);
        let mut steps = vec![(first.clone(), stop(&s.app).expect("the first stop"))];
        loop {
            tab(&s.app);
            let here = focus_weak(&s.app);
            if same_focus(&here, &first) {
                break;
            }
            assert!(steps.len() < 80, "Tab never came back to its first stop");
            steps.push((here, stop(&s.app).expect("a focused item")));
        }

        for (i, (item, st)) in steps.iter().enumerate() {
            assert!(
                !st.name.is_empty(),
                "stop {i} has no accessible name: {st:?}"
            );
            assert!(st.role.is_some(), "stop {i} has no role: {st:?}");
            assert!(
                st.on_screen(),
                "stop {i} {} is not on screen: {st:?}",
                st.name
            );
            assert!(
                st.matched,
                "stop {i} is a surface, not the control it is named for: {st:?}"
            );
            for (j, (other, _)) in steps.iter().enumerate().skip(i + 1) {
                assert!(
                    !same_focus(item, other),
                    "stops {i} and {j} are the same control"
                );
            }
        }

        // The cycle starts at the menu bar, the first thing a keyboard user meets:
        // menus, toolbar, slide list, the slide's objects, notes, then the inspector.
        let parts: Vec<Part> = steps.iter().map(|(_, st)| part_of(&s.app, st)).collect();
        let start = parts
            .iter()
            .position(|part| *part == Part::Menu)
            .expect("the menu bar is in the cycle");
        let mut blocks: Vec<(Part, Vec<&Stop>)> = Vec::new();
        for offset in 0..steps.len() {
            let index = (start + offset) % steps.len();
            let (part, st) = (parts[index], &steps[index].1);
            match blocks.last_mut() {
                Some((last, group)) if *last == part => group.push(st),
                _ => blocks.push((part, vec![st])),
            }
        }
        let order: Vec<Part> = blocks.iter().map(|(part, _)| *part).collect();
        let mut expected = vec![Part::Menu, Part::Toolbar, Part::Strip, Part::Objects];
        if notes {
            expected.push(Part::Notes);
        }
        expected.push(Part::Inspector);
        assert_eq!(order, expected, "regions in tab order: {blocks:#?}");
        for (part, group) in &blocks {
            if *part != Part::Strip {
                assert!(reads_in_order(group), "{part:?} order: {group:#?}");
            }
        }

        let names = |part: Part| -> Vec<String> {
            blocks
                .iter()
                .find(|(p, _)| *p == part)
                .map(|(_, group)| group.iter().map(|st| st.name.clone()).collect())
                .unwrap_or_default()
        };
        assert_eq!(
            names(Part::Menu),
            if cfg!(target_os = "macos") {
                vec![
                    "Loom Present",
                    "File",
                    "Edit",
                    "View",
                    "Insert",
                    "Slide",
                    "Format",
                    "Arrange",
                    "Help",
                ]
            } else {
                vec![
                    "File", "Edit", "View", "Insert", "Slide", "Format", "Arrange", "Help",
                ]
            }
        );
        assert_eq!(
            names(Part::Toolbar),
            [
                "View menu",
                "Zoom",
                "Add Slide",
                "Choose slide layout",
                "Media",
                "Choose media",
                "Text",
                "Shape",
                "Choose shape",
                "Play",
                "Format",
                "Animate",
                "Document",
                "More actions"
            ]
        );
        let strip = names(Part::Strip);
        assert_eq!(
            strip.len(),
            7,
            "three slides, Resize slide navigator, Add, Delete and Move Slide Down (Move Slide Up is disabled on the first slide): {strip:?}"
        );
        assert!(strip[0].starts_with("Slide 1"));
        assert!(strip.iter().any(|name| name == "Resize slide navigator"));
        assert_eq!(
            names(Part::Objects).len(),
            s.state.session.borrow().document.slides[0].elements.len(),
            "every object of the slide is a stop"
        );
    }
}

#[test]
fn compact_overflow_menu_opens_runs_a_command_and_escape_returns_to_the_editor() {
    let s = launched();
    s.app.set_overflow_toolbar(true);
    render(&s.app);
    let page = focus_weak(&s.app);
    focus_toolbar_item(&s.app, "More actions");
    press(&s.app, Key::Return);
    assert!(
        s.app.get_toolbar_overflow_open(),
        "Enter opens the overflow menu"
    );
    assert_eq!(
        focus_name(&s.app),
        "New from template",
        "focus starts on the first enabled command"
    );
    press(&s.app, Key::Escape);
    assert!(!s.app.get_toolbar_overflow_open(), "Escape closes it");
    assert!(
        same_focus(&focus_weak(&s.app), &page),
        "focus returns to the editor"
    );

    // A command in the menu runs from the keyboard and closes the menu.
    focus_toolbar_item(&s.app, "More actions");
    press(&s.app, Key::Return);
    press(&s.app, Key::Return);
    assert!(!s.app.get_toolbar_overflow_open());
    assert!(
        s.app.get_theme_chooser_open(),
        "Enter on New from template opened the chooser"
    );
    press(&s.app, Key::Escape);
    assert!(!s.app.get_theme_chooser_open());
}

#[test]
fn alt_letters_open_menus_while_editing_slide_text_without_typing_into_it() {
    let s = launched();
    s.app.invoke_focus_editor();
    render(&s.app);
    press(&s.app, Key::Return);
    type_text(&s.app, "Hi");
    alt(&s.app, "v");
    assert_eq!(
        s.app.get_local_menu_open_index(),
        // macOS leads with the application menu.
        if cfg!(target_os = "macos") { 3 } else { 2 },
        "Alt+V opens View while editing text"
    );
    press(&s.app, Key::Escape);
    let content = s.state.session.borrow().document.slides[0]
        .elements
        .iter()
        .map(|e| e.content.clone())
        .collect::<Vec<_>>()
        .join("|");
    assert!(
        content.contains("Hi") && !content.contains("Hiv"),
        "no letter was typed: {content}"
    );
}

#[test]
fn slide_reorder_table_and_chart_insertion_and_pptx_warning_work_from_the_keyboard() {
    let s = launched();
    let editor = focus_weak(&s.app);
    let first_id = s.state.session.borrow().document.slides[0].id.clone();
    assert_eq!(s.state.session.borrow().document.active_index, 0);

    // Move Slide Down and Move Slide Up via the Ctrl+K command palette.
    ctrl(&s.app, "k");
    type_text(&s.app, "move slide down");
    press(&s.app, Key::Return);
    assert_eq!(s.state.session.borrow().document.active_index, 1);
    assert_eq!(s.state.session.borrow().document.slides[1].id, first_id);

    ctrl(&s.app, "k");
    type_text(&s.app, "move slide up");
    press(&s.app, Key::Return);
    assert_eq!(s.state.session.borrow().document.active_index, 0);
    assert_eq!(s.state.session.borrow().document.slides[0].id, first_id);

    // Insert a table and paste a chart via the Ctrl+K command palette.
    let before_count = s.state.session.borrow().document.slides[0].elements.len();
    ctrl(&s.app, "k");
    type_text(&s.app, "insert table");
    press(&s.app, Key::Return);
    assert!(!s.app.get_palette_open());
    assert_eq!(
        s.state.session.borrow().document.slides[0].elements.len(),
        before_count + 1
    );
    assert_eq!(
        s.state.session.borrow().document.slides[0]
            .elements
            .last()
            .unwrap()
            .element_type,
        ElementType::Table
    );

    loom_clipboard::set_mock_clipboard_enabled(true);
    loom_clipboard::write_clipboard(&loom_clipboard::ClipboardData::from_chart(
        &loom_present_core::default_slide_chart(),
    ))
    .expect("write the chart to the mock clipboard");
    ctrl(&s.app, "k");
    type_text(&s.app, "chart from sheets");
    press(&s.app, Key::Return);
    loom_clipboard::set_mock_clipboard_enabled(false);
    assert_eq!(
        s.state.session.borrow().document.slides[0]
            .elements
            .last()
            .unwrap()
            .element_type,
        ElementType::Chart
    );

    // PPTX import warning dialog traps Tab, defaults to Cancel import, and Escape cancels.
    let log: Rc<RefCell<Vec<&'static str>>> = Rc::default();
    let (weak, seen) = (s.app.as_weak(), log.clone());
    s.app.on_pptx_import_cancel(move || {
        seen.borrow_mut().push("cancel");
        weak.upgrade().unwrap().set_pptx_import_warning_open(false);
    });
    let (weak, seen) = (s.app.as_weak(), log.clone());
    s.app.on_pptx_import_continue(move || {
        seen.borrow_mut().push("continue");
        weak.upgrade().unwrap().set_pptx_import_warning_open(false);
    });
    s.app
        .set_pptx_import_warning_message("SmartArt diagrams will be skipped.".into());
    s.app.set_pptx_import_warning_open(true);
    render(&s.app);
    assert_eq!(focus_name(&s.app), "Cancel");
    tab(&s.app);
    assert_eq!(focus_name(&s.app), "Continue Import");
    tab(&s.app);
    assert_eq!(focus_name(&s.app), "Cancel");
    press(&s.app, Key::Escape);
    assert_eq!(*log.borrow(), ["cancel"]);
    assert!(same_focus(&focus_weak(&s.app), &editor));
}
