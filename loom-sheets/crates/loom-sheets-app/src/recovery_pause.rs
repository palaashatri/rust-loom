//! Edit admission while durable recovery cannot keep up.
//!
//! The workbook worker latches a recovery failure (a failed journal append, a
//! failed checkpoint, or a failed compaction). While it is latched Sheets does
//! not admit new cell edits, shows why, and offers a retry. Retry sends the
//! whole workbook as a complete checkpoint; only that checkpoint, a Save, or a
//! Save As that really reaches durable recovery clears the pause.

use std::rc::Rc;

use slint::{ComponentHandle, SharedString};

use crate::{GuiState, SheetsApp};

/// Appended to the window title for as long as edits are blocked, so the
/// pause stays visible when other status text changes.
pub(crate) const TITLE_SUFFIX: &str = " \u{2014} recovery paused";

/// Why recovery is paused, if it is.
pub(crate) fn paused_reason(state: &GuiState) -> Option<String> {
    // The title refresh can run while the worker slot is being replaced.
    state
        .workbook_worker
        .try_borrow()
        .ok()?
        .as_ref()
        .and_then(crate::workbook_worker::WorkbookWorker::recovery_pause)
}

/// Why Retry Recovery leaves a store closed when it holds a draft from an
/// earlier session: this window's workbook must not be written over it.
pub(crate) const EARLIER_DRAFT_WAITING: &str = "an earlier unsaved draft is waiting in recovery storage. Restart Loom to restore it, or use Save As to keep this work";

/// Plain wording for a recovery store that could not be opened.
pub(crate) fn describe_open_failure(error: &str) -> String {
    if error.contains("already has an active writer") {
        "another Loom window is holding this workbook's recovery storage. Close that window first"
            .to_string()
    } else {
        error.to_string()
    }
}

fn rejection_message(reason: &str, protected: bool) -> String {
    format!(
        "Edit not applied: Loom cannot keep your changes safe right now ({reason}). \
         Choose Retry Recovery in the command palette, or {}.",
        keep_work_hint(protected)
    )
}

/// How the user keeps their work while recovery cannot. A protected workbook
/// cannot be saved natively, so its work is kept by an encrypted XLSX export.
pub(crate) fn keep_work_hint(protected: bool) -> &'static str {
    if protected {
        "export an encrypted XLSX to keep your work"
    } else {
        "use Save As to keep your work"
    }
}

/// The status for a finished retry, or `None` when a password status was
/// written in the same tick and must not be replaced.
pub(crate) fn retry_outcome_status(
    paused: Option<&str>,
    protected: bool,
    password_status_written: bool,
) -> Option<String> {
    if password_status_written {
        return None;
    }
    Some(match paused {
        None => restored_message(protected).to_string(),
        Some(reason) => format!(
            "Recovery retry failed: {reason}. Free disk space and retry, or {}.",
            keep_work_hint(protected)
        ),
    })
}

/// Refuse a new edit while recovery is paused. Call before changing the
/// workbook so a refused edit leaves no trace.
pub(crate) fn reject_edit(app: &SheetsApp, state: &GuiState) -> bool {
    let Some(reason) = paused_reason(state) else {
        return false;
    };
    app.set_recovery_paused(true);
    app.set_status_left(SharedString::from(rejection_message(
        &reason,
        crate::password_prompt::is_protected_now(),
    )));
    true
}

/// Send the whole workbook to the worker as a complete recovery checkpoint.
pub(crate) fn retry(app: &SheetsApp, state: &GuiState) -> bool {
    if state.workbook_worker.borrow().is_none() {
        app.set_status_left("Recovery is not running for this workbook.".into());
        return false;
    }
    if paused_reason(state).is_none() {
        app.set_recovery_paused(false);
        app.set_status_left(
            nothing_to_retry_message(crate::password_prompt::is_protected_now()).into(),
        );
        return false;
    }
    if crate::close_operations::reject_admission(app, state) {
        return false;
    }
    match crate::record_workbook_snapshot(state) {
        Ok(()) => {
            state
                .recovery_retry_revision
                .set(Some(state.worker_revision.get()));
            app.set_status_left("Retrying recovery…".into());
            true
        }
        Err(error) => {
            app.set_status_left(SharedString::from(format!(
                "Recovery retry could not start: {error}"
            )));
            false
        }
    }
}

/// Mirror the worker's recovery state into the UI and report a finished retry.
/// Runs on every worker tick.
pub(crate) fn sync(app: &SheetsApp, state: &GuiState) {
    sync_with(app, state, false);
}

/// `sync`, given whether a password status was written earlier in this tick.
/// A finished retry does not replace that status: the password change's
/// outcome is the one the user must see.
pub(crate) fn sync_with(app: &SheetsApp, state: &GuiState, password_status_written: bool) {
    let paused = paused_reason(state);
    if app.get_recovery_paused() != paused.is_some() {
        app.set_recovery_paused(paused.is_some());
        crate::sync_window_title(app, state);
        if let (Some(reason), None) = (&paused, state.recovery_retry_revision.get()) {
            let protected = crate::password_prompt::is_protected_now();
            if let Some(status) =
                new_pause_status(reason, state.is_dirty(), protected, password_status_written)
            {
                app.set_status_left(SharedString::from(status));
            }
        }
    }
    let Some(revision) = state.recovery_retry_revision.get() else {
        return;
    };
    if state.applied_worker_result_revision.get() < revision {
        return;
    }
    state.recovery_retry_revision.set(None);
    let protected = crate::password_prompt::is_protected_now();
    if let Some(status) =
        retry_outcome_status(paused.as_deref(), protected, password_status_written)
    {
        app.set_status_left(SharedString::from(status));
    }
}

/// The status for a recovery pause that began in this tick. A password status
/// written in the same tick is the outcome the user must see, so it is kept.
/// An edit already on screen when recovery failed is kept too, but recovery
/// has not confirmed it, and a protected workbook's retry clears the pause
/// without keeping that edit in recovery.
pub(crate) fn new_pause_status(
    reason: &str,
    has_unconfirmed_edits: bool,
    protected: bool,
    password_status_written: bool,
) -> Option<String> {
    if password_status_written {
        return None;
    }
    let kept = match (has_unconfirmed_edits, protected) {
        (false, _) => "",
        (true, true) => {
            " Your latest changes are still on screen, but recovery has not confirmed them. \
             Retry Recovery clears this pause; an encrypted XLSX export keeps the work."
        }
        (true, false) => {
            " Your latest changes are still on screen, but recovery has not confirmed them; \
             Retry Recovery, Save, or Save As keeps them."
        }
    };
    Some(format!(
        "Recovery paused: {reason}.{kept} New edits are blocked until recovery works again. \
         Choose Retry Recovery in the command palette, or {}.",
        keep_work_hint(protected)
    ))
}

pub(crate) fn wire(app: &SheetsApp, state: &Rc<GuiState>) {
    let app_ref = app.as_weak();
    let state = Rc::clone(state);
    app.on_retry_recovery(move || {
        if let Some(app) = app_ref.upgrade() {
            retry(&app, &state);
        }
    });
}

/// The status once a retry has restored recovery. A protected workbook is not
/// checkpointed, so the retry only clears the outgoing draft: its changes are
/// not recoverable and the status must not say they are.
pub(crate) fn restored_message(protected: bool) -> &'static str {
    if protected {
        "Recovery paused cleared. Crash recovery is off for this protected workbook, so your changes are not kept in recovery. Export an encrypted XLSX to keep them."
    } else {
        "Recovery restored. Your changes are protected again."
    }
}

/// The status when Retry Recovery finds no latched failure. A protected
/// workbook writes no recovery checkpoint, so "working" would mislead.
pub(crate) fn nothing_to_retry_message(protected: bool) -> &'static str {
    if protected {
        "Crash recovery is off for this protected workbook, so there is nothing to retry. Export an encrypted XLSX to keep your changes."
    } else {
        "Recovery is working; there is nothing to retry."
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_protected_retry_does_not_claim_changes_are_recoverable() {
        let message = restored_message(true);
        assert!(
            !message.contains("protected again"),
            "only the outgoing draft was cleared, so nothing is recoverable: {message}"
        );
        assert!(message.contains("not kept in recovery"), "{message}");
        assert!(
            message.contains("Export an encrypted XLSX") && !message.contains("Save"),
            "a protected workbook is kept by exporting it encrypted, not by Save: {message}"
        );
        assert_eq!(
            restored_message(false),
            "Recovery restored. Your changes are protected again."
        );
    }

    #[test]
    fn a_protected_retry_with_nothing_latched_does_not_say_recovery_is_working() {
        let message = nothing_to_retry_message(true);
        assert!(
            !message.contains("is working"),
            "a protected workbook has no recovery checkpoint to be working: {message}"
        );
        assert!(message.contains("Export an encrypted XLSX"), "{message}");
        assert_eq!(
            nothing_to_retry_message(false),
            "Recovery is working; there is nothing to retry."
        );
    }

    #[test]
    fn protected_recovery_messages_point_to_the_encrypted_export_not_save() {
        let messages = [
            rejection_message("disk full", true),
            retry_outcome_status(Some("disk full"), true, false).expect("a status"),
        ];
        for message in messages {
            assert!(!message.contains("Save"), "{message}");
            assert!(message.contains("encrypted XLSX"), "{message}");
        }
        assert!(rejection_message("disk full", false).contains("Save As"));
    }

    #[test]
    fn a_password_status_written_in_the_same_tick_is_not_overwritten() {
        assert_eq!(retry_outcome_status(None, false, true), None);
        assert_eq!(retry_outcome_status(Some("disk full"), true, true), None);
        assert!(retry_outcome_status(None, false, false).is_some());
    }
}

#[cfg(test)]
mod pause_status_tests {
    use super::new_pause_status;

    #[test]
    fn a_protected_pause_says_retry_clears_it_and_the_export_keeps_the_work() {
        let status = new_pause_status("disk full", true, true, false).expect("a status");
        assert!(
            status.contains("Retry Recovery clears this pause"),
            "{status}"
        );
        assert!(
            status.contains("an encrypted XLSX export keeps the work"),
            "{status}"
        );
        assert!(
            !status.contains("Retry Recovery or an encrypted XLSX export keeps them"),
            "{status}"
        );
    }

    #[test]
    fn a_password_status_written_in_the_same_tick_is_not_replaced_by_a_new_pause() {
        assert_eq!(new_pause_status("disk full", true, false, true), None);
        assert!(new_pause_status("disk full", false, false, false).is_some());
    }
}
