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

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::mpsc::{self, SyncSender, TryRecvError};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use loom_sheets_core::Sheet;

use super::{
    checkpoint_covered, lock_recovery, sync_recovery_pause, with_recovery, Mailbox, PendingUpdate,
    Shared, WorkbookWorker, WorkerMessage,
};
use crate::workbook_io::workbook_package_bytes;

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

/// A protection change the UI queued and has not seen answered. It is polled
/// from the worker tick, so the UI thread never waits on the worker.
pub(crate) struct ProtectionTicket {
    phase: Arc<Mutex<Phase>>,
    answer: mpsc::Receiver<Result<(), String>>,
    deadline: Instant,
}

impl ProtectionTicket {
    /// Stop waiting for a change the worker has not begun, so it is never
    /// applied. Returns `false` once the worker has committed it: that change
    /// is applied and the caller must wait for its answer.
    pub(crate) fn abandon(&mut self) -> bool {
        let mut phase = self.phase.lock().unwrap_or_else(PoisonError::into_inner);
        if *phase == Phase::Pending {
            *phase = Phase::Abandoned;
            true
        } else {
            false
        }
    }

    /// The worker's answer once it has given one, `None` while the change is
    /// queued or being applied. A change the worker has not begun by the
    /// deadline is abandoned and reported as failed. One it has begun is
    /// awaited: the caller stays busy until the worker answers.
    pub(crate) fn poll(&mut self) -> Option<Result<(), String>> {
        match self.answer.try_recv() {
            Ok(result) => Some(result),
            Err(TryRecvError::Disconnected) => Some(Err("workbook worker stopped".to_string())),
            Err(TryRecvError::Empty) => {
                if Instant::now() < self.deadline {
                    return None;
                }
                let mut phase = self.phase.lock().unwrap_or_else(PoisonError::into_inner);
                if *phase == Phase::Pending {
                    *phase = Phase::Abandoned;
                    return Some(Err(ABANDONED.to_string()));
                }
                None
            }
        }
    }
}

/// The points where a Set Password can fail, each injectable by a test.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ProtectionFault {
    /// Writing the plaintext copy of the unsaved edits.
    CopyWrite,
    /// Clearing the live recovery store, before anything is deleted.
    Discard,
    /// Writing the edits back to the live store after a refusal.
    Restore,
    /// Removing the copy: the commit point of a change.
    RemoveCopy,
}

/// Fails the change at `point` when a test has armed that failure.
#[cfg(not(test))]
fn injected(_shared: &Shared, _point: ProtectionFault) -> Result<(), String> {
    Ok(())
}

/// Fails the change at `point` when a test has armed that failure.
#[cfg(test)]
fn injected(shared: &Shared, point: ProtectionFault) -> Result<(), String> {
    let mut armed = shared
        .protection_fault
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    match armed.iter().position(|fault| *fault == point) {
        Some(position) => {
            armed.remove(position);
            Err(format!("injected fault at {point:?}"))
        }
        None => Ok(()),
    }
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
/// recovery draft first. A confirmed change that cannot clear it is refused
/// and the edits stay in recovery; see `start_confirmed`. An unconfirmed one
/// (a replacement) is still applied, so its contents stay protected while
/// recovery reports the failure.
pub(super) fn apply(
    shared: &Shared,
    change: ProtectionChange,
    sheets: &[Sheet],
    active_sheet: usize,
    startup_error: &Option<String>,
) {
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
    let outcome = match (starting, &transition) {
        (false, _) => Ok(()),
        (true, Some(_)) => start_confirmed(shared, sheets, active_sheet, startup_error),
        (true, None) => discard_store(shared, startup_error),
    };
    if outcome.is_ok() || transition.is_none() {
        if let Ok(mut slot) = shared.protection.lock() {
            *slot = password;
        }
    } else {
        resync_queued_flag(shared);
    }
    if let Some(reply) = reply {
        let _ = reply.send(outcome);
    }
}

/// The copy Set Password keeps beside the recovery store while a change is
/// decided. It is plaintext, so it never outlives a committed change.
fn protection_copy_path(legacy_directory: &Path) -> PathBuf {
    let name = legacy_directory.file_name().map_or_else(
        || "sheets-recovery".into(),
        |name| name.to_string_lossy().into_owned(),
    );
    legacy_directory.with_file_name(format!("{name}.protection-copy"))
}

/// Set Password for a change the UI waits on. The edits are copied to a second
/// generation before the live store is cleared, and removing the copy is the
/// commit point: protection applies only once it is gone. A failure before the
/// commit point refuses the change and keeps the edits in recovery, in the live
/// store again or in the copy, and the error names which one holds them.
fn start_confirmed(
    shared: &Shared,
    sheets: &[Sheet],
    active_sheet: usize,
    startup_error: &Option<String>,
) -> Result<(), String> {
    let Some(copy) = with_recovery(shared, |store| {
        protection_copy_path(store.legacy_directory())
    }) else {
        // No store opened, so there is no recovery copy to keep or clear.
        return discard_store(shared, startup_error);
    };
    let source = with_recovery(shared, |store| store.current_source()).flatten();
    let package = workbook_package_bytes(sheets, active_sheet).map_err(|error| {
        format!("the unsaved edits could not be packaged ({error}); recovery was not changed")
    })?;
    let copied =
        injected(shared, ProtectionFault::CopyWrite).and_then(|()| write_copy(&copy, &package));
    if let Err(error) = copied {
        return Err(format!(
            "the unsaved edits could not be copied to {} ({error}); recovery was not changed",
            copy.display()
        ));
    }
    let cleared = injected(shared, ProtectionFault::Discard)
        .and_then(|()| discard_store(shared, startup_error))
        .and_then(|()| injected(shared, ProtectionFault::RemoveCopy))
        .and_then(|()| remove_copy(&copy));
    match cleared {
        Ok(()) => Ok(()),
        Err(error) => Err(restore_after_refusal(
            shared,
            startup_error,
            &package,
            source.as_deref(),
            &copy,
            error,
        )),
    }
}

/// Writes the edits back to the live store after a refused change, then drops
/// the copy. The copy goes only once the checkpoint is durable, so the newest
/// complete generation is never removed first. When the write-back fails, the
/// copy stays and the message says where it is.
fn restore_after_refusal(
    shared: &Shared,
    startup_error: &Option<String>,
    package: &[u8],
    source: Option<&Path>,
    copy: &Path,
    error: String,
) -> String {
    let covered = with_recovery(shared, |store| store.last_sequence()).unwrap_or(0);
    let restored = injected(shared, ProtectionFault::Restore).and_then(|()| {
        checkpoint_covered(
            shared,
            startup_error,
            package.to_vec(),
            false,
            source,
            covered,
        )
    });
    sync_recovery_pause(shared, startup_error);
    match restored {
        Ok(_) => match remove_copy(copy) {
            Ok(()) => format!("{error}; the unsaved edits were written back to recovery"),
            Err(remove) => format!(
                "{error}; the unsaved edits were written back to recovery, but the copy at {} could not be removed ({remove})",
                copy.display()
            ),
        },
        Err(restore) => format!(
            "{error}; the unsaved edits could not be written back to recovery ({restore}), so a complete copy is kept at {}",
            copy.display()
        ),
    }
}

/// Writes `bytes` to `path` through a partial file, so that `path` is either a
/// complete copy or absent. `rename` replaces an older copy atomically.
fn write_copy(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let mut partial_name = path.file_name().unwrap_or_default().to_os_string();
    partial_name.push(".partial");
    let partial = path.with_file_name(partial_name);
    write_then_rename(&partial, path, bytes).map_err(|error| {
        let _ = fs::remove_file(&partial);
        error.to_string()
    })
}

fn write_then_rename(partial: &Path, path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut file = fs::File::create(partial)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    fs::rename(partial, path)?;
    if let Some(parent) = path.parent() {
        if let Ok(directory) = fs::File::open(parent) {
            let _ = directory.sync_all();
        }
    }
    Ok(())
}

/// Removes the copy. A copy that is already gone counts as removed.
fn remove_copy(copy: &Path) -> Result<(), String> {
    match fs::remove_file(copy) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(format!("remove {}: {error}", copy.display())),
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

    /// Queue a protection change and return its ticket. Nothing waits here:
    /// the UI polls the ticket from the worker tick.
    pub(crate) fn begin_protection_change(
        &self,
        password: Option<String>,
    ) -> Result<ProtectionTicket, String> {
        self.begin_protection_change_within(password, CONFIRM_TIMEOUT)
    }

    fn begin_protection_change_within(
        &self,
        password: Option<String>,
        timeout: Duration,
    ) -> Result<ProtectionTicket, String> {
        let phase = Arc::new(Mutex::new(Phase::Pending));
        let (reply, answer) = mpsc::sync_channel(1);
        self.enqueue_protection(ProtectionChange {
            password,
            transition: Some(Arc::clone(&phase)),
            reply: Some(reply),
        })?;
        Ok(ProtectionTicket {
            phase,
            answer,
            deadline: Instant::now() + timeout,
        })
    }

    /// Test helper: queue a change and wait for its answer, abandoning it if
    /// the worker has not begun it by `timeout`.
    #[cfg(test)]
    pub(crate) fn set_protection_confirmed_within(
        &self,
        password: Option<String>,
        timeout: Duration,
    ) -> Result<(), String> {
        let mut ticket = self.begin_protection_change_within(password, timeout)?;
        loop {
            if let Some(result) = ticket.poll() {
                return result;
            }
            std::thread::sleep(Duration::from_millis(1));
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
