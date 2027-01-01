//! Password-protected documents (#150).
//!
//! The password lives in memory only, for as long as its document is open. A
//! protected document is never written to the recovery store: a draft would
//! put its text on disk unencrypted, so crash recovery is off for it and the
//! dialog says so.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use loom_desktop::NativeMenuBar;
use loom_package::protect;
use slint::{ComponentHandle, SharedString};

use crate::{docx_actions, recovery, recovery_draft, GuiState, PasswordState, WriterApp};

#[derive(Default)]
struct State {
    password: Option<String>,
    /// The file on disk is encrypted, even if the password was just removed.
    file_protected: bool,
    /// The password changed and the file does not show it yet.
    changed: bool,
    /// The encrypted file the dialog is asking about.
    opening: Option<PathBuf>,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::default();
}

pub(crate) fn suppresses_recovery() -> bool {
    STATE.with_borrow(|state| state.password.is_some() || state.file_protected)
}

pub(crate) fn has_unsaved_change() -> bool {
    STATE.with_borrow(|state| state.changed)
}

/// The open document is being replaced: its password goes with it.
pub(crate) fn forget() {
    STATE.with_borrow_mut(|state| *state = State::default());
}

/// `status` for an export that is written in the clear although the document
/// has a password. The warning leads, so an eliding status bar keeps it.
pub(crate) fn unprotected(status: String) -> String {
    if STATE.with_borrow(|state| state.password.is_some()) {
        format!("Warning: not password-protected. {status}")
    } else {
        status
    }
}

pub(crate) fn is_encrypted_file(path: &Path) -> bool {
    std::fs::read(path).is_ok_and(|bytes| protect::is_encrypted(&bytes))
}

/// A recovered draft whose file has been encrypted since would otherwise be
/// saved over it in the clear: it loses the path, so Save asks for one.
pub(crate) fn detach_protected_source(
    mut draft: crate::recovery_draft::RecoveredDraft,
) -> crate::recovery_draft::RecoveredDraft {
    draft.source = draft.source.filter(|path| !is_encrypted_file(path));
    draft
}

/// Refuse a plaintext write over a file that is encrypted on disk while this
/// session holds no protection for it, for example when another window protected
/// it after this one opened it. Writing it would drop the protection unseen.
pub(crate) fn check_destination(path: &Path) -> Result<(), String> {
    let protected_here =
        STATE.with_borrow(|state| state.password.is_some() || state.file_protected);
    if protected_here || !is_encrypted_file(path) {
        return Ok(());
    }
    Err(format!(
        "{} is password protected on disk; it was not overwritten. Save As to write a new file.",
        path.display()
    ))
}

/// The bytes to write for the open document.
pub(crate) fn seal(bytes: Vec<u8>) -> Result<Vec<u8>, String> {
    STATE.with_borrow(|state| match &state.password {
        Some(password) => protect::encrypt(&bytes, password)
            .map_err(|error| format!("could not encrypt the document: {error}")),
        None => Ok(bytes),
    })
}

/// Whether the open document is sealed with a password on its next write.
pub(crate) fn is_protected() -> bool {
    STATE.with_borrow(|state| state.password.is_some())
}

/// A write succeeded, so the file now matches the protection chosen.
pub(crate) fn saved() {
    STATE.with_borrow_mut(|state| {
        state.file_protected = state.password.is_some();
        state.changed = false;
    });
}

#[cfg(test)]
pub(crate) fn adopt_for_test(password: &str) {
    STATE.with_borrow_mut(|state| {
        state.password = Some(password.to_owned());
        state.file_protected = true;
    });
}

/// The open document came from a file encrypted with `password`.
pub(crate) fn adopt(app: &WriterApp, password: String) {
    recovery::end_replaced_session(app);
    STATE.with_borrow_mut(|state| {
        state.password = Some(password);
        state.file_protected = true;
    });
}

/// Set or remove the password of the open document. Fails, changing nothing, when
/// a stored recovery copy of the document cannot be retired: a plaintext draft
/// must not outlive the protection that was asked for. Returns how many older
/// plaintext drafts of the file were kept, because no identity ties them to the document.
fn change(state: &GuiState, password: Option<String>) -> Result<usize, String> {
    let file_protected = STATE.with_borrow(|state| state.file_protected);
    let source = state.save_path.borrow().clone();
    // An unprotected document's newest state may exist only in the recovery
    // store. A backup of it is set aside with the drafts, so a refusal keeps it.
    let backup = if suppresses_recovery() {
        None
    } else {
        let package = loom_writer_core::save_document(&state.current.borrow())
            .map_err(|error| format!("could not prepare recovery data: {error}"))?;
        Some(recovery_draft::encode(
            source.as_deref(),
            &state.current.borrow().id,
            &package,
        ))
    };
    let protected = password.is_some();
    let identity = state.current.borrow().id.clone();
    let retirement = recovery::begin_retirement(source.as_deref(), Some(&identity), backup)?;
    let kept = retirement.unidentified_kept();
    retirement
        .marking_protection(source.as_deref(), protected)
        .commit(|| {
            STATE.with_borrow_mut(|current| {
                current.password = password;
                current.file_protected = file_protected;
                current.changed = true;
            });
        })?;
    Ok(kept)
}

/// The status line's note about plaintext drafts that a protection change kept.
fn kept_drafts_note(kept: usize) -> String {
    match kept {
        0 => String::new(),
        1 => " One older unsaved draft of this file was kept in crash recovery, unencrypted, \
              because it cannot be tied to this document."
            .into(),
        count => format!(
            " {count} older unsaved drafts of this file were kept in crash recovery, unencrypted, \
             because they cannot be tied to this document."
        ),
    }
}

/// Show the set/remove dialog for the open document.
pub(crate) fn open_settings(app: &WriterApp) {
    let dialog = app.global::<PasswordState>();
    dialog.set_setting(true);
    dialog.set_protected(STATE.with_borrow(|state| state.password.is_some()));
    dialog.set_error(SharedString::default());
    dialog.set_open(true);
}

/// Ask for the password if `path` is encrypted; `true` when it is, so the
/// caller's ordinary open must not run.
pub(crate) fn prompt_if_encrypted(app: &WriterApp, path: &Path) -> bool {
    if !is_encrypted_file(path) {
        return false;
    }
    STATE.with_borrow_mut(|state| state.opening = Some(path.to_path_buf()));
    let dialog = app.global::<PasswordState>();
    dialog.set_setting(false);
    dialog.set_file_name(SharedString::from(
        path.file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default(),
    ));
    dialog.set_error(SharedString::default());
    dialog.set_open(true);
    true
}

fn open_with(
    app: &WriterApp,
    state: &GuiState,
    menu_service: &Option<Arc<NativeMenuBar>>,
    path: &Path,
    password: &str,
) -> Result<(), String> {
    let bytes = std::fs::read(path).map_err(|error| format!("read {}: {error}", path.display()))?;
    let package = protect::decrypt(&bytes, password).map_err(|error| error.to_string())?;
    if crate::save_flow::is_word_path(path) {
        let mut prepared = docx_actions::prepare_docx_bytes(path, &package)?;
        prepared.password = Some(password.to_owned());
        docx_actions::open_prepared_docx_import(app, state, prepared, menu_service, false);
    } else {
        let document = loom_writer_core::load_document(&package)
            .map_err(|error| format!("load {}: {error}", path.display()))?;
        crate::replace_opened_document(app, state, path.to_path_buf(), document);
        adopt(app, password.to_owned());
        crate::sync_writer_menu_if_present(menu_service, app, state);
        crate::start_hub::record_recent_document(path);
        app.set_status_left(SharedString::from(format!("Opened {}", path.display())));
    }
    Ok(())
}

pub(crate) fn wire(
    app: &WriterApp,
    state: &Rc<GuiState>,
    menu_service: &Option<Arc<NativeMenuBar>>,
) {
    let dialog = app.global::<PasswordState>();
    let (app_ref, gui, menu) = (app.as_weak(), state.clone(), menu_service.clone());
    dialog.on_submit(move |password, confirm| {
        let Some(app) = app_ref.upgrade() else { return };
        let dialog = app.global::<PasswordState>();
        if password.is_empty() {
            dialog.set_error("Enter a password".into());
            return;
        }
        if dialog.get_setting() {
            if password != confirm {
                dialog.set_error("The two passwords do not match".into());
                return;
            }
            let kept = match change(&gui, Some(password.to_string())) {
                Ok(kept) => kept,
                Err(error) => {
                    dialog.set_error(error.into());
                    return;
                }
            };
            app.set_document_dirty(true);
            app.set_status_left(
                format!(
                    "Password set. Save to apply it; crash recovery is off for this document.{}",
                    kept_drafts_note(kept)
                )
                .into(),
            );
        } else {
            let Some(path) = STATE.with_borrow(|state| state.opening.clone()) else {
                return;
            };
            if let Err(error) = open_with(&app, &gui, &menu, &path, &password) {
                dialog.set_error(error.into());
                return;
            }
        }
        dialog.set_open(false);
        app.invoke_focus_page();
    });
    let app_ref = app.as_weak();
    let gui = state.clone();
    dialog.on_remove(move || {
        let Some(app) = app_ref.upgrade() else { return };
        let kept = match change(&gui, None) {
            Ok(kept) => kept,
            Err(error) => {
                app.global::<PasswordState>().set_error(error.into());
                return;
            }
        };
        app.set_document_dirty(true);
        app.set_status_left(
            format!(
                "Password removed. Save to apply it.{}",
                kept_drafts_note(kept)
            )
            .into(),
        );
        app.global::<PasswordState>().set_open(false);
        app.invoke_focus_page();
    });
    let app_ref = app.as_weak();
    dialog.on_cancel(move || {
        let Some(app) = app_ref.upgrade() else { return };
        STATE.with_borrow_mut(|state| state.opening = None);
        app.global::<PasswordState>().set_open(false);
        app.invoke_focus_page();
    });
}

#[cfg(test)]
#[path = "protection_tests.rs"]
mod tests;
