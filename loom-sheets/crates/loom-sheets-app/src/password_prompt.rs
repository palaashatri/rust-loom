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

use loom_sheets_core::persistence::WorkbookFile;
use slint::{ComponentHandle, SharedString};

use crate::workbook_io::LoadedWorkbook;
use crate::{GuiState, PasswordState, SheetsApp};

/// The message for a wrong password. The dialog shows it and keeps the
/// current workbook.
pub(crate) const WRONG_PASSWORD: &str = "The password is not correct";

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
    /// its replacement.
    candidate: Option<(PathBuf, String)>,
    /// Set while the dialog is open or a protected file is loading.
    prompt: Option<Prompt>,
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

/// Whether `path` is an encrypted XLSX that needs a password to open.
pub(crate) fn is_protected_file(path: &Path) -> bool {
    let xlsx = path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("xlsx") || ext.eq_ignore_ascii_case("xlsm"));
    xlsx && std::fs::read(path).is_ok_and(|bytes| loom_package::protect::is_encrypted(&bytes))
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

/// Hand the password to the worker, after clearing the recovery draft that
/// would otherwise keep the earlier, unprotected contents on disk. `None`
/// ends protection and leaves recovery to the next snapshot.
fn install(state: &GuiState, password: Option<String>) -> Result<(), String> {
    if let Some(worker) = state.workbook_worker.borrow().as_ref() {
        if password.is_some() {
            worker.discard_recovery().map_err(|error| {
                format!(
                    "could not clear the recovery draft, so protection was not applied: {error}"
                )
            })?;
        }
        worker.set_protection(password.clone());
    }
    STATE.with_borrow_mut(|state_| state_.current = password);
    Ok(())
}

/// The workbook is replaced by one that is not the protected file just
/// opened: end protection so it is not carried over.
pub(crate) fn unprotect(state: &GuiState) {
    if is_protected_now() {
        let _ = install(state, None);
    }
}

/// Called before a workbook replaces the one on screen. Installs the password
/// of the protected file being opened, or ends protection of the old one.
pub(crate) fn prepare_replacement(state: &GuiState, path: &Path) -> Result<(), String> {
    let candidate = STATE.with_borrow_mut(|state_| match state_.candidate.take() {
        Some((candidate_path, password)) if candidate_path == path => Some(password),
        other => {
            state_.candidate = other;
            None
        }
    });
    match candidate {
        Some(password) => install(state, Some(password)).inspect_err(|_| {
            // The file was not opened; the prompt is finished with.
            STATE.with_borrow_mut(|state_| state_.prompt = None);
        }),
        None => {
            unprotect(state);
            Ok(())
        }
    }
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

fn begin_set(app: &SheetsApp) {
    if is_busy() {
        app.set_status_left("Finish the password prompt first".into());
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
        if let Err(error) = install(state, Some(password.to_string())) {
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
                state_.candidate = Some((path.clone(), typed));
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
        begin_set(&app);
    });
    let (weak, gui) = (app.as_weak(), state.clone());
    dialog.on_remove(move || {
        let Some(app) = weak.upgrade() else { return };
        if crate::mutation_guard::refused(&app, &gui) {
            return;
        }
        if let Err(error) = install(&gui, None) {
            app.set_status_left(error.into());
            return;
        }
        close(&app);
        let status = match crate::record_workbook_snapshot(&gui) {
            Ok(()) => "Password removed. Crash recovery is on again.".to_string(),
            Err(error) => format!(
                "Password removed, but crash recovery could not restart: {error}. Save As to keep your work."
            ),
        };
        app.set_status_left(status.into());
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
