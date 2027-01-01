//! Password journeys for Sheets (#150): opening a protected XLSX, setting and
//! removing a workbook password, and what the recovery store holds meanwhile.

use super::*;
use crate::open_operations::{self, request_replacement_after_dialog, PendingReplacement};
use crate::password_prompt;
use crate::PasswordState;
use loom_desktop::NativeMenuBar;
use loom_sheets_core::xlsx::export_protected_xlsx;
use std::cell::RefCell;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Once;
use std::time::{Duration, Instant};

static NEXT_FIXTURE: AtomicU64 = AtomicU64::new(0);
static SETTINGS: Once = Once::new();

/// Point the settings file of this test process at a temporary directory, so
/// recents are never written to the developer's own settings. The process has
/// one settings directory, set once before any journey reads it.
fn isolate_settings() {
    SETTINGS.call_once(|| {
        let dir = std::env::temp_dir().join(format!(
            "loom-sheets-journey-settings-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("settings directory");
        std::env::set_var("LOOM_CONFIG_DIR", &dir);
    });
}

/// What a journey leaves behind. Dropped when the test ends, even on failure:
/// the worker stops first, so nothing writes to its recovery directories, and
/// then the fixture and recovery directories are removed.
struct Journey {
    state: Rc<GuiState>,
    fixtures: RefCell<Vec<PathBuf>>,
    recovery: RefCell<Vec<PathBuf>>,
}

impl Journey {
    fn new(state: &Rc<GuiState>) -> Self {
        isolate_settings();
        Self {
            state: Rc::clone(state),
            fixtures: RefCell::default(),
            recovery: RefCell::default(),
        }
    }

    /// Keep the recovery directory of a worker attached for this journey.
    fn recovery(&self, dir: PathBuf) -> PathBuf {
        self.recovery.borrow_mut().push(dir.clone());
        dir
    }

    /// A fresh fixture directory whose name no other journey shares.
    fn scratch(&self, name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "loom-sheets-journey-{name}-{}-{}",
            std::process::id(),
            NEXT_FIXTURE.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).expect("scratch directory");
        self.fixtures.borrow_mut().push(dir.clone());
        dir
    }
}

impl Drop for Journey {
    fn drop(&mut self) {
        drop(self.state.workbook_worker.borrow_mut().take());
        for dir in self.fixtures.borrow().iter() {
            let _ = std::fs::remove_dir_all(dir);
        }
        for dir in self.recovery.borrow().iter() {
            crate::cell_edit_recovery::remove_test_recovery_data(dir);
        }
    }
}

fn encrypted_xlsx(journey: &Journey, name: &str, password: &str) -> PathBuf {
    let mut sheet = Sheet::new("Secret");
    sheet.set_str("A1", "classified");
    let (bytes, _) = export_protected_xlsx(&[sheet], password).expect("seal workbook");
    let path = journey.scratch(name).join("budget.xlsx");
    std::fs::write(&path, bytes).expect("write protected workbook");
    path
}

/// Whether any recovery file holds `needle`, raw, as the journal's decimal
/// byte list, or inside a package it contains.
fn recovery_holds(directory: &std::path::Path, needle: &str) -> bool {
    let decimal = needle
        .bytes()
        .map(|b| b.to_string())
        .collect::<Vec<_>>()
        .join(",");
    let contains = |haystack: &[u8], text: &str| {
        haystack
            .windows(text.len())
            .any(|window| window == text.as_bytes())
    };
    let versioned = directory.with_file_name(format!(
        "{}.sheets-recovery-v1",
        directory
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default()
    ));
    let mut files = Vec::new();
    for root in [directory.to_path_buf(), versioned] {
        collect_files(&root, &mut files);
    }
    files.iter().any(|file| {
        std::fs::read(file).is_ok_and(|bytes| {
            contains(&bytes, needle)
                || contains(&bytes, &decimal)
                || loom_package::PackageArchive::from_bytes(&bytes).is_ok_and(|archive| {
                    archive
                        .paths()
                        .into_iter()
                        .filter_map(|p| archive.get(p))
                        .any(|entry| contains(entry, needle) || contains(entry, &decimal))
                })
        })
    })
}

fn collect_files(path: &std::path::Path, found: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(path) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_files(&path, found);
        } else {
            found.push(path);
        }
    }
}

/// Process completions until `done` holds, failing after a few seconds.
fn wait_until(app: &SheetsApp, state: &Rc<GuiState>, mut done: impl FnMut() -> bool) {
    let menu = Arc::new(NativeMenuBar::new());
    let deadline = Instant::now() + Duration::from_secs(10);
    while !done() {
        open_operations::process_completions(app, state, &menu);
        assert!(Instant::now() < deadline, "password journey did not settle");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Wait until a queued protection change has been answered by the worker and
/// applied in the UI. Worker results are left for the caller to process.
fn settle_protection_change(app: &SheetsApp, state: &Rc<GuiState>) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while password_prompt::protection_pending() {
        password_prompt::settle_protection(app, state);
        assert!(
            Instant::now() < deadline,
            "the protection change never settled"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Flush the worker so everything queued so far is on disk.
fn settle(state: &Rc<GuiState>) {
    record_workbook_snapshot(state).expect("queue workbook snapshot");
    let revision = state.last_queued_worker_revision.get();
    let worker = state.workbook_worker.borrow();
    worker
        .as_ref()
        .expect("worker")
        .wait_for_result(revision)
        .expect("snapshot result");
}

#[test]
fn an_encrypted_xlsx_prompts_and_a_wrong_password_keeps_the_open_workbook() {
    set_platform();
    let app = SheetsApp::new().expect("create SheetsApp");
    let state = cross_sheet_state();
    let journey = Journey::new(&state);
    // A clean workbook opens without the Save/Discard question, so the test
    // reaches the password outcome itself.
    state.mark_saved();
    let recovery = journey.recovery(attach_test_worker(&app, &state, "password-wrong"));
    password_prompt::wire(&app, &state);
    let path = encrypted_xlsx(&journey, "wrong", "right one");

    open_operations::open_workbook_at_path(&app, &state, path, None);
    let dialog = app.global::<PasswordState>();
    wait_until(&app, &state, || dialog.get_open());
    assert!(!dialog.get_setting());
    assert_eq!(state.current.borrow().name, "Data");

    dialog.invoke_submit("wrong one".into(), "".into());
    wait_until(&app, &state, || {
        dialog.get_open() && !dialog.get_error().is_empty()
    });
    assert_eq!(
        state.current.borrow().name,
        "Data",
        "a wrong password keeps the workbook"
    );
    assert!(!password_prompt::is_protected_now());

    // The formula bar shows the selected cell after each completion; mirror it
    // so the fixture is not mistaken for a formula draft.
    app.set_formula_edit_buffer(app.get_selection_formula());
    dialog.invoke_submit("right one".into(), "".into());
    wait_until(&app, &state, || state.current.borrow().name == "Secret");
    assert!(!dialog.get_open());
    assert!(password_prompt::is_protected_now());
    state.current.borrow_mut().set_str("A2", "edited secret");
    settle(&state);
    assert!(
        !recovery_holds(&recovery, "classified"),
        "protected contents reached recovery"
    );
    assert!(
        !recovery_holds(&recovery, "edited secret"),
        "an edit to a protected workbook reached recovery"
    );
}

#[test]
fn setting_a_password_turns_recovery_off_and_removing_it_turns_recovery_back_on() {
    set_platform();
    let app = SheetsApp::new().expect("create SheetsApp");
    let state = cross_sheet_state();
    let journey = Journey::new(&state);
    let recovery = journey.recovery(attach_test_worker(&app, &state, "password-set"));
    password_prompt::wire(&app, &state);
    let dialog = app.global::<PasswordState>();

    state.current.borrow_mut().set_str("A1", "plain value");
    settle(&state);
    assert!(
        recovery_holds(&recovery, "plain value"),
        "control: unprotected work is recovered"
    );

    dialog.invoke_begin_set();
    assert!(dialog.get_open() && dialog.get_setting());
    dialog.invoke_submit("pass one".into(), "pass two".into());
    assert!(dialog.get_open(), "a mismatch keeps the dialog open");
    dialog.invoke_submit("pass one".into(), "pass one".into());
    settle_protection_change(&app, &state);
    assert!(!dialog.get_open() && password_prompt::is_protected_now());
    settle(&state);
    assert!(
        !recovery_holds(&recovery, "plain value"),
        "setting a password must drop the draft"
    );

    state
        .current
        .borrow_mut()
        .set_str("A2", "typed while protected");
    settle(&state);
    assert!(!recovery_holds(&recovery, "typed while protected"));

    dialog.invoke_begin_set();
    dialog.invoke_remove();
    settle_protection_change(&app, &state);
    assert!(!password_prompt::is_protected_now());
    settle(&state);
    assert!(
        recovery_holds(&recovery, "typed while protected"),
        "removing the password restarts recovery"
    );
}

#[test]
fn an_open_password_prompt_refuses_another_open() {
    set_platform();
    let app = SheetsApp::new().expect("create SheetsApp");
    let state = cross_sheet_state();
    let journey = Journey::new(&state);
    journey.recovery(attach_test_worker(&app, &state, "password-busy"));
    password_prompt::wire(&app, &state);
    let dialog = app.global::<PasswordState>();
    dialog.invoke_begin_set();
    let plain = journey.scratch("busy").join("other.xlsx");
    let mut other = Sheet::new("Other");
    other.set_str("A1", "other");
    std::fs::write(
        &plain,
        loom_sheets_core::export_xlsx_sheets(&[other]).expect("xlsx"),
    )
    .expect("write plain workbook");

    open_operations::open_workbook_at_path(&app, &state, plain, None);
    assert!(
        dialog.get_open() && dialog.get_setting(),
        "the prompt stays open"
    );
    assert_eq!(state.current.borrow().name, "Data");
}

#[test]
fn a_protected_open_is_detected_by_the_open_worker_not_on_the_ui_thread() {
    set_platform();
    let app = SheetsApp::new().expect("create SheetsApp");
    let state = cross_sheet_state();
    let journey = Journey::new(&state);
    state.mark_saved();
    let _recovery = journey.recovery(attach_test_worker(&app, &state, "password-detect"));
    password_prompt::wire(&app, &state);
    let path = encrypted_xlsx(&journey, "detect", "right one");

    open_operations::open_workbook_at_path(&app, &state, path, None);
    let dialog = app.global::<PasswordState>();
    assert!(
        !dialog.get_open(),
        "the encryption check runs in the open worker, so the prompt cannot open synchronously"
    );
    wait_until(&app, &state, || dialog.get_open());
    assert!(!dialog.get_setting());
}

#[test]
fn a_protected_open_closes_the_template_chooser_like_a_plain_open() {
    set_platform();
    let app = SheetsApp::new().expect("create SheetsApp");
    let state = cross_sheet_state();
    let journey = Journey::new(&state);
    state.mark_saved();
    let _recovery = journey.recovery(attach_test_worker(&app, &state, "password-chooser"));
    password_prompt::wire(&app, &state);
    let path = encrypted_xlsx(&journey, "chooser", "right one");
    app.set_template_chooser_open(true);

    open_operations::open_workbook_at_path(&app, &state, path, None);
    assert!(
        !app.get_template_chooser_open(),
        "a protected open must close the template chooser as a plain open does"
    );
}

#[test]
fn a_cancelled_protected_open_does_not_hand_its_password_to_a_later_plain_workbook() {
    set_platform();
    let app = SheetsApp::new().expect("create SheetsApp");
    let state = cross_sheet_state();
    let journey = Journey::new(&state);
    state.mark_saved();
    let _recovery = journey.recovery(attach_test_worker(&app, &state, "password-cancel"));
    password_prompt::wire(&app, &state);
    let path = encrypted_xlsx(&journey, "cancel", "right one");

    open_operations::open_workbook_at_path(&app, &state, path.clone(), None);
    let dialog = app.global::<PasswordState>();
    wait_until(&app, &state, || dialog.get_open());
    // Unsaved work makes the decoded workbook wait behind the Save/Discard
    // question, which the user then cancels.
    state.mark_content_dirty();
    dialog.invoke_submit("right one".into(), "".into());
    app.set_formula_edit_buffer(app.get_selection_formula());
    wait_until(&app, &state, || app.get_save_changes_open());
    open_operations::cancel_save_changes_dialog(&app, &state);

    // Another application saves a plain workbook at the same path.
    let mut plain = Sheet::new("Plain");
    plain.set_str("A1", "plain");
    let (bytes, _) =
        loom_sheets_core::export_xlsx_sheets_with_warnings(&[plain]).expect("plain workbook");
    std::fs::write(&path, bytes).expect("overwrite with plain workbook");
    state.mark_saved();

    open_operations::open_workbook_at_path(&app, &state, path, None);
    wait_until(&app, &state, || state.current.borrow().name == "Plain");
    assert!(
        !password_prompt::is_protected_now(),
        "the cancelled password must not protect the plain workbook"
    );
}

#[test]
fn a_reload_after_a_save_drops_the_typed_password_with_the_superseded_open() {
    set_platform();
    let app = SheetsApp::new().expect("create SheetsApp");
    let state = cross_sheet_state();
    let journey = Journey::new(&state);
    state.mark_saved();
    let _recovery = journey.recovery(attach_test_worker(&app, &state, "password-reload"));
    password_prompt::wire(&app, &state);
    let path = encrypted_xlsx(&journey, "reload", "right one");

    open_operations::open_workbook_at_path(&app, &state, path, None);
    let dialog = app.global::<PasswordState>();
    wait_until(&app, &state, || dialog.get_open());
    dialog.invoke_submit("right one".into(), "".into());
    // A Save finishes while the protected file is loading, so it is read again
    // and the password is asked for again.
    state
        .open_operations
        .borrow_mut()
        .note_successful_native_write();
    app.set_formula_edit_buffer(app.get_selection_formula());
    wait_until(&app, &state, || dialog.get_open());
    assert!(
        !password_prompt::has_candidate(),
        "the superseded open's password must not stay in memory"
    );
}

#[test]
fn a_successful_protected_open_is_recorded_in_recents_and_a_failed_one_is_not() {
    set_platform();
    let app = SheetsApp::new().expect("create SheetsApp");
    let state = cross_sheet_state();
    let journey = Journey::new(&state);
    state.mark_saved();
    let _recovery = journey.recovery(attach_test_worker(&app, &state, "password-recents"));
    password_prompt::wire(&app, &state);
    assert!(
        loom_desktop::settings_file::path_for_application(crate::appearance::APPLICATION_ID)
            .starts_with(std::env::temp_dir()),
        "recents must go to the journey's own settings, not the developer's"
    );
    let path = encrypted_xlsx(&journey, "recents", "right one");
    let recorded = |path: &std::path::Path| {
        let text = path.to_string_lossy().to_string();
        crate::start_hub::load_recent_workbooks()
            .iter()
            .any(|entry| entry.path == text)
    };

    open_operations::open_workbook_at_path(&app, &state, path.clone(), None);
    let dialog = app.global::<PasswordState>();
    wait_until(&app, &state, || dialog.get_open());
    dialog.invoke_submit("wrong one".into(), "".into());
    wait_until(&app, &state, || !dialog.get_error().is_empty());
    assert!(!recorded(&path), "a failed protected open is not recent");

    app.set_formula_edit_buffer(app.get_selection_formula());
    dialog.invoke_submit("right one".into(), "".into());
    wait_until(&app, &state, || state.current.borrow().name == "Secret");
    assert!(recorded(&path), "a successful protected open is recent");
}

#[test]
fn a_protected_workbook_cannot_be_printed_or_exported_as_pdf() {
    set_platform();
    let app = SheetsApp::new().expect("create SheetsApp");
    let state = cross_sheet_state();
    let journey = Journey::new(&state);
    let _recovery = journey.recovery(attach_test_worker(&app, &state, "password-print"));
    password_prompt::wire(&app, &state);
    let dialog = app.global::<PasswordState>();
    dialog.invoke_begin_set();
    dialog.invoke_submit("pass one".into(), "pass one".into());
    settle_protection_change(&app, &state);
    assert!(password_prompt::is_protected_now());

    let error = crate::print_preview::write_print_temp_pdf(&app, &state)
        .expect_err("print must refuse a protected workbook");
    assert!(
        error.contains("password"),
        "the refusal names the password: {error}"
    );
}

/// Tab reaches every control of the dialog, including Remove Password, which
/// exists only while a password is already set.
#[test]
fn tab_reaches_remove_password_in_both_directions() {
    use slint::platform::{Key, WindowEvent};
    set_platform();
    let app = SheetsApp::new().expect("create SheetsApp");
    let state = cross_sheet_state();
    let journey = Journey::new(&state);
    let _recovery = journey.recovery(attach_test_worker(&app, &state, "password-tab"));
    password_prompt::wire(&app, &state);
    let dialog = app.global::<PasswordState>();
    app.show().expect("show window");
    let press = |key: Key| {
        slint::platform::update_timers_and_animations();
        app.window()
            .dispatch_event(WindowEvent::KeyPressed { text: key.into() });
        app.window()
            .dispatch_event(WindowEvent::KeyReleased { text: key.into() });
    };
    let protect = || {
        dialog.invoke_begin_set();
        dialog.invoke_submit("pass one".into(), "pass one".into());
        settle_protection_change(&app, &state);
        assert!(password_prompt::is_protected_now());
        slint::platform::update_timers_and_animations();
        dialog.invoke_begin_set();
    };

    // password -> repeat -> Remove Password
    protect();
    press(Key::Tab);
    press(Key::Tab);
    press(Key::Return);
    settle_protection_change(&app, &state);
    assert!(
        !password_prompt::is_protected_now(),
        "Tab did not reach Remove Password"
    );

    // password -> Set Password -> Cancel -> Remove Password
    protect();
    for _ in 0..3 {
        press(Key::Backtab);
    }
    press(Key::Return);
    settle_protection_change(&app, &state);
    assert!(
        !password_prompt::is_protected_now(),
        "Shift+Tab did not reach Remove Password"
    );
}

#[test]
fn new_workbook_during_a_protected_load_leaves_password_entry_usable() {
    set_platform();
    let app = SheetsApp::new().expect("create SheetsApp");
    let state = cross_sheet_state();
    let journey = Journey::new(&state);
    state.mark_saved();
    let _recovery = journey.recovery(attach_test_worker(&app, &state, "password-superseded"));
    password_prompt::wire(&app, &state);
    let dialog = app.global::<PasswordState>();
    let path = encrypted_xlsx(&journey, "superseded", "right one");

    open_operations::open_workbook_at_path(&app, &state, path, None);
    wait_until(&app, &state, || dialog.get_open());
    dialog.invoke_submit("right one".into(), "".into());
    assert!(password_prompt::is_busy(), "control: the load is running");

    let menu = Arc::new(NativeMenuBar::new());
    open_operations::begin_new_workbook(&app, &state, &menu);
    assert!(
        !password_prompt::is_busy(),
        "New left the superseded protected load holding the password prompt"
    );
    // Wait until the stale completion has been delivered, then process it: it
    // must not disturb the new workbook.
    assert!(
        state
            .open_operations
            .borrow_mut()
            .hold_next_completion(Duration::from_secs(10)),
        "the superseded load never delivered its completion"
    );
    open_operations::process_completions(&app, &state, &menu);
    dialog.invoke_begin_set();
    assert!(
        dialog.get_open() && dialog.get_setting(),
        "Set Password refused after New"
    );
    assert_ne!(
        state.current.borrow().name,
        "Secret",
        "the stale protected load replaced the new workbook"
    );
}

#[test]
fn set_password_is_refused_while_an_open_is_still_loading() {
    set_platform();
    let app = SheetsApp::new().expect("create SheetsApp");
    let state = cross_sheet_state();
    let journey = Journey::new(&state);
    state.mark_saved();
    let _recovery = journey.recovery(attach_test_worker(&app, &state, "password-open-first"));
    password_prompt::wire(&app, &state);
    let dialog = app.global::<PasswordState>();
    let path = encrypted_xlsx(&journey, "open-first", "right one");

    open_operations::open_workbook_at_path(&app, &state, path, None);
    // The open is still loading, so the encryption check has not answered yet.
    dialog.invoke_begin_set();
    assert!(
        !(dialog.get_open() && dialog.get_setting()),
        "Set Password opened while an open was loading"
    );

    wait_until(&app, &state, || dialog.get_open());
    assert!(
        !dialog.get_setting(),
        "the open's password prompt replaced the Set Password dialog"
    );
}

#[test]
fn remove_password_reports_success_only_after_the_worker_confirms_recovery() {
    set_platform();
    let app = SheetsApp::new().expect("create SheetsApp");
    let state = cross_sheet_state();
    let journey = Journey::new(&state);
    let _recovery = journey.recovery(attach_test_worker(&app, &state, "password-remove-confirm"));
    password_prompt::wire(&app, &state);
    let dialog = app.global::<PasswordState>();
    dialog.invoke_begin_set();
    dialog.invoke_submit("pass one".into(), "pass one".into());
    settle_protection_change(&app, &state);
    assert!(password_prompt::is_protected_now());

    // Nothing has processed the worker's results yet, so the checkpoint that
    // restores recovery is not confirmed: the success message must not show.
    dialog.invoke_begin_set();
    dialog.invoke_remove();
    settle_protection_change(&app, &state);
    assert!(!password_prompt::is_protected_now());
    let status = app.get_status_left().to_string();
    assert!(
        !status.contains("Crash recovery is on again"),
        "success was reported before the worker confirmed the checkpoint: {status}"
    );

    let menu = Arc::new(NativeMenuBar::new());
    let deadline = Instant::now() + Duration::from_secs(10);
    while !app
        .get_status_left()
        .to_string()
        .contains("Crash recovery is on again")
    {
        close_operations::process_worker_tick(&app, &state, &menu);
        assert!(Instant::now() < deadline, "the confirmation never arrived");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn a_later_protection_change_invalidates_a_pending_remove_confirmation() {
    set_platform();
    let app = SheetsApp::new().expect("create SheetsApp");
    let state = cross_sheet_state();
    let journey = Journey::new(&state);
    let _recovery = journey.recovery(attach_test_worker(&app, &state, "password-invalidate"));
    password_prompt::wire(&app, &state);
    let dialog = app.global::<PasswordState>();
    dialog.invoke_begin_set();
    dialog.invoke_submit("pass one".into(), "pass one".into());
    settle_protection_change(&app, &state);

    // Remove queues a checkpoint; before its result is processed the workbook
    // is protected again.
    dialog.invoke_begin_set();
    dialog.invoke_remove();
    settle_protection_change(&app, &state);
    dialog.invoke_begin_set();
    dialog.invoke_submit("pass two".into(), "pass two".into());
    settle_protection_change(&app, &state);
    assert!(password_prompt::is_protected_now());

    // Let every queued result be processed. The removal's checkpoint must not
    // be reported as crash recovery being on for a protected workbook.
    let menu = Arc::new(NativeMenuBar::new());
    let until = Instant::now() + Duration::from_millis(500);
    while Instant::now() < until {
        close_operations::process_worker_tick(&app, &state, &menu);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(password_prompt::is_protected_now());
    assert!(
        !app.get_status_left()
            .to_string()
            .contains("Crash recovery is on again"),
        "a stale removal confirmation reported recovery on for a protected workbook"
    );
}

#[test]
fn adding_a_sheet_waits_while_a_set_password_is_queued() {
    set_platform();
    let app = SheetsApp::new().expect("create SheetsApp");
    let state = cross_sheet_state();
    let journey = Journey::new(&state);
    let _recovery = journey.recovery(attach_test_worker(&app, &state, "password-busy-add"));
    let menu = Arc::new(NativeMenuBar::new());
    register_sheet_actions(&app, &state, &menu);
    password_prompt::wire(&app, &state);
    let dialog = app.global::<PasswordState>();
    let sheets_before = workbook_sheets(&state).0.len();

    dialog.invoke_begin_set();
    dialog.invoke_submit("pass one".into(), "pass one".into());
    assert!(
        password_prompt::protection_pending(),
        "control: the Set is still queued"
    );
    app.invoke_add_sheet();
    assert_eq!(
        workbook_sheets(&state).0.len(),
        sheets_before,
        "a sheet was added while the Set was queued; its snapshot would drop the password"
    );

    settle_protection_change(&app, &state);
    assert!(password_prompt::is_protected_now());
}

#[test]
fn cancelling_a_queued_set_password_abandons_it() {
    set_platform();
    let app = SheetsApp::new().expect("create SheetsApp");
    let state = cross_sheet_state();
    let journey = Journey::new(&state);
    let _recovery = journey.recovery(attach_test_worker(&app, &state, "password-cancel"));
    password_prompt::wire(&app, &state);
    let dialog = app.global::<PasswordState>();
    // Hold the worker so the Set is still queued when Cancel arrives.
    let (entered, release) = {
        let worker = state.workbook_worker.borrow();
        worker.as_ref().expect("worker").enqueue_test_gate()
    };
    entered
        .recv_timeout(Duration::from_secs(5))
        .expect("worker reached the gate");

    dialog.invoke_begin_set();
    dialog.invoke_submit("pass one".into(), "pass one".into());
    dialog.invoke_cancel();
    assert!(
        !password_prompt::protection_pending(),
        "Cancel left the Set password queued"
    );
    assert!(!dialog.get_open(), "Cancel must close the dialog");

    release.send(()).expect("release the worker");
    settle(&state);
    assert!(
        !password_prompt::is_protected_now(),
        "a cancelled Set password was applied"
    );
    assert!(
        app.get_status_left().to_string().contains("cancelled"),
        "the user must be told the change was cancelled: {}",
        app.get_status_left()
    );
}

#[test]
fn a_removal_result_does_not_replace_a_queued_set_password_status() {
    set_platform();
    let app = SheetsApp::new().expect("create SheetsApp");
    let state = cross_sheet_state();
    let journey = Journey::new(&state);
    let _recovery = journey.recovery(attach_test_worker(&app, &state, "password-status-order"));
    password_prompt::wire(&app, &state);
    let dialog = app.global::<PasswordState>();
    dialog.invoke_begin_set();
    dialog.invoke_submit("pass one".into(), "pass one".into());
    settle_protection_change(&app, &state);

    dialog.invoke_begin_set();
    dialog.invoke_remove();
    settle_protection_change(&app, &state);
    let removal_revision = state.last_queued_worker_revision.get();
    dialog.invoke_begin_set();
    dialog.invoke_submit("pass two".into(), "pass two".into());
    assert!(password_prompt::protection_pending());

    let result = state
        .workbook_worker
        .borrow()
        .as_ref()
        .expect("worker")
        .wait_for_result(removal_revision)
        .expect("the removal checkpoint result");
    password_prompt::check_recovery_confirmation(&app, Some(&result));
    let status = app.get_status_left().to_string();
    assert!(
        status.contains("Setting the password"),
        "a removal result replaced the status of the Set still queued: {status}"
    );

    settle_protection_change(&app, &state);
    assert!(password_prompt::is_protected_now());
}

/// Protect the workbook on screen through the dialog, as the user would.
fn protect_on_screen(app: &SheetsApp, state: &Rc<GuiState>, password: &str) {
    let dialog = app.global::<PasswordState>();
    dialog.invoke_begin_set();
    dialog.invoke_submit(password.into(), password.into());
    settle_protection_change(app, state);
    assert!(password_prompt::is_protected_now());
}

/// Process worker results and completions until `done` holds, failing after
/// a few seconds with the status the user would see.
fn pump_close_and_replace_until(
    app: &SheetsApp,
    state: &Rc<GuiState>,
    what: &str,
    mut done: impl FnMut() -> bool,
) {
    let menu = Arc::new(NativeMenuBar::new());
    let deadline = Instant::now() + Duration::from_secs(10);
    while !done() {
        crate::close_operations::process_worker_tick(app, state, &menu);
        assert!(
            Instant::now() < deadline,
            "{what} did not settle; status: {}",
            app.get_status_left()
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn a_dirty_protected_workbook_saves_an_encrypted_copy_before_new_replaces_it() {
    set_platform();
    let app = SheetsApp::new().expect("create SheetsApp");
    let scratch = std::env::temp_dir().join(format!(
        "loom-sheets-replace-save-{}-{}",
        std::process::id(),
        NEXT_FIXTURE.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&scratch).expect("scratch directory");
    let output = scratch.join("protected-copy.xlsx");
    let dialogs = Rc::new(loom_desktop::ScriptedFileDialogs::new(
        [],
        [Some(output.clone())],
    ));
    let state = cross_sheet_state_with_dialogs(dialogs);
    let journey = Journey::new(&state);
    journey.fixtures.borrow_mut().push(scratch.clone());
    let recovery = scratch.join("recovery");
    std::fs::create_dir_all(&recovery).expect("recovery directory");
    let recovery = journey.recovery(recovery);
    // The export completions reach the state only through this attachment.
    super::close_operation_journeys::attach_worker(&app, &state, &recovery, true);
    let menu = Arc::new(NativeMenuBar::new());
    register_cell_edit_action(&app, &state, &menu);
    crate::close_operations::wire_save_changes_callbacks(&app, &state, &menu);
    password_prompt::wire(&app, &state);
    protect_on_screen(&app, &state, "pass one");
    settle(&state);

    app.set_selected_cell("A1".into());
    app.invoke_commit_selected_cell("edited secret".into());
    assert!(
        state.is_dirty(),
        "control: the protected workbook is unsaved"
    );
    assert!(
        request_replacement_after_dialog(&app, &state, PendingReplacement::NewWorkbook),
        "New asks about the unsaved protected workbook"
    );
    assert!(app.get_save_changes_open());

    app.invoke_save_changes_save();
    pump_close_and_replace_until(&app, &state, "Save before New", || {
        !password_prompt::is_protected_now()
    });

    let bytes = std::fs::read(&output).expect("the encrypted copy exists before New");
    let imported = loom_sheets_core::xlsx::import_protected_xlsx(&bytes, "pass one")
        .expect("the copy opens with the workbook's password");
    assert_eq!(
        imported.sheets[0].raw(CellRef::parse("A1").expect("cell")),
        Some("edited secret"),
        "the copy holds the unsaved protected edit"
    );
    assert!(!app.get_save_changes_open(), "the Save choice is closed");
    assert!(
        !recovery_holds(&recovery, "edited secret"),
        "the protected edit reached recovery"
    );
}

#[test]
fn a_protected_open_discards_the_unprotected_draft_before_it_becomes_current() {
    set_platform();
    let app = SheetsApp::new().expect("create SheetsApp");
    let state = cross_sheet_state();
    let journey = Journey::new(&state);
    let recovery = journey.recovery(attach_test_worker(&app, &state, "protected-open-discard"));
    let menu = Arc::new(NativeMenuBar::new());
    register_cell_edit_action(&app, &state, &menu);
    password_prompt::wire(&app, &state);
    let path = encrypted_xlsx(&journey, "discard-first", "right one");

    // An unprotected, unsaved draft is on disk when the protected file opens.
    app.set_selected_cell("A1".into());
    app.invoke_commit_selected_cell("earlier unprotected draft".into());
    settle(&state);
    assert!(
        recovery_holds(&recovery, "earlier unprotected draft"),
        "control: the unprotected draft is recovered"
    );

    // Hold the worker so the draft's discard cannot finish until it is released.
    let release = super::export_operation_journeys::hold_worker(&state);
    let releaser = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(1500));
        let _ = release.send(());
    });

    let authorized = state.worker_revision.get();
    open_operations::open_workbook_at_path(&app, &state, path, Some(authorized));
    let dialog = app.global::<PasswordState>();
    wait_until(&app, &state, || dialog.get_open());
    dialog.invoke_submit("right one".into(), "".into());
    wait_until(&app, &state, || state.current.borrow().name == "Secret");

    assert!(
        !recovery_holds(&recovery, "earlier unprotected draft"),
        "the protected workbook became current before the unprotected draft was discarded"
    );
    releaser.join().expect("release thread");
}
