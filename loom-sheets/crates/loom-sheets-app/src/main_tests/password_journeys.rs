//! Password journeys for Sheets (#150): opening a protected XLSX, setting and
//! removing a workbook password, and what the recovery store holds meanwhile.

use super::*;
use crate::password_prompt;
use crate::{open_operations, PasswordState};
use loom_desktop::NativeMenuBar;
use loom_sheets_core::xlsx::export_protected_xlsx;
use std::time::{Duration, Instant};

fn scratch(name: &str) -> PathBuf {
    let dir =
        std::env::temp_dir().join(format!("loom-sheets-journey-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch directory");
    dir
}

fn encrypted_xlsx(name: &str, password: &str) -> PathBuf {
    let mut sheet = Sheet::new("Secret");
    sheet.set_str("A1", "classified");
    let (bytes, _) = export_protected_xlsx(&[sheet], password).expect("seal workbook");
    let path = scratch(name).join("budget.xlsx");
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
    // A clean workbook opens without the Save/Discard question, so the test
    // reaches the password outcome itself.
    state.mark_saved();
    let recovery = attach_test_worker(&app, &state, "password-wrong");
    password_prompt::wire(&app, &state);
    let path = encrypted_xlsx("wrong", "right one");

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
    let recovery = attach_test_worker(&app, &state, "password-set");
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
    attach_test_worker(&app, &state, "password-busy");
    password_prompt::wire(&app, &state);
    let dialog = app.global::<PasswordState>();
    dialog.invoke_begin_set();
    let plain = scratch("busy").join("other.xlsx");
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
    state.mark_saved();
    let _recovery = attach_test_worker(&app, &state, "password-detect");
    password_prompt::wire(&app, &state);
    let path = encrypted_xlsx("detect", "right one");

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
    state.mark_saved();
    let _recovery = attach_test_worker(&app, &state, "password-chooser");
    password_prompt::wire(&app, &state);
    let path = encrypted_xlsx("chooser", "right one");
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
    state.mark_saved();
    let _recovery = attach_test_worker(&app, &state, "password-cancel");
    password_prompt::wire(&app, &state);
    let path = encrypted_xlsx("cancel", "right one");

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
    state.mark_saved();
    let _recovery = attach_test_worker(&app, &state, "password-reload");
    password_prompt::wire(&app, &state);
    let path = encrypted_xlsx("reload", "right one");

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
    state.mark_saved();
    let _recovery = attach_test_worker(&app, &state, "password-recents");
    password_prompt::wire(&app, &state);
    let path = encrypted_xlsx("recents", "right one");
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
    let _recovery = attach_test_worker(&app, &state, "password-print");
    password_prompt::wire(&app, &state);
    let dialog = app.global::<PasswordState>();
    dialog.invoke_begin_set();
    dialog.invoke_submit("pass one".into(), "pass one".into());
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
    let _recovery = attach_test_worker(&app, &state, "password-tab");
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
        assert!(password_prompt::is_protected_now());
        slint::platform::update_timers_and_animations();
        dialog.invoke_begin_set();
    };

    // password -> repeat -> Remove Password
    protect();
    press(Key::Tab);
    press(Key::Tab);
    press(Key::Return);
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
    assert!(
        !password_prompt::is_protected_now(),
        "Shift+Tab did not reach Remove Password"
    );
}
