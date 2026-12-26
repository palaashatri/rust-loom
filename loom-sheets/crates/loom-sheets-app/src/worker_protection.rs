//! Password protection for the worker's workbook (#150). While a password is
//! set, nothing the worker writes may hold the workbook in the clear: recovery
//! is off, Save As to a Loom workbook is refused, and exports are sealed with
//! the password or refused.
//!
//! Protection travels through the worker mailbox in the same order as the
//! workbook it belongs to. A replacement carries its protection in front of its
//! own entry, and the worker applies it only when it reaches that entry, so
//! every snapshot, timer checkpoint and export is judged by the protection of
//! the data it holds.

use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{self, SyncSender};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use loom_sheets_core::Sheet;

use super::{
    lock_recovery, sync_recovery_pause, with_recovery, Mailbox, PendingUpdate, Shared,
    WorkbookWorker, WorkerMessage,
};

#[cfg(test)]
#[path = "worker_protection_tests.rs"]
mod tests;

/// How long the UI waits for the worker to apply a password change.
const CONFIRM_TIMEOUT: Duration = Duration::from_secs(30);

/// The answer for a password change the UI stopped waiting for.
const ABANDONED: &str =
    "the password change timed out before the worker applied it; the workbook was left as it was";

/// Whether a password change the UI waits on is still waiting for the worker.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Pending,
    Committed,
    Abandoned,
}

/// One protection change in the mailbox.
pub(super) struct ProtectionChange {
    password: Option<String>,
    /// Set for a change the UI waits on. The worker applies it only while it is
    /// still pending, so a change the UI gave up on never clears a draft.
    transition: Option<Arc<Mutex<Phase>>>,
    reply: Option<SyncSender<Result<(), String>>>,
}

/// The password of the workbook the worker holds, if it is protected.
pub(super) fn password(shared: &Shared) -> Option<String> {
    shared.protection.lock().ok().and_then(|slot| slot.clone())
}

/// Delete the recovery store. Nothing recreates it until the next checkpoint
/// of an unprotected workbook.
pub(super) fn discard_store(shared: &Shared, startup_error: &Option<String>) -> Result<(), String> {
    let result = with_recovery(shared, |store| store.discard_all()).unwrap_or(Ok(()));
    match &result {
        Ok(()) => {
            *lock_recovery(shared) = None;
            shared.mirror_recoverable.store(false, Ordering::SeqCst);
        }
        // A failure part way through may have deleted the draft that recovery
        // holds, and the workbook may already be protected. Latch the failure
        // so the recovery pause shows until a complete checkpoint is written.
        Err(error) => {
            let error = error.clone();
            let _ = with_recovery(shared, |store| store.mark_failed(error));
        }
    }
    sync_recovery_pause(shared, startup_error);
    result
}

/// Worker side: apply one mailbox entry. Starting protection clears the
/// recovery draft first. A confirmed change whose draft cannot be cleared is
/// not applied; an unconfirmed one (a replacement) is still applied, so its
/// contents stay protected while recovery reports the failure.
pub(super) fn apply(shared: &Shared, change: ProtectionChange, startup_error: &Option<String>) {
    let ProtectionChange {
        password,
        transition,
        reply,
    } = change;
    if let Some(phase) = &transition {
        let mut phase = phase.lock().unwrap_or_else(PoisonError::into_inner);
        if *phase == Phase::Abandoned {
            drop(phase);
            resync_queued_flag(shared);
            if let Some(reply) = reply {
                let _ = reply.send(Err(ABANDONED.to_string()));
            }
            return;
        }
        *phase = Phase::Committed;
    }
    let starting = password.is_some() && self::password(shared).is_none();
    let discarded = if starting {
        discard_store(shared, startup_error)
    } else {
        Ok(())
    };
    if discarded.is_ok() || transition.is_none() {
        if let Ok(mut slot) = shared.protection.lock() {
            *slot = password;
        }
    } else {
        resync_queued_flag(shared);
    }
    if let Some(reply) = reply {
        let _ = reply.send(discarded);
    }
}

/// After a change that was not applied, hold edits back only if the newest
/// change still queued, or else the protection in force, calls for it.
fn resync_queued_flag(shared: &Shared) {
    let Ok(mailbox) = shared.mailbox.lock() else {
        return;
    };
    let queued = mailbox
        .queue
        .iter()
        .rev()
        .find_map(|message| match message {
            WorkerMessage::Protection(change) => Some(change.password.is_some()),
            _ => None,
        });
    let protected = queued.unwrap_or_else(|| password(shared).is_some());
    shared.protection_queued.store(protected, Ordering::SeqCst);
}

/// Queue a protection change behind the entries already accepted, under the
/// mailbox lock. While protection is queued, edits are not journaled at submit.
fn queue_locked(shared: &Shared, mailbox: &mut Mailbox, change: ProtectionChange) {
    shared
        .protection_queued
        .store(change.password.is_some(), Ordering::SeqCst);
    mailbox.queue.push_back(WorkerMessage::Protection(change));
}

impl WorkbookWorker {
    fn enqueue_protection(&self, change: ProtectionChange) -> Result<(), String> {
        let mut mailbox = self
            .shared
            .mailbox
            .lock()
            .map_err(|_| "workbook worker mailbox is unavailable".to_string())?;
        if mailbox.stopping {
            return Err("workbook worker is stopping".to_string());
        }
        queue_locked(&self.shared, &mut mailbox, change);
        drop(mailbox);
        self.shared.work_available.notify_one();
        Ok(())
    }

    #[cfg(test)]
    /// Queue a protection change behind the entries already accepted, without
    /// waiting for the worker to apply it.
    pub(crate) fn set_protection(&self, password: Option<String>) {
        let _ = self.enqueue_protection(ProtectionChange {
            password,
            transition: None,
            reply: None,
        });
    }

    /// Apply a protection change in the worker and wait for its answer. If the
    /// wait times out first, the change is abandoned unless the worker has
    /// already begun it; then its answer is awaited.
    pub(crate) fn set_protection_confirmed(&self, password: Option<String>) -> Result<(), String> {
        self.set_protection_confirmed_within(password, CONFIRM_TIMEOUT)
    }

    pub(crate) fn set_protection_confirmed_within(
        &self,
        password: Option<String>,
        timeout: Duration,
    ) -> Result<(), String> {
        let phase = Arc::new(Mutex::new(Phase::Pending));
        let (reply, answer) = mpsc::sync_channel(1);
        self.enqueue_protection(ProtectionChange {
            password,
            transition: Some(Arc::clone(&phase)),
            reply: Some(reply),
        })?;
        match answer.recv_timeout(timeout) {
            Ok(result) => result,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                let mut phase = phase.lock().unwrap_or_else(PoisonError::into_inner);
                if *phase == Phase::Pending {
                    *phase = Phase::Abandoned;
                    return Err(ABANDONED.to_string());
                }
                drop(phase);
                answer
                    .recv()
                    .map_err(|error| format!("workbook worker stopped: {error}"))?
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => Err("workbook worker stopped".to_string()),
        }
    }

    #[cfg(test)]
    /// Replace the whole workbook. `source` is the file it now saves to.
    pub(crate) fn submit_replacement(
        &self,
        revision: u64,
        active_sheet: usize,
        sheets: Vec<Sheet>,
        source: Option<PathBuf>,
    ) -> Result<(), String> {
        self.submit_replacement_inner(revision, active_sheet, sheets, source, None)
    }

    /// Replace the whole workbook and set its protection to `password`. Both
    /// are queued together, so the protection applies to this replacement and to
    /// nothing queued before it.
    pub(crate) fn submit_replacement_protected(
        &self,
        revision: u64,
        active_sheet: usize,
        sheets: Vec<Sheet>,
        source: Option<PathBuf>,
        password: Option<String>,
    ) -> Result<(), String> {
        self.submit_replacement_inner(revision, active_sheet, sheets, source, Some(password))
    }

    fn submit_replacement_inner(
        &self,
        revision: u64,
        active_sheet: usize,
        sheets: Vec<Sheet>,
        source: Option<PathBuf>,
        password: Option<Option<String>>,
    ) -> Result<(), String> {
        let mut mailbox = self
            .shared
            .mailbox
            .lock()
            .map_err(|_| "workbook worker mailbox is unavailable".to_string())?;
        if mailbox.stopping {
            return Err("workbook worker is stopping".to_string());
        }
        self.shared
            .journal_gate_revision
            .fetch_max(revision, Ordering::SeqCst);
        if let Some(password) = password {
            queue_locked(
                &self.shared,
                &mut mailbox,
                ProtectionChange {
                    password,
                    transition: None,
                    reply: None,
                },
            );
        }
        Self::push_to_mailbox(
            &mut mailbox,
            PendingUpdate::Replace {
                revision,
                active_sheet,
                sheets,
                source,
            },
        );
        drop(mailbox);
        self.shared.work_available.notify_one();
        Ok(())
    }
}
