use super::*;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

static NEXT_CLOSE_TEST_ID: AtomicU64 = AtomicU64::new(0);

struct ScratchDirectory(PathBuf);

impl ScratchDirectory {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "loom-sheets-close-journey-{}-{}",
            std::process::id(),
            NEXT_CLOSE_TEST_ID.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&path).expect("create close journey directory");
        Self(path)
    }
}

impl Drop for ScratchDirectory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn close_test_app(
    save_paths: impl IntoIterator<Item = Option<PathBuf>>,
) -> (SheetsApp, Rc<GuiState>) {
    set_platform();
    let app = SheetsApp::new().expect("create close journey app");
    let mut sheet = Sheet::new("Data");
    sheet.set_str("A1", "1");
    let state = Rc::new(GuiState::new(
        sheet,
        None,
        Rc::new(loom_desktop::ScriptedFileDialogs::new([], save_paths)),
        FileFilter::new("Workbook", ["loomtable"]).expect("workbook filter"),
        FileFilter::new("CSV", ["csv"]).expect("import filter"),
        FileFilter::new("CSV", ["csv"]).expect("CSV filter"),
        FileFilter::new("Excel", ["xlsx"]).expect("XLSX filter"),
    ));
    (app, state)
}

fn assert_status_is_accessible(app: &SheetsApp) {
    let status = app.get_status_left().to_string();
    let accessible_status: Vec<_> =
        i_slint_backend_testing::ElementHandle::find_by_accessible_label(app, &status).collect();
    assert_eq!(
        accessible_status.len(),
        1,
        "full status-left text must remain available through the accessible label: {status}"
    );
}

pub(super) fn attach_worker(
    app: &SheetsApp,
    state: &GuiState,
    recovery_path: &Path,
    consume_initial: bool,
) {
    let save_sender = state.save_operations.borrow().sender();
    let export_sender = state.export_operations.borrow().sender();
    let (worker, startup) = workbook_worker::WorkbookWorker::start_at_with_file_completions(
        recovery_path.to_path_buf(),
        "loom.sheets/1",
        save_sender,
        export_sender,
    )
    .expect("start close journey worker");
    assert!(startup.recovery_error.is_none());
    let revision = state.next_worker_revision();
    let (sheets, active) = workbook_sheets(state);
    let model = worker
        .initialize_workbook(revision, active, sheets)
        .expect("initialize close journey worker");
    state.last_queued_worker_revision.set(revision);
    let generation = state.open_operations.borrow().document_generation();
    crate::worker_failure::mark_full_resync_accepted(state, generation, revision);
    state.install_workbook(model.sheets, model.active_sheet);
    project_current(app, state);
    state.mark_saved();
    if consume_initial {
        let result = worker
            .wait_for_result(revision)
            .expect("initial close journey result");
        assert!(apply_workbook_worker_result(app, state, result));
    }
    *state.workbook_worker.borrow_mut() = Some(worker);
}

fn wire_close_actions(app: &SheetsApp, state: &Rc<GuiState>) {
    let menu_service = std::sync::Arc::new(NativeMenuBar::new());
    close_operations::wire_save_changes_callbacks(app, state, &menu_service);
    close_operations::wire_window_close_handler(app, state);
}

fn pump_worker_until(app: &SheetsApp, state: &GuiState, done: impl Fn() -> bool) {
    let menu_service = std::sync::Arc::new(NativeMenuBar::new());
    let deadline = Instant::now() + Duration::from_secs(5);
    while !done() {
        close_operations::process_worker_tick(app, state, &menu_service);
        assert!(
            Instant::now() < deadline,
            "close worker did not settle: state={:?}, applied={}, queued={}, visible={}, status={}",
            state.close_state.get(),
            state.applied_worker_result_revision.get(),
            state.last_queued_worker_revision.get(),
            app.window().is_visible(),
            app.get_status_left()
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    close_operations::process_worker_tick(app, state, &menu_service);
}

fn enqueue_successful_export_completion(state: &GuiState, operation_id: u64, path: PathBuf) {
    let operation = crate::export_operations::ExportOperation {
        operation_id,
        document_generation: state.open_operations.borrow().document_generation(),
        target_revision: state.worker_revision.get(),
        format: crate::export_operations::ExportFormat::Csv,
        path,
        source_name: "Current workbook".into(),
        require_encryption: false,
    };
    state.export_operations.borrow_mut().accept(operation_id);
    state
        .export_operations
        .borrow()
        .sender()
        .send(crate::export_operations::ExportCompletion {
            completion_sequence: 1,
            operation,
            result: Ok(crate::export_operations::ExportOutputSummary::Csv {
                sheet_name: "Data".into(),
            }),
            worker_duration: Duration::ZERO,
        })
        .expect("queue export completion");
}

fn start_test_worker_gate(state: &GuiState) -> (mpsc::Receiver<()>, mpsc::Sender<()>) {
    state
        .workbook_worker
        .borrow()
        .as_ref()
        .expect("workbook worker")
        .enqueue_test_gate()
}

fn submit_missing_sheet_update(state: &GuiState) -> u64 {
    let revision = state.next_worker_revision();
    state
        .workbook_worker
        .borrow()
        .as_ref()
        .expect("workbook worker")
        .submit_cell(workbook_worker::CellUpdate {
            revision,
            active_sheet: 0,
            sheet: 99,
            cell: CellRef::parse("A1").expect("cell reference"),
            raw: Some("invalid update".into()),
        })
        .expect("submit invalid worker update");
    state.last_queued_worker_revision.set(revision);
    revision
}

#[test]
fn dirty_close_dialog_exposes_save_or_cancel_with_close_copy() {
    i_slint_backend_testing::init_no_event_loop();
    let app = SheetsApp::new().expect("create SheetsApp");
    app.set_save_changes_document("Budget".into());
    app.set_save_changes_close_mode(true);
    app.set_save_changes_open(true);

    let expected_prompt = "Save changes to \"Budget\" before closing?";
    assert_eq!(app.get_save_changes_prompt().as_str(), expected_prompt);
    let prompt: Vec<_> =
        i_slint_backend_testing::ElementHandle::find_by_accessible_label(&app, expected_prompt)
            .collect();
    assert_eq!(
        prompt.len(),
        1,
        "close prompt must be available to assistive tech"
    );

    let discard: Vec<_> =
        i_slint_backend_testing::ElementHandle::find_by_accessible_label(&app, "Discard").collect();
    assert!(
        !discard.is_empty(),
        "close dialog must offer Discard now that it clears recovery"
    );
    let save: Vec<_> =
        i_slint_backend_testing::ElementHandle::find_by_accessible_label(&app, "Save and close")
            .collect();
    let cancel: Vec<_> =
        i_slint_backend_testing::ElementHandle::find_by_accessible_label(&app, "Cancel").collect();
    assert!(!save.is_empty(), "close dialog must expose Save and close");
    assert!(!cancel.is_empty(), "close dialog must expose Cancel");
}

#[test]
fn close_waits_for_the_real_initial_worker_result() {
    let (app, state) = close_test_app([]);
    let recovery = ScratchDirectory::new();
    attach_worker(&app, &state, &recovery.0, false);
    wire_close_actions(&app, &state);
    app.window().show().expect("show root window");

    assert_eq!(state.applied_worker_result_revision.get(), 0);
    assert_eq!(state.last_queued_worker_revision.get(), 1);
    app.window()
        .dispatch_event(slint::platform::WindowEvent::CloseRequested);
    assert!(app.window().is_visible());

    pump_worker_until(&app, &state, || !app.window().is_visible());
    assert_eq!(state.applied_worker_result_revision.get(), 1);
}

#[test]
fn stale_worker_input_failure_blocks_close_until_full_resync() {
    let recovery = ScratchDirectory::new();
    let (app, state) = close_test_app([]);
    attach_worker(&app, &state, &recovery.0, true);

    let (first_entered, release_first) = start_test_worker_gate(&state);
    first_entered
        .recv_timeout(Duration::from_secs(5))
        .expect("worker entered first deterministic gate");
    let stale_revision = submit_missing_sheet_update(&state);
    let (second_entered, release_second) = start_test_worker_gate(&state);
    let current_revision = state.next_worker_revision();
    state
        .workbook_worker
        .borrow()
        .as_ref()
        .expect("workbook worker")
        .submit_cell(workbook_worker::CellUpdate {
            revision: current_revision,
            active_sheet: 0,
            sheet: 0,
            cell: CellRef::parse("A1").expect("cell reference"),
            raw: Some("1".into()),
        })
        .expect("submit newer accepted update");
    state.last_queued_worker_revision.set(current_revision);
    wire_close_actions(&app, &state);
    app.window().show().expect("show root window");
    app.window()
        .dispatch_event(slint::platform::WindowEvent::CloseRequested);
    assert_eq!(
        state.close_state.get(),
        close_operations::CloseState::Draining {
            target_revision: current_revision
        },
        "Close should wait for the accepted later revision while the worker is still gated"
    );
    assert!(app.window().is_visible());
    release_first.send(()).expect("release first worker gate");
    second_entered
        .recv_timeout(Duration::from_secs(5))
        .expect("worker reached gate after stale failure");

    let menu_service = std::sync::Arc::new(NativeMenuBar::new());
    close_operations::process_worker_tick(&app, &state, &menu_service);
    assert_eq!(
        state.close_state.get(),
        close_operations::CloseState::Idle,
        "a failure at N must abort close even while waiting for accepted revision N+1"
    );
    let visible_after_stale_error = app.window().is_visible();
    let applied_stale_revision = state.applied_worker_result_revision.get();
    release_second
        .send(())
        .expect("release current worker gate");

    assert!(visible_after_stale_error);
    assert_eq!(applied_stale_revision, stale_revision);
    pump_worker_until(&app, &state, || {
        state.applied_worker_result_revision.get() >= current_revision
    });
    assert_eq!(state.applied_worker_result_revision.get(), current_revision);
    let failure = state
        .unaccepted_worker_revision_message()
        .expect("a later accepted cell result cannot clear the earlier failure");
    assert!(failure.contains(&stale_revision.to_string()), "{failure}");
    app.window()
        .dispatch_event(slint::platform::WindowEvent::CloseRequested);
    assert!(app.window().is_visible());

    crate::record_workbook_snapshot(&state).expect("queue a full workbook resynchronization");
    let resync_revision = state.last_queued_worker_revision.get();
    pump_worker_until(&app, &state, || {
        state.applied_worker_result_revision.get() >= resync_revision
    });
    assert_eq!(state.unaccepted_worker_revision_message(), None);
    app.window()
        .dispatch_event(slint::platform::WindowEvent::CloseRequested);
    assert!(app.window().is_visible());
    assert_eq!(
        state.close_state.get(),
        close_operations::CloseState::DirtyDecision,
        "after resync, Close should return to the normal dirty-workbook decision"
    );
    assert!(app.get_save_changes_open());
    close_operations::cancel_close(&app, &state);
}

#[test]
fn dirty_close_modal_keeps_same_tick_export_outcome_accessible() {
    let (app, state) = close_test_app([]);
    let path = PathBuf::from("export-before-dirty-close.csv");
    state.mark_content_dirty();
    state
        .close_state
        .set(close_operations::CloseState::Draining {
            target_revision: state.last_queued_worker_revision.get(),
        });
    app.set_close_draining(true);
    app.window().show().expect("show root window");
    enqueue_successful_export_completion(&state, 1, path.clone());

    let menu_service = std::sync::Arc::new(NativeMenuBar::new());
    close_operations::process_worker_tick(&app, &state, &menu_service);

    assert_eq!(
        state.close_state.get(),
        close_operations::CloseState::DirtyDecision
    );
    assert!(app.get_save_changes_open());
    let status = app.get_status_left().to_string();
    assert!(
        status.contains("Exported CSV") && status.contains(&path.display().to_string()),
        "dirty-close prompt replaced the completed export outcome: {status}"
    );
    let status_accessibility: Vec<_> =
        i_slint_backend_testing::ElementHandle::find_by_accessible_label(&app, &status).collect();
    assert_eq!(
        status_accessibility.len(),
        1,
        "full file outcome should remain exposed through the accessible status label"
    );
}

#[test]
fn same_tick_worker_failure_preserves_file_outcome_accessibly() {
    let recovery = ScratchDirectory::new();
    let (app, state) = close_test_app([]);
    attach_worker(&app, &state, &recovery.0, true);

    let (first_entered, release_first) = start_test_worker_gate(&state);
    first_entered
        .recv_timeout(Duration::from_secs(5))
        .expect("worker entered first deterministic gate");
    submit_missing_sheet_update(&state);
    let (second_entered, release_second) = start_test_worker_gate(&state);
    release_first.send(()).expect("release first worker gate");
    second_entered
        .recv_timeout(Duration::from_secs(5))
        .expect("worker published target failure before second gate");

    let path = PathBuf::from("export-alongside-worker-failure.csv");
    enqueue_successful_export_completion(&state, 1, path.clone());
    wire_close_actions(&app, &state);
    app.window().show().expect("show root window");
    app.window()
        .dispatch_event(slint::platform::WindowEvent::CloseRequested);
    assert_eq!(
        state.close_state.get(),
        close_operations::CloseState::Idle,
        "a latched worker input failure should refuse Close immediately"
    );

    let menu_service = std::sync::Arc::new(NativeMenuBar::new());
    close_operations::process_worker_tick(&app, &state, &menu_service);
    let status = app.get_status_left().to_string();
    let visible = app.window().is_visible();
    release_second.send(()).expect("release second worker gate");

    assert!(visible, "target worker failure must keep the window open");
    let export_outcome = format!(
        "Exported CSV from Current workbook · Data (formulas preserved) to {}",
        path.display()
    );
    assert_eq!(
        status.matches(&export_outcome).count(),
        1,
        "same-tick worker failure duplicated or hid the complete export outcome: {status}"
    );
    assert!(
        status.contains("Exported CSV") && status.contains(&path.display().to_string()),
        "worker close failure replaced the same-tick file outcome: {status}"
    );
    assert!(
        status.contains("cell edit targets missing sheet 99"),
        "status omitted the complete worker input failure: {status}"
    );
    let status_accessibility: Vec<_> =
        i_slint_backend_testing::ElementHandle::find_by_accessible_label(&app, &status).collect();
    assert_eq!(
        status_accessibility.len(),
        1,
        "combined file and worker failures should remain available through the accessible status label"
    );
}

#[test]
fn checkpoint_failure_during_close_keeps_dialog_and_full_error() {
    let (app, state) = close_test_app([]);
    let path = PathBuf::from("checkpoint-failed.loomtable");
    let operation = state
        .save_operations
        .borrow_mut()
        .begin_operation(
            state.open_operations.borrow().document_generation(),
            state.last_queued_worker_revision.get(),
            None,
        )
        .expect("begin close Save");
    state
        .close_state
        .set(close_operations::CloseState::SavingForClose);
    app.set_close_draining(true);
    app.set_save_changes_close_mode(true);
    app.set_save_changes_open(true);
    app.window().show().expect("show root window");
    state
        .save_operations
        .borrow()
        .sender()
        .send(crate::save_operations::SaveCompletion {
            completion_sequence: 1,
            operation,
            path: path.clone(),
            write_result: Ok(()),
            checkpoint_result: Some(Err("recovery journal is full".into())),
            baseline: None,
        })
        .expect("queue failed recovery checkpoint");

    let menu_service = std::sync::Arc::new(NativeMenuBar::new());
    close_operations::process_worker_tick(&app, &state, &menu_service);

    assert!(app.window().is_visible());
    assert!(app.get_save_changes_open());
    assert_eq!(
        state.close_state.get(),
        close_operations::CloseState::DirtyDecision
    );
    assert!(app.get_status_left().contains("recovery checkpoint failed"));
    assert!(app.get_status_left().contains("recovery journal is full"));
    assert!(app.get_status_left().contains(&path.display().to_string()));
}

#[test]
fn dirty_close_cancel_keeps_the_workbook_open_and_dirty() {
    let (app, state) = close_test_app([]);
    let recovery = ScratchDirectory::new();
    attach_worker(&app, &state, &recovery.0, true);
    wire_close_actions(&app, &state);
    state.mark_content_dirty();
    app.window().show().expect("show root window");

    app.window()
        .dispatch_event(slint::platform::WindowEvent::CloseRequested);
    pump_worker_until(&app, &state, || {
        state.close_state.get() == close_operations::CloseState::DirtyDecision
    });
    assert!(app.get_save_changes_open());
    assert!(app.get_save_changes_close_mode());
    app.invoke_save_changes_cancel();

    assert!(!app.get_save_changes_open());
    assert!(!app.get_save_changes_close_mode());
    assert_eq!(state.close_state.get(), close_operations::CloseState::Idle);
    assert!(state.is_dirty());
    assert!(app.window().is_visible());
}

#[test]
fn dirty_close_save_waits_for_worker_checkpoint_before_hiding() {
    let recovery = ScratchDirectory::new();
    let output_directory = ScratchDirectory::new();
    let output = output_directory.0.join("saved.loomtable");
    let (app, state) = close_test_app([]);
    attach_worker(&app, &state, &recovery.0, true);
    let menu_service = std::sync::Arc::new(NativeMenuBar::new());
    register_cell_edit_action(&app, &state, &menu_service);
    close_operations::wire_save_changes_callbacks(&app, &state, &menu_service);
    close_operations::wire_window_close_handler(&app, &state);
    *state.save_path.borrow_mut() = Some(output.clone());
    app.invoke_commit_selected_cell("2".into());
    assert_eq!(
        state.current.borrow().raw(CellRef::parse("A1").unwrap()),
        Some("2")
    );
    app.window().show().expect("show root window");

    app.window()
        .dispatch_event(slint::platform::WindowEvent::CloseRequested);
    pump_worker_until(&app, &state, || {
        state.close_state.get() == close_operations::CloseState::DirtyDecision
    });
    assert!(app.get_save_changes_open());
    app.invoke_save_changes_save();
    assert_eq!(
        state.close_state.get(),
        close_operations::CloseState::SavingForClose
    );

    pump_worker_until(&app, &state, || !app.window().is_visible());
    assert!(output.exists(), "close Save must write the workbook");
    assert!(
        !state.is_dirty(),
        "completed Save must establish the clean baseline"
    );
    assert!(app.get_status_left().contains("Saved"));
}

#[test]
fn save_failure_during_close_keeps_dialog_open_with_full_error() {
    let recovery = ScratchDirectory::new();
    let recovery_dir = recovery.0.join("recovery");
    std::fs::create_dir_all(&recovery_dir).expect("create recovery directory");
    let blocking_parent = recovery.0.join("regular-file");
    std::fs::write(&blocking_parent, b"not a directory").expect("create blocking parent file");
    let destination = blocking_parent.join("failed.loomtable");
    let (app, state) = close_test_app([]);
    attach_worker(&app, &state, &recovery_dir, true);
    let menu_service = std::sync::Arc::new(NativeMenuBar::new());
    register_cell_edit_action(&app, &state, &menu_service);
    close_operations::wire_save_changes_callbacks(&app, &state, &menu_service);
    close_operations::wire_window_close_handler(&app, &state);
    *state.save_path.borrow_mut() = Some(destination.clone());
    app.invoke_commit_selected_cell("2".into());
    app.window().show().expect("show root window");

    app.window()
        .dispatch_event(slint::platform::WindowEvent::CloseRequested);
    pump_worker_until(&app, &state, || {
        state.close_state.get() == close_operations::CloseState::DirtyDecision
    });
    app.invoke_save_changes_save();
    pump_worker_until(&app, &state, || !state.save_operations.borrow().is_active());

    assert!(app.window().is_visible());
    assert!(app.get_save_changes_open());
    assert_eq!(
        state.close_state.get(),
        close_operations::CloseState::DirtyDecision
    );
    assert!(
        app.get_status_left().to_lowercase().contains("failed"),
        "status omitted the complete save failure: {}",
        app.get_status_left()
    );
    assert!(app
        .get_status_left()
        .contains(&destination.display().to_string()));
}

#[test]
fn close_request_defers_while_an_accepted_open_is_loading() {
    let (app, state) = close_test_app([]);
    state.mark_saved();
    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let mut candidate = Sheet::new("Loaded");
    candidate.set_str("A1", "candidate workbook");
    let loaded = workbook_io::LoadedWorkbook {
        workbook: loom_sheets_core::persistence::WorkbookFile {
            sheets: vec![candidate],
            active: 0,
        },
        warnings: Vec::new(),
    };
    state
        .open_operations
        .borrow_mut()
        .start_picker_load_with(
            PathBuf::from("accepted.loomtable"),
            state.worker_revision.get(),
            move |_| {
                entered_tx.send(()).expect("signal gated Open loader");
                release_rx.recv().expect("release gated Open loader");
                Ok(loaded)
            },
        )
        .expect("accept background Open");
    entered_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("Open loader reached its gate");
    wire_close_actions(&app, &state);
    app.window().show().expect("show root window");

    app.window()
        .dispatch_event(slint::platform::WindowEvent::CloseRequested);
    assert!(app.window().is_visible());
    assert_eq!(state.close_state.get(), close_operations::CloseState::Idle);
    assert_eq!(state.current.borrow().name, "Data");
    assert!(app.get_status_left().contains("Wait for its result"));

    release_tx.send(()).expect("release accepted Open");
    let menu_service = std::sync::Arc::new(NativeMenuBar::new());
    let deadline = Instant::now() + Duration::from_secs(5);
    while state.open_operations.borrow().has_active_operation() {
        open_operations::process_completions(&app, &state, &menu_service);
        assert!(
            Instant::now() < deadline,
            "Open completion was not delivered"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(state.current.borrow().name, "Loaded");
    assert!(app.window().is_visible());

    app.window()
        .dispatch_event(slint::platform::WindowEvent::CloseRequested);
    assert!(
        !app.window().is_visible(),
        "a second close can proceed after Open finishes"
    );
}

#[test]
fn unaccepted_worker_revision_blocks_save_export_and_close() {
    let recovery = ScratchDirectory::new();
    let export_path = recovery.0.join("must-not-export-stale-worker-state.csv");
    let (app, state) = close_test_app([Some(export_path.clone())]);
    attach_worker(&app, &state, &recovery.0, true);
    let menu_service = std::sync::Arc::new(NativeMenuBar::new());
    register_cell_edit_action(&app, &state, &menu_service);
    let queued_before = state.last_queued_worker_revision.get();
    state
        .workbook_worker
        .borrow()
        .as_ref()
        .expect("worker")
        .reject_submissions_for_test();

    app.invoke_commit_selected_cell("2".into());
    assert!(state.worker_revision.get() > queued_before);
    assert_eq!(state.last_queued_worker_revision.get(), queued_before);
    assert!(app.get_status_left().contains("Calculation unavailable"));
    let attempted_save = recovery
        .0
        .join("must-not-save-stale-worker-state.loomtable");
    *state.save_path.borrow_mut() = Some(attempted_save.clone());
    close_operations::wire_window_close_handler(&app, &state);
    app.window().show().expect("show root window");

    app.window()
        .dispatch_event(slint::platform::WindowEvent::CloseRequested);
    assert!(app.window().is_visible());
    assert!(
        !app.get_save_changes_open(),
        "a failed worker submission must be resolved before offering Save and close"
    );
    assert!(
        app.get_status_left().contains("workbook revision"),
        "status did not explain the unaccepted revision: {}",
        app.get_status_left()
    );
    let save_error = crate::save_current_sheet(&app, &state, false)
        .expect_err("Save must refuse a stale worker barrier");
    assert!(save_error.contains("workbook revision"), "{save_error}");
    assert!(!attempted_save.exists());
    crate::wire_export_callbacks(&app, &state);
    app.invoke_export_csv();
    assert!(!state.export_operations.borrow().has_pending());
    assert!(app.get_status_left().contains("workbook revision"));
    assert!(!export_path.exists());
    assert_eq!(
        state.applied_worker_result_revision.get(),
        queued_before,
        "close barrier uses the last accepted worker revision"
    );
}

#[test]
fn idle_worker_input_failure_blocks_save_and_close_until_full_resync() {
    let recovery = ScratchDirectory::new();
    let attempted_save = recovery
        .0
        .join("must-not-save-incomplete-worker-state.loomtable");
    let (app, state) = close_test_app([]);
    attach_worker(&app, &state, &recovery.0, true);

    let failed_revision = submit_missing_sheet_update(&state);
    let later_revision = state.next_worker_revision();
    {
        let worker = state.workbook_worker.borrow();
        let worker = worker.as_ref().expect("worker");
        let failed = worker
            .wait_for_result(failed_revision)
            .expect("failed input result before later update");
        assert_eq!(
            failed.input_error.as_deref(),
            Some("cell edit targets missing sheet 99")
        );
        worker
            .submit_cell(workbook_worker::CellUpdate {
                revision: later_revision,
                active_sheet: 0,
                sheet: 0,
                cell: CellRef::parse("A1").expect("cell reference"),
                raw: Some("2".into()),
            })
            .expect("submit later valid worker update");
        state.last_queued_worker_revision.set(later_revision);
        assert_eq!(
            worker
                .wait_for_result(later_revision)
                .expect("later worker result before UI poll")
                .revision,
            later_revision,
            "the result slot must contain the later revision before polling"
        );
    }
    pump_worker_until(&app, &state, || {
        state.applied_worker_result_revision.get() >= later_revision
    });

    let failure = state
        .unaccepted_worker_revision_message()
        .expect("a coalesced later result must not erase the earlier input failure");
    assert!(
        failure.contains("cell edit targets missing sheet 99"),
        "{failure}"
    );
    assert!(
        failure.contains(&format!("workbook revision {failed_revision}")),
        "the retained barrier must identify the revision that failed: {failure}"
    );
    assert!(
        state.is_dirty(),
        "worker input failure must keep the document protected"
    );
    *state.save_path.borrow_mut() = Some(attempted_save.clone());
    let save_error = crate::save_current_sheet(&app, &state, false)
        .expect_err("Save must not serialize worker state after an accepted update failed");
    assert!(
        save_error.contains("cell edit targets missing sheet 99"),
        "{save_error}"
    );
    assert!(!attempted_save.exists());

    crate::wire_export_callbacks(&app, &state);
    app.invoke_export_csv();
    assert!(
        app.get_status_left()
            .contains("cell edit targets missing sheet 99"),
        "CSV must be refused before opening the picker: {}",
        app.get_status_left()
    );
    assert_status_is_accessible(&app);
    app.invoke_export_xlsx();
    assert!(
        app.get_status_left()
            .contains("cell edit targets missing sheet 99"),
        "XLSX must be refused before opening the picker: {}",
        app.get_status_left()
    );
    assert_status_is_accessible(&app);
    assert!(!state.export_operations.borrow().has_pending());

    wire_close_actions(&app, &state);
    app.window().show().expect("show root window");
    app.window()
        .dispatch_event(slint::platform::WindowEvent::CloseRequested);
    assert!(
        app.window().is_visible(),
        "close must preserve a worker-failed workbook"
    );
    assert!(
        !app.get_save_changes_open(),
        "close must not offer Save for incomplete worker state"
    );
    assert!(
        app.get_status_left()
            .contains("cell edit targets missing sheet 99"),
        "accessible status omitted the worker input failure: {}",
        app.get_status_left()
    );
    assert_status_is_accessible(&app);

    let cell_revision = state.next_worker_revision();
    state
        .workbook_worker
        .borrow()
        .as_ref()
        .expect("worker")
        .submit_cell(workbook_worker::CellUpdate {
            revision: cell_revision,
            active_sheet: 0,
            sheet: 0,
            cell: CellRef::parse("A1").expect("cell reference"),
            raw: Some("2".into()),
        })
        .expect("submit later valid cell update");
    state.last_queued_worker_revision.set(cell_revision);
    pump_worker_until(&app, &state, || {
        state.applied_worker_result_revision.get() >= cell_revision
    });
    assert!(
        state.unaccepted_worker_revision_message().is_some(),
        "a later cell result cannot prove a full worker resynchronization"
    );

    crate::record_workbook_snapshot(&state).expect("queue full workbook resynchronization");
    let resync_revision = state.last_queued_worker_revision.get();
    assert!(
        state.unaccepted_worker_revision_message().is_some(),
        "accepting a full replacement cannot clear the marker before its result arrives"
    );
    pump_worker_until(&app, &state, || {
        state.applied_worker_result_revision.get() >= resync_revision
    });
    assert_eq!(state.unaccepted_worker_revision_message(), None);
}

#[test]
fn idle_worker_input_failure_is_cleared_only_by_successful_full_resync() {
    let recovery = ScratchDirectory::new();
    let (app, state) = close_test_app([]);
    attach_worker(&app, &state, &recovery.0, true);

    let failed_revision = submit_missing_sheet_update(&state);
    pump_worker_until(&app, &state, || {
        state.applied_worker_result_revision.get() >= failed_revision
    });
    assert!(
        state.unaccepted_worker_revision_message().is_some(),
        "consuming an accepted worker input failure must retain its error"
    );

    let cell_revision = state.next_worker_revision();
    state
        .workbook_worker
        .borrow()
        .as_ref()
        .expect("worker")
        .submit_cell(workbook_worker::CellUpdate {
            revision: cell_revision,
            active_sheet: 0,
            sheet: 0,
            cell: CellRef::parse("A1").expect("cell reference"),
            raw: Some("2".into()),
        })
        .expect("submit later valid cell update");
    state.last_queued_worker_revision.set(cell_revision);
    pump_worker_until(&app, &state, || {
        state.applied_worker_result_revision.get() >= cell_revision
    });
    assert!(
        state.unaccepted_worker_revision_message().is_some(),
        "a cell result cannot prove a full worker resynchronization"
    );

    let active_revision = state.next_worker_revision();
    state
        .workbook_worker
        .borrow()
        .as_ref()
        .expect("worker")
        .submit_active(active_revision, 0)
        .expect("submit later active-tab result");
    state.last_queued_worker_revision.set(active_revision);
    pump_worker_until(&app, &state, || {
        state.applied_worker_result_revision.get() >= active_revision
    });
    assert!(
        state.unaccepted_worker_revision_message().is_some(),
        "an active-tab result cannot prove a full worker resynchronization"
    );

    crate::record_workbook_snapshot(&state).expect("queue full workbook resynchronization");
    let resync_revision = state.last_queued_worker_revision.get();
    pump_worker_until(&app, &state, || {
        state.applied_worker_result_revision.get() >= resync_revision
    });
    assert_eq!(
        state.unaccepted_worker_revision_message(),
        None,
        "only a successful covering full replacement result clears the barrier"
    );

    let later_failure_revision = submit_missing_sheet_update(&state);
    pump_worker_until(&app, &state, || {
        state.applied_worker_result_revision.get() >= later_failure_revision
    });
    let later_failure = state
        .unaccepted_worker_revision_message()
        .expect("a later accepted worker input error must restore the barrier");
    assert!(
        later_failure.contains(&later_failure_revision.to_string()),
        "{later_failure}"
    );
    assert!(
        later_failure.contains("cell edit targets missing sheet 99"),
        "{later_failure}"
    );
}

#[test]
fn idle_worker_input_failure_requires_confirmation_before_new_or_open() {
    let recovery = ScratchDirectory::new();
    let (app, state) = close_test_app([]);
    attach_worker(&app, &state, &recovery.0, true);
    let generation = state.open_operations.borrow().document_generation();

    let failed_revision = submit_missing_sheet_update(&state);
    pump_worker_until(&app, &state, || {
        state.applied_worker_result_revision.get() >= failed_revision
    });

    assert!(
        crate::open_operations::request_replacement_after_dialog(
            &app,
            &state,
            crate::open_operations::PendingReplacement::NewWorkbook,
        ),
        "New must ask before replacing a workbook with worker input failure"
    );
    assert!(app.get_save_changes_open());
    assert_eq!(
        state.pending_replacement.get(),
        Some(crate::open_operations::PendingReplacement::NewWorkbook)
    );
    assert_eq!(
        state.open_operations.borrow().document_generation(),
        generation,
        "the new workbook must not replace the current generation before confirmation"
    );
    assert_eq!(state.current.borrow().name, "Data");
    assert!(
        app.get_status_left()
            .contains("cell edit targets missing sheet 99"),
        "replacement prompt must keep the worker failure accessible: {}",
        app.get_status_left()
    );
    assert_status_is_accessible(&app);

    crate::open_operations::cancel_save_changes_dialog(&app, &state);
    assert!(
        crate::open_operations::request_replacement_after_dialog(
            &app,
            &state,
            crate::open_operations::PendingReplacement::OpenWorkbook,
        ),
        "Open must ask before replacing a workbook with worker input failure"
    );
    assert!(app.get_save_changes_open());
    assert_eq!(
        state.pending_replacement.get(),
        Some(crate::open_operations::PendingReplacement::OpenWorkbook)
    );
    assert!(
        app.get_status_left()
            .contains("cell edit targets missing sheet 99"),
        "Open replacement prompt must retain the worker failure: {}",
        app.get_status_left()
    );
    assert_status_is_accessible(&app);

    crate::open_operations::cancel_save_changes_dialog(&app, &state);
    assert!(crate::open_operations::request_replacement_after_dialog(
        &app,
        &state,
        crate::open_operations::PendingReplacement::NewWorkbook,
    ));
    let menu_service = std::sync::Arc::new(NativeMenuBar::new());
    crate::open_operations::discard_changes_and_resume(&app, &state, &menu_service);
    let replacement_generation = state.open_operations.borrow().document_generation();
    assert!(replacement_generation > generation);
    let replacement_revision = state.last_queued_worker_revision.get();
    assert_eq!(crate::worker_failure::status_message(&state), None);
    pump_worker_until(&app, &state, || {
        state.applied_worker_result_revision.get() >= replacement_revision
    });
    assert_eq!(state.unaccepted_worker_revision_message(), None);
    assert!(
        state.worker_input_failure.borrow().is_none(),
        "a successful replacement must discard the prior generation's worker input failure"
    );
}

/// UI-30: after creating the Checklist template, the window title, the sheet
/// tab, and the close prompt must all name `Checklist`. The prompt previously
/// said "Untitled workbook" because it only read the save path.
#[test]
fn dirty_close_prompt_names_the_created_template() {
    let (app, state) = close_test_app([]);
    let recovery = ScratchDirectory::new();
    attach_worker(&app, &state, &recovery.0, true);
    wire_close_actions(&app, &state);
    let menu_service = std::sync::Arc::new(NativeMenuBar::new());
    crate::actions::create_template_workbook(&app, &state, &menu_service, 3);
    app.window().show().expect("show root window");

    assert_eq!(
        state.current.borrow().name,
        "Checklist",
        "the created template supplies the document identity"
    );
    let title = app.get_window_title().to_string();
    assert!(
        title.starts_with("Checklist"),
        "the window title must name the created template, got {title:?}"
    );

    app.window()
        .dispatch_event(slint::platform::WindowEvent::CloseRequested);
    pump_worker_until(&app, &state, || {
        state.close_state.get() == close_operations::CloseState::DirtyDecision
    });

    assert!(
        app.get_save_changes_open(),
        "the dirty decision must be shown"
    );
    let document = app.get_save_changes_document().to_string();
    let prompt = app.get_save_changes_prompt().to_string();
    assert_eq!(
        document, "Checklist",
        "the close prompt must name the document the user is editing"
    );
    assert!(
        prompt.contains("Checklist") && !prompt.contains("Untitled"),
        "the prompt must agree with the title and tab, got {prompt:?}"
    );

    app.invoke_save_changes_cancel();
    assert!(!app.get_save_changes_open());
    assert!(
        app.window().is_visible(),
        "Cancel must keep the workbook open"
    );
}

/// Files in either recovery store, ignoring the lock files that stay behind.
fn recovery_files(directory: &Path) -> Vec<String> {
    let versioned = crate::cell_edit_recovery::versioned_directory_for(directory).unwrap();
    let mut found = Vec::new();
    for store in [directory.to_path_buf(), versioned] {
        let Ok(entries) = std::fs::read_dir(&store) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name != ".checkpoint.lock" && name != ".sheets-writer.lock" {
                found.push(name);
            }
        }
    }
    found
}

fn edited_workbook_with_recovery(
    recovery: &Path,
    save_path: Option<PathBuf>,
) -> (SheetsApp, Rc<GuiState>) {
    let (app, state) = close_test_app([]);
    attach_worker(&app, &state, recovery, true);
    let menu_service = std::sync::Arc::new(NativeMenuBar::new());
    register_cell_edit_action(&app, &state, &menu_service);
    close_operations::wire_save_changes_callbacks(&app, &state, &menu_service);
    close_operations::wire_window_close_handler(&app, &state);
    *state.save_path.borrow_mut() = save_path;
    app.invoke_commit_selected_cell("discard me".into());
    // Wait until the edit is journaled, so the recovery store really holds it.
    let revision = state.last_queued_worker_revision.get();
    pump_worker_until(&app, &state, || {
        state.applied_worker_result_revision.get() >= revision
    });
    app.window().show().expect("show root window");
    (app, state)
}

#[test]
fn discard_on_close_hides_the_window_and_clears_recovery_so_it_does_not_return() {
    let recovery = ScratchDirectory::new();
    let dir = recovery.0.join("state");
    let (app, state) = edited_workbook_with_recovery(&dir, None);
    assert!(
        !recovery_files(&dir).is_empty(),
        "the edit must be in recovery before closing"
    );

    app.window()
        .dispatch_event(slint::platform::WindowEvent::CloseRequested);
    assert_eq!(
        state.close_state.get(),
        close_operations::CloseState::DirtyDecision
    );
    assert!(app.get_save_changes_open());
    app.invoke_save_changes_discard();

    assert!(!app.window().is_visible(), "Discard closes the window");
    assert!(!app.get_save_changes_open());
    assert_eq!(
        recovery_files(&dir),
        Vec::<String>::new(),
        "discarded work must not stay in recovery"
    );
    // The next launch finds nothing to restore.
    drop(state.workbook_worker.borrow_mut().take());
    let (_next, restored) = crate::cell_edit_recovery::CellEditRecovery::open_at(&dir)
        .expect("reopen recovery after discard");
    assert!(restored.is_none(), "no discarded draft comes back");
}

#[test]
fn a_crash_without_an_intentional_close_leaves_recovery_intact() {
    let recovery = ScratchDirectory::new();
    let dir = recovery.0.join("state");
    let (_app, state) = edited_workbook_with_recovery(&dir, None);
    // Process death: the worker stops without any close handling.
    drop(state.workbook_worker.borrow_mut().take());
    let (_next, restored) = crate::cell_edit_recovery::CellEditRecovery::open_at(&dir)
        .expect("reopen recovery after a crash");
    let payload = restored.expect("the unsaved edit survives a crash");
    let workbook = crate::workbook_io::restore_workbook_from_snapshot(&payload).unwrap();
    assert_eq!(
        workbook.sheets[0].raw(CellRef::parse("A1").unwrap()),
        Some("discard me")
    );
}

#[test]
fn save_and_close_does_not_leave_the_saved_workbook_as_an_unsaved_draft() {
    let recovery = ScratchDirectory::new();
    let dir = recovery.0.join("state");
    let output = ScratchDirectory::new();
    let saved = output.0.join("kept.loomtable");
    let (app, state) = edited_workbook_with_recovery(&dir, Some(saved.clone()));

    app.window()
        .dispatch_event(slint::platform::WindowEvent::CloseRequested);
    pump_worker_until(&app, &state, || {
        state.close_state.get() == close_operations::CloseState::DirtyDecision
    });
    app.invoke_save_changes_save();
    pump_worker_until(&app, &state, || !app.window().is_visible());

    assert!(saved.exists(), "the workbook was saved");
    assert_eq!(recovery_files(&dir), Vec::<String>::new());
    drop(state.workbook_worker.borrow_mut().take());
    let (_next, restored) = crate::cell_edit_recovery::CellEditRecovery::open_at(&dir)
        .expect("reopen recovery after save and close");
    assert!(
        restored.is_none(),
        "a saved workbook must not return as a recovered unsaved draft"
    );
}

#[test]
fn closing_a_clean_workbook_also_clears_recovery() {
    let recovery = ScratchDirectory::new();
    let dir = recovery.0.join("state");
    let (app, state) = close_test_app([]);
    attach_worker(&app, &state, &dir, true);
    wire_close_actions(&app, &state);
    app.window().show().expect("show root window");
    assert!(
        !recovery_files(&dir).is_empty(),
        "startup checkpoint exists"
    );
    app.window()
        .dispatch_event(slint::platform::WindowEvent::CloseRequested);
    pump_worker_until(&app, &state, || !app.window().is_visible());
    assert_eq!(recovery_files(&dir), Vec::<String>::new());
}

/// Exercise UI-30 through CloseRequested, including the untouched workbook's
/// default identity rather than only a template or the name helper.
#[test]
fn hostile_dirty_close_untitled_prompt_agrees_with_window_title() {
    let (app, state) = close_test_app([]);
    state.current.borrow_mut().name = "Sheet1".into();
    let recovery = ScratchDirectory::new();
    attach_worker(&app, &state, &recovery.0, true);
    wire_close_actions(&app, &state);
    state.mark_content_dirty();
    sync_window_title(&app, &state);
    app.window().show().expect("show untitled workbook");
    assert_eq!(app.get_window_title().as_str(), "Untitled *");
    app.window()
        .dispatch_event(slint::platform::WindowEvent::CloseRequested);
    pump_worker_until(&app, &state, || {
        state.close_state.get() == close_operations::CloseState::DirtyDecision
    });
    assert_eq!(app.get_save_changes_document().as_str(), "Untitled");
    assert_eq!(
        app.get_save_changes_prompt().as_str(),
        "Save changes to \"Untitled\" before closing?"
    );
    app.invoke_save_changes_cancel();
    assert!(state.is_dirty());
    assert!(app.window().is_visible());
}

#[test]
fn quit_command_and_window_close_route_through_unsaved_work_guard() {
    assert!(local_menu::SUPPORTED_COMMANDS.contains(&"app.quit"));
    assert!(local_menu::SUPPORTED_COMMANDS.contains(&"loom sheets.quit"));
    assert!(local_menu::SUPPORTED_COMMANDS.contains(&"sheets.insert_chart"));
    let menu = local_menu::sheets_menu_bar();
    assert!(
        menu.find_item("sheets.insert_chart")
            .is_some_and(|item| item.is_enabled()),
        "Table -> Insert Chart must be enabled in the menu bar"
    );
    let quit_id = if cfg!(target_os = "macos") {
        "loom sheets.quit"
    } else {
        "app.quit"
    };
    assert!(
        menu.find_item(quit_id)
            .is_some_and(|item| item.is_enabled()),
        "menu bar Quit command {quit_id} must be enabled"
    );

    let (app, state) = close_test_app([]);
    let recovery = ScratchDirectory::new();
    attach_worker(&app, &state, &recovery.0, true);
    wire_close_actions(&app, &state);
    state.mark_content_dirty();
    app.window().show().expect("show dirty workbook");

    assert!(dispatch_command(&app, local_menu::QUIT_COMMAND_ID));
    pump_worker_until(&app, &state, || {
        state.close_state.get() == close_operations::CloseState::DirtyDecision
    });
    assert!(app.get_save_changes_open());
    assert!(app.get_save_changes_close_mode());

    app.invoke_save_changes_cancel();
    assert_eq!(state.close_state.get(), close_operations::CloseState::Idle);
    assert!(!app.get_save_changes_open());

    app.invoke_window_close();
    pump_worker_until(&app, &state, || {
        state.close_state.get() == close_operations::CloseState::DirtyDecision
    });
    assert!(app.get_save_changes_open());
    assert!(app.get_save_changes_close_mode());
    app.invoke_save_changes_cancel();
    assert!(app.window().is_visible());
}

#[test]
fn save_for_close_of_a_protected_workbook_exports_encrypted_xlsx_and_closes_only_then() {
    use crate::password_prompt;
    let recovery = ScratchDirectory::new();
    let recovery_dir = recovery.0.join("recovery");
    std::fs::create_dir_all(&recovery_dir).expect("create recovery directory");
    let output = recovery.0.join("protected-export.xlsx");
    let (app, state) = close_test_app([Some(output.clone())]);
    attach_worker(&app, &state, &recovery_dir, true);
    let menu_service = std::sync::Arc::new(NativeMenuBar::new());
    register_cell_edit_action(&app, &state, &menu_service);
    close_operations::wire_save_changes_callbacks(&app, &state, &menu_service);
    close_operations::wire_window_close_handler(&app, &state);
    password_prompt::wire(&app, &state);
    let dialog = app.global::<crate::PasswordState>();
    dialog.invoke_begin_set();
    dialog.invoke_submit("pass one".into(), "pass one".into());
    let deadline = Instant::now() + Duration::from_secs(5);
    while password_prompt::protection_pending() {
        password_prompt::settle_protection(&app, &state);
        assert!(Instant::now() < deadline, "the password never applied");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(password_prompt::is_protected_now());

    app.invoke_commit_selected_cell("2".into());
    app.window().show().expect("show root window");
    app.window()
        .dispatch_event(slint::platform::WindowEvent::CloseRequested);
    pump_worker_until(&app, &state, || {
        state.close_state.get() == close_operations::CloseState::DirtyDecision
    });
    app.invoke_save_changes_save();
    pump_worker_until(&app, &state, || !app.window().is_visible());

    let bytes = std::fs::read(&output).expect("the encrypted export must exist");
    assert!(
        loom_package::protect::is_encrypted(&bytes),
        "a protected Save for close must write an encrypted workbook"
    );
    assert_eq!(
        state.close_state.get(),
        close_operations::CloseState::Idle,
        "the close completed"
    );
}

#[test]
fn a_failed_encrypted_export_for_close_keeps_the_workbook_open() {
    use crate::password_prompt;
    let recovery = ScratchDirectory::new();
    let recovery_dir = recovery.0.join("recovery");
    std::fs::create_dir_all(&recovery_dir).expect("create recovery directory");
    let blocking_parent = recovery.0.join("regular-file");
    std::fs::write(&blocking_parent, b"not a directory").expect("create blocking parent file");
    let output = blocking_parent.join("protected.xlsx");
    let (app, state) = close_test_app([Some(output)]);
    attach_worker(&app, &state, &recovery_dir, true);
    let menu_service = std::sync::Arc::new(NativeMenuBar::new());
    register_cell_edit_action(&app, &state, &menu_service);
    close_operations::wire_save_changes_callbacks(&app, &state, &menu_service);
    close_operations::wire_window_close_handler(&app, &state);
    password_prompt::wire(&app, &state);
    let dialog = app.global::<crate::PasswordState>();
    dialog.invoke_begin_set();
    dialog.invoke_submit("pass one".into(), "pass one".into());
    let deadline = Instant::now() + Duration::from_secs(5);
    while password_prompt::protection_pending() {
        password_prompt::settle_protection(&app, &state);
        assert!(Instant::now() < deadline, "the password never applied");
        std::thread::sleep(Duration::from_millis(5));
    }
    app.invoke_commit_selected_cell("2".into());
    app.window().show().expect("show root window");
    app.window()
        .dispatch_event(slint::platform::WindowEvent::CloseRequested);
    pump_worker_until(&app, &state, || {
        state.close_state.get() == close_operations::CloseState::DirtyDecision
    });
    app.invoke_save_changes_save();
    pump_worker_until(&app, &state, || {
        !state.export_operations.borrow().has_pending()
            && state.close_state.get() != close_operations::CloseState::ExportingForClose
    });

    assert!(app.window().is_visible(), "a failed export must not close");
    assert_eq!(
        state.close_state.get(),
        close_operations::CloseState::DirtyDecision
    );
    assert!(
        app.get_save_changes_open(),
        "the Save choice is offered again"
    );
}

/// Opens a protected workbook whose close is waiting on a Save choice.
fn protected_close_fixture(output: PathBuf) -> (SheetsApp, std::rc::Rc<GuiState>, PathBuf) {
    use crate::password_prompt;
    let recovery = ScratchDirectory::new();
    let recovery_dir = recovery.0.join("recovery");
    std::fs::create_dir_all(&recovery_dir).expect("create recovery directory");
    let (app, state) = close_test_app([Some(output.clone())]);
    attach_worker(&app, &state, &recovery_dir, true);
    let menu_service = std::sync::Arc::new(NativeMenuBar::new());
    register_cell_edit_action(&app, &state, &menu_service);
    close_operations::wire_save_changes_callbacks(&app, &state, &menu_service);
    close_operations::wire_window_close_handler(&app, &state);
    password_prompt::wire(&app, &state);
    let dialog = app.global::<crate::PasswordState>();
    dialog.invoke_begin_set();
    dialog.invoke_submit("pass one".into(), "pass one".into());
    let deadline = Instant::now() + Duration::from_secs(5);
    while password_prompt::protection_pending() {
        password_prompt::settle_protection(&app, &state);
        assert!(Instant::now() < deadline, "the password never applied");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(password_prompt::is_protected_now());
    (app, state, recovery.0.clone())
}

#[test]
fn a_protected_close_save_exports_the_formula_bar_entry_not_the_old_cell() {
    let scratch = ScratchDirectory::new();
    let output = scratch.0.join("formula-entry.xlsx");
    let (app, state, _) = protected_close_fixture(output.clone());
    app.set_selected_cell("A1".into());
    app.invoke_commit_selected_cell("1".into());
    app.set_selection_formula("1".into());
    app.set_formula_edit_buffer("2".into());
    app.window().show().expect("show root window");
    app.window()
        .dispatch_event(slint::platform::WindowEvent::CloseRequested);
    pump_worker_until(&app, &state, || {
        state.close_state.get() == close_operations::CloseState::DirtyDecision
    });
    app.invoke_save_changes_save();
    // The first Save commits the open entry; the export waits until the worker accepts it.
    pump_worker_until(&app, &state, || {
        state.applied_worker_result_revision.get() >= state.last_queued_worker_revision.get()
            && !crate::open_operations::has_formula_draft(&app)
    });
    app.invoke_save_changes_save();
    pump_worker_until(&app, &state, || !app.window().is_visible());

    let bytes = std::fs::read(&output).expect("the encrypted export must exist");
    let imported = loom_sheets_core::xlsx::import_protected_xlsx(&bytes, "pass one")
        .expect("the export opens with its password");
    assert_eq!(
        imported.sheets[0].raw(CellRef::parse("A1").expect("cell")),
        Some("2"),
        "the export must hold the formula-bar entry, not the old cell value"
    );
}

#[test]
fn a_protected_close_export_waits_for_a_pending_password_change() {
    let scratch = ScratchDirectory::new();
    let output = scratch.0.join("pending-change.xlsx");
    let (app, state, _) = protected_close_fixture(output.clone());
    let dialog = app.global::<crate::PasswordState>();
    dialog.invoke_begin_set();
    dialog.invoke_submit("pass two".into(), "pass two".into());
    assert!(crate::password_prompt::protection_pending());

    state
        .close_state
        .set(close_operations::CloseState::DirtyDecision);
    let result = close_operations::save_for_close(&app, &state);
    assert_eq!(result, Ok(false));
    assert!(
        !output.exists(),
        "no export may start during a password change"
    );
    assert_eq!(
        state.close_state.get(),
        close_operations::CloseState::DirtyDecision,
        "the workbook stays open with the Save choice"
    );
    assert!(
        app.get_status_left().contains("Finish the password change"),
        "{}",
        app.get_status_left()
    );
}

#[test]
fn a_lossy_protected_close_export_keeps_the_workbook_open_until_the_same_save_is_repeated() {
    use crate::file_operation_completions::CompletionDrain;
    let (app, state) = close_test_app([None]);
    let lossy = CompletionDrain {
        #[cfg(test)]
        count: 0,
        outcomes: Vec::new(),
        save_outcomes: Vec::new(),
        successful_save_revisions: Vec::new(),
        successful_xlsx_exports: vec![(
            1,
            vec!["2 floating tables exported as OOXML tables; freeform canvas geometry is not preserved.".into()],
        )],
    };
    state.last_queued_worker_revision.set(1);
    state.applied_worker_result_revision.set(1);
    state
        .close_state
        .set(close_operations::CloseState::ExportingForClose);
    close_operations::process_tick(&app, &state, &lossy, None);
    assert_eq!(
        state.close_state.get(),
        close_operations::CloseState::DirtyDecision,
        "a lossy export must not close the workbook on its own"
    );
    assert!(
        app.get_status_left().contains("freeform canvas geometry"),
        "{}",
        app.get_status_left()
    );

    state
        .close_state
        .set(close_operations::CloseState::ExportingForClose);
    close_operations::process_tick(&app, &state, &lossy, None);
    assert_eq!(
        state.close_state.get(),
        close_operations::CloseState::Idle,
        "a second Save of the same revision is the explicit choice to close"
    );
}
