//! Password-protected workbooks in Sheets (#150).
//!
//! Opening an encrypted XLSX asks for its password. The password is kept in
//! memory only, for as long as the workbook it protects is on screen, and is
//! handed to the workbook worker, which keeps the workbook out of recovery and
//! seals XLSX exports (see `workbook_worker`). Replacing the workbook ends the
//! protection unless the replacement is the protected file just opened.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use loom_sheets_core::persistence::WorkbookFile;
use slint::{ComponentHandle, SharedString};

use crate::open_operations::OpenOperation;
use crate::workbook_io::LoadedWorkbook;
use crate::workbook_worker::WorkbookResult;
use crate::{GuiState, PasswordState, SheetsApp};

/// How long Remove Password waits for the worker to confirm the recovery
/// checkpoint of the unprotected workbook.
const RECOVERY_CONFIRM_WAIT: Duration = Duration::from_secs(30);

/// The message for a wrong password. The dialog shows it and keeps the
/// current workbook.
pub(crate) const WRONG_PASSWORD: &str = "The password is not correct";

/// The open worker's result for an encrypted XLSX opened without a password.
/// The UI turns it into the password prompt; it is never shown as an error.
pub(crate) const PASSWORD_REQUIRED: &str = "This workbook needs a password";

#[derive(Default)]
struct Prompt {
    /// The encrypted file the dialog asks about; `None` while setting a password.
    path: Option<PathBuf>,
    /// The dirty-replacement decision the open already has.
    dirty_authorized: Option<u64>,
    /// The file is loading with the typed password; the dialog is closed.
    loading: bool,
}

#[derive(Default)]
struct State {
    /// Password of the workbook on screen.
    current: Option<String>,
    /// Password for the protected file whose load is running or waiting for
    /// its replacement, with the open that asked for it. Only that open can
    /// hand the password over: a cancelled, superseded or failed open drops it.
    candidate: Option<(OpenOperation, PathBuf, String)>,
    /// Set while the dialog is open or a protected file is loading.
    prompt: Option<Prompt>,
    /// Remove Password is waiting for the worker to confirm a checkpoint.
    recovery_confirmation: Option<PendingConfirmation>,
}

#[derive(Clone, Copy)]
struct PendingConfirmation {
    /// The checkpoint's worker revision; a newer result confirms it too.
    revision: u64,
    deadline: Instant,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::default();
}

/// Whether the workbook on screen is password protected.
pub(crate) fn is_protected_now() -> bool {
    STATE.with_borrow(|state| state.current.is_some())
}

/// Whether the password dialog is open or a protected file is loading. Other
/// file commands wait until it is settled.
pub(crate) fn is_busy() -> bool {
    STATE.with_borrow(|state| state.prompt.is_some())
}

/// The loader for an open from the picker or Recents. It runs on the open
/// worker, so the encryption check never blocks the UI thread: an encrypted
/// file comes back as `PASSWORD_REQUIRED` and the UI asks for its password.
pub(crate) fn load_for_open(path: &Path) -> Result<LoadedWorkbook, String> {
    let bytes = std::fs::read(path).map_err(|error| format!("read {}: {error}", path.display()))?;
    let xlsx = path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("xlsx") || ext.eq_ignore_ascii_case("xlsm"));
    if xlsx && loom_package::protect::is_encrypted(&bytes) {
        return Err(PASSWORD_REQUIRED.to_string());
    }
    crate::workbook_io::load_workbook_bytes(path, &bytes)
}

/// Read a protected XLSX with `password`. A wrong password loads nothing.
pub(crate) fn load_protected(path: &Path, password: &str) -> Result<LoadedWorkbook, String> {
    let bytes = std::fs::read(path).map_err(|error| format!("read {}: {error}", path.display()))?;
    let imported = loom_sheets_core::xlsx::import_protected_xlsx(&bytes, password)?;
    if imported.sheets.is_empty() {
        return Err("xlsx workbook has no worksheets".to_string());
    }
    Ok(LoadedWorkbook {
        workbook: WorkbookFile {
            sheets: imported.sheets,
            active: 0,
        },
        warnings: imported.warnings,
    })
}

/// Change the protection of the workbook on screen, in place. The worker
/// applies it in its mailbox order and clears the recovery draft first when
/// protection starts (see `set_protection_confirmed`). A failed change leaves
/// both the worker and the prompt as they were.
fn apply_in_place(state: &GuiState, password: Option<String>) -> Result<(), String> {
    if let Some(worker) = state.workbook_worker.borrow().as_ref() {
        worker.set_protection_confirmed(password.clone())?;
    }
    STATE.with_borrow_mut(|state_| state_.current = password);
    Ok(())
}

/// The workbook is replaced by one that is not the protected file just
/// opened. Returns whether protection was on, so the caller submits the new
/// workbook with its protection (`record_workbook_snapshot`) and the worker
/// stops using the old one.
pub(crate) fn unprotect() -> bool {
    let was_protected = is_protected_now();
    STATE.with_borrow_mut(|state_| {
        state_.current = None;
        // A protected load still running was for the workbook being replaced.
        // Its completion is now stale and would never clear the prompt.
        if state_.prompt.as_ref().is_some_and(|prompt| prompt.loading) {
            state_.prompt = None;
            state_.candidate = None;
        }
    });
    was_protected
}

/// Called before a workbook replaces the one on screen. Takes the password of
/// the protected file being opened when `operation` is the open that asked for
/// it, or ends protection of the old workbook. Returns whether the replacement
/// must be submitted to the worker with its protection: it is protected now,
/// or it was before.
pub(crate) fn prepare_replacement(path: &Path, operation: Option<OpenOperation>) -> bool {
    let candidate = STATE.with_borrow_mut(|state_| match state_.candidate.take() {
        Some((candidate_operation, candidate_path, password))
            if candidate_path == path
                && operation.is_some_and(|op| op.is_same_operation(candidate_operation)) =>
        {
            Some(password)
        }
        _ => None,
    });
    match candidate {
        Some(password) => {
            // The replacement carries the protection to the worker when it is
            // submitted; nothing is sent here, so the old workbook is never
            // left unprotected in the worker's mailbox.
            STATE.with_borrow_mut(|state_| state_.current = Some(password));
            true
        }
        None => unprotect(),
    }
}

/// Drop the password of an open that was cancelled or is no longer wanted.
pub(crate) fn forget_candidate() {
    STATE.with_borrow_mut(|state_| state_.candidate = None);
}

/// The password the workbook on screen is protected with, for the worker.
#[cfg(test)]
pub(crate) fn has_candidate() -> bool {
    STATE.with_borrow(|state_| state_.candidate.is_some())
}

pub(crate) fn current_password() -> Option<String> {
    STATE.with_borrow(|state_| state_.current.clone())
}

fn show(app: &SheetsApp, setting: bool, file_name: &str) {
    let dialog = app.global::<PasswordState>();
    dialog.set_setting(setting);
    dialog.set_protected(is_protected_now());
    dialog.set_file_name(SharedString::from(file_name));
    dialog.set_error(SharedString::default());
    dialog.set_open(true);
}

/// Ask for the password of the encrypted `path` before it opens.
pub(crate) fn ask_to_open(app: &SheetsApp, path: PathBuf, dirty_authorized: Option<u64>) {
    let file_name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    STATE.with_borrow_mut(|state| {
        state.prompt = Some(Prompt {
            path: Some(path),
            dirty_authorized,
            loading: false,
        });
    });
    show(app, false, &file_name);
    app.set_status_left(SharedString::from(format!(
        "Enter the password for {file_name}"
    )));
}

/// A load for the open dialog finished. Returns `true` when the prompt handled
/// the failure (a wrong password reopens the dialog). Otherwise the caller
/// continues its normal success or failure path.
pub(crate) fn load_finished(app: &SheetsApp, path: &Path, error: Option<&str>) -> bool {
    let ours = STATE.with_borrow(|state| {
        state
            .prompt
            .as_ref()
            .is_some_and(|prompt| prompt.loading && prompt.path.as_deref() == Some(path))
    });
    if !ours {
        return false;
    }
    let file_name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    match error {
        None => {
            STATE.with_borrow_mut(|state| state.prompt = None);
            false
        }
        Some(WRONG_PASSWORD) => {
            STATE.with_borrow_mut(|state| {
                state.candidate = None;
                state.prompt = Some(Prompt {
                    path: Some(path.to_path_buf()),
                    dirty_authorized: None,
                    loading: false,
                });
            });
            show(app, false, &file_name);
            app.global::<PasswordState>()
                .set_error(SharedString::from(WRONG_PASSWORD));
            true
        }
        Some(_) => {
            STATE.with_borrow_mut(|state| {
                state.candidate = None;
                state.prompt = None;
            });
            false
        }
    }
}

fn begin_set(app: &SheetsApp, state: &GuiState) {
    if is_busy() {
        app.set_status_left("Finish the password prompt first".into());
        return;
    }
    // An open still loading may turn out to be encrypted and take over the
    // dialog, so Set Password waits for it.
    if state.open_operations.borrow().has_active_operation() {
        app.set_status_left("Finish opening the workbook first".into());
        return;
    }
    STATE.with_borrow_mut(|state| state.prompt = Some(Prompt::default()));
    show(app, true, "");
}

fn close(app: &SheetsApp) {
    app.global::<PasswordState>().set_open(false);
    STATE.with_borrow_mut(|state| state.prompt = None);
}

fn submit(app: &SheetsApp, state: &Rc<GuiState>, password: &str, confirm: &str) {
    let dialog = app.global::<PasswordState>();
    let Some(prompt) = STATE.with_borrow(|state| {
        state
            .prompt
            .as_ref()
            .map(|p| (p.path.clone(), p.dirty_authorized))
    }) else {
        return;
    };
    if password.is_empty() {
        dialog.set_error("Enter a password".into());
        return;
    }
    let Some(path) = prompt.0 else {
        // Setting or changing the password of the workbook on screen.
        if password != confirm {
            dialog.set_error("The two passwords do not match".into());
            return;
        }
        if let Err(error) = apply_in_place(state, Some(password.to_string())) {
            dialog.set_error(error.into());
            return;
        }
        close(app);
        app.set_status_left(
            "Password set. Crash recovery is off for this workbook; XLSX exports are encrypted."
                .into(),
        );
        return;
    };
    let typed = password.to_string();
    let load_password = typed.clone();
    let started = state.open_operations.borrow_mut().start_picker_load_with(
        path.clone(),
        state.worker_revision.get(),
        move |file| load_protected(file, &load_password),
    );
    match started {
        Ok(operation) => {
            if let Some(revision) = prompt.1 {
                state
                    .open_operations
                    .borrow_mut()
                    .authorize_dirty_replacement(operation, revision);
            }
            STATE.with_borrow_mut(|state_| {
                state_.candidate = Some((operation, path.clone(), typed));
                if let Some(open) = state_.prompt.as_mut() {
                    open.loading = true;
                }
            });
            dialog.set_open(false);
            app.set_status_left(SharedString::from(format!("Opening {}…", path.display())));
        }
        Err(error) => dialog.set_error(error.into()),
    }
}

/// Queue a recovery checkpoint of the unprotected workbook and remember that
/// Remove Password waits for its confirmation. Nothing here blocks: the worker
/// timer calls `check_recovery_confirmation` with the worker's results.
fn begin_recovery_confirmation(state: &GuiState) -> Result<(), String> {
    if state.workbook_worker.borrow().is_none() {
        return Err("the workbook worker is not running".into());
    }
    crate::record_workbook_snapshot(state)?;
    let pending = PendingConfirmation {
        revision: state.last_queued_worker_revision.get(),
        deadline: Instant::now() + RECOVERY_CONFIRM_WAIT,
    };
    STATE.with_borrow_mut(|state_| state_.recovery_confirmation = Some(pending));
    Ok(())
}

/// Called on every worker tick with the worker's newest result, if one was
/// taken. Reports Remove Password's outcome once the worker has confirmed the
/// checkpoint, or once the wait has run out.
pub(crate) fn check_recovery_confirmation(app: &SheetsApp, result: Option<&WorkbookResult>) {
    let Some(pending) = STATE.with_borrow(|state_| state_.recovery_confirmation) else {
        return;
    };
    let outcome = match result.filter(|result| result.revision >= pending.revision) {
        Some(result) => match &result.recovery_error {
            None => Ok(()),
            Some(error) => Err(error.clone()),
        },
        None if Instant::now() < pending.deadline => return,
        None => Err("the worker did not confirm a recovery checkpoint in time".to_string()),
    };
    STATE.with_borrow_mut(|state_| state_.recovery_confirmation = None);
    let status = match outcome {
        Ok(()) => "Password removed. Crash recovery is on again.".to_string(),
        Err(error) => format!(
            "Password removed, but crash recovery could not restart: {error}. Save As to keep your work."
        ),
    };
    app.set_status_left(status.into());
}

/// Route the dialog's callbacks and the Set/Change/Remove Password command.
pub(crate) fn wire(app: &SheetsApp, state: &Rc<GuiState>) {
    let dialog = app.global::<PasswordState>();
    let (weak, gui) = (app.as_weak(), state.clone());
    dialog.on_submit(move |password, confirm| {
        let Some(app) = weak.upgrade() else { return };
        if crate::mutation_guard::refused(&app, &gui) {
            return;
        }
        submit(&app, &gui, &password, &confirm);
    });
    let (weak, gui) = (app.as_weak(), state.clone());
    dialog.on_begin_set(move || {
        let Some(app) = weak.upgrade() else { return };
        if crate::close_operations::blocks_admission(&gui) {
            return;
        }
        begin_set(&app, &gui);
    });
    let (weak, gui) = (app.as_weak(), state.clone());
    dialog.on_remove(move || {
        let Some(app) = weak.upgrade() else { return };
        if crate::mutation_guard::refused(&app, &gui) {
            return;
        }
        if let Err(error) = apply_in_place(&gui, None) {
            app.set_status_left(error.into());
            return;
        }
        close(&app);
        // Recovery is back on only once the worker has committed a checkpoint
        // of the unprotected workbook: the worker timer reports that.
        match begin_recovery_confirmation(&gui) {
            Ok(()) => app.set_status_left("Password removed. Confirming crash recovery…".into()),
            Err(error) => app.set_status_left(
                format!(
                    "Password removed, but crash recovery could not restart: {error}. Save As to keep your work."
                )
                .into(),
            ),
        }
    });
    let weak = app.as_weak();
    dialog.on_cancel(move || {
        if let Some(app) = weak.upgrade() {
            close(&app);
        }
    });
}

#[cfg(test)]
#[path = "password_prompt_tests.rs"]
mod tests;
