use crate::recovery_draft::{self, RecoveredDraft};
use loom_production::define_snapshot_recovery;
use loom_writer_core::WriterDocument;
use slint::ComponentHandle;
use std::path::{Path, PathBuf};

define_snapshot_recovery!(
    application_id: "org.loom.writer",
    schema: "loom.writer.package/1"
);

/// What startup found in the recovery store for this launch.
pub(super) struct StartupRecovery {
    /// The draft to show instead of the requested or template document.
    pub(super) draft: Option<RecoveredDraft>,
    /// Status text for the window, when this launch has something to say.
    pub(super) notice: Option<String>,
}

/// Start recovery for an interactive Writer session.
///
/// A draft of the file being opened is restored as unsaved work that saves back
/// to that file. A draft of any other file is never overwritten: it is kept
/// beside the live slot and offered on a later launch. Plain launches restore
/// the live draft, or the newest kept draft when the live slot is empty.
pub(super) fn initialize_editing_session(open: Option<&Path>) -> Result<StartupRecovery, String> {
    let startup = start(open);
    if let Err(error) = &startup {
        if withholds_after_startup(error) {
            // The live slot must stop recording now: a new edit appended to it would
            // become the newest record and displace the draft still stored there.
            let _ = LOOM_SNAPSHOT_RECOVERY.with(|slot| slot.borrow_mut().take());
            LIVE_SLOT_WITHHELD.with(|withheld| withheld.set(true));
        }
    }
    startup
}

/// A startup that stopped only because another window held the retirement lock read
/// nothing and changed nothing. Recovery is not withheld for it: the next write reopens
/// the slot under the lock, and keeps any draft found there before clearing it.
fn withholds_after_startup(error: &str) -> bool {
    !recovery_draft::is_retirement_busy(error)
}

fn start(open: Option<&Path>) -> Result<StartupRecovery, String> {
    RECOVERY_STARTED.with(|started| started.set(true));
    let kept_root = recovery_draft::quarantine_root()?;
    // Held through the restore below, so a retirement in another process cannot
    // change the kept drafts while they are read back.
    let retirements = recovery_draft::lock_retirements(&kept_root)?;
    recovery_draft::recover_interrupted(&kept_root, &retirements)?;
    let live = initialize_snapshot_recovery()?;
    let mut draft = None;
    let mut notice = None;
    if let Some(payload) = live {
        match RecoveredDraft::from_payload(&payload) {
            Some(found) if found.belongs_to(open) => {
                // The live slot continues this draft, so an older kept copy of it
                // would only resurrect it after a later discard.
                prune_kept_copies(&kept_root, &payload);
                notice = Some(restored_notice(&found));
                draft = Some(found);
            }
            found => {
                // Another file was opened, or the data cannot be read. Keep the
                // exact bytes before the slot is cleared for this launch, unless
                // the draft is clean against its source.
                if !found
                    .as_ref()
                    .is_some_and(RecoveredDraft::is_clean_against_source)
                {
                    recovery_draft::keep(&kept_root, &payload)?;
                    notice = Some(kept_notice(found.as_ref()));
                }
                reset_live_slot()?;
            }
        }
    }
    if draft.is_none() {
        if let Some(found) = restore_kept(&kept_root, open)? {
            notice = Some(restored_notice(&found));
            draft = Some(found);
        }
    }
    Ok(StartupRecovery { draft, notice })
}

/// Bring back the newest kept draft that belongs to this launch. The live slot
/// is empty here, so the kept copy is recorded there first and only then removed.
fn restore_kept(root: &Path, open: Option<&Path>) -> Result<Option<RecoveredDraft>, String> {
    for entry in recovery_draft::kept_entries(root) {
        let Ok(Some(payload)) = recovery_draft::read_kept(&entry) else {
            continue;
        };
        let Some(found) = RecoveredDraft::from_payload(&payload) else {
            continue;
        };
        if !found.belongs_to(open) {
            continue;
        }
        record_snapshot_recovery("writer state", payload)?;
        if let Err(error) = recovery_draft::remove_kept(&entry) {
            // The draft is live already; a leftover copy is pruned on the next launch.
            eprintln!("Writer could not remove a restored kept draft: {error}");
        }
        return Ok(Some(found));
    }
    Ok(None)
}

/// Remove kept copies identical to a payload that the live slot now holds.
fn prune_kept_copies(root: &Path, payload: &[u8]) {
    for entry in recovery_draft::kept_entries(root) {
        if matches!(recovery_draft::read_kept(&entry), Ok(Some(kept)) if kept == payload) {
            if let Err(error) = recovery_draft::remove_kept(&entry) {
                eprintln!("Writer could not remove a duplicate kept draft: {error}");
            }
        }
    }
}

/// Clear the live slot's data and start an empty slot. Callers keep a copy first.
fn reset_live_slot() -> Result<(), String> {
    if let Some(live) = LOOM_SNAPSHOT_RECOVERY.with(|slot| slot.borrow_mut().take()) {
        live.clear().map_err(|error| error.to_string())?;
    }
    initialize_snapshot_recovery()?;
    Ok(())
}

fn restored_notice(draft: &RecoveredDraft) -> String {
    format!("Restored unsaved changes to {}", draft.name())
}

fn kept_notice(draft: Option<&RecoveredDraft>) -> String {
    match draft {
        Some(draft) => format!(
            "Unsaved changes to {} were kept and will be offered on a later launch.",
            draft.name()
        ),
        None => "Recovery data that could not be read was kept on disk.".to_owned(),
    }
}

#[cfg(test)]
std::thread_local! {
    pub(super) static INJECT_FAILURE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Record the current complete document after a user edit. `source` is the
/// file the document is saved to, if any, so the draft can return to it.
pub(super) fn record_document(
    document: &WriterDocument,
    source: Option<&Path>,
) -> Result<bool, String> {
    #[cfg(test)]
    if INJECT_FAILURE.with(std::cell::Cell::get) {
        return Err("injected recovery failure".into());
    }
    DEFERRED.with(DeferredWrite::settled);
    if crate::protection::suppresses_recovery() {
        return Ok(false);
    }
    #[cfg(test)]
    WRITES.with(|writes| writes.set(writes.get() + 1));
    let package = loom_writer_core::save_document(document)
        .map_err(|error| format!("could not prepare recovery data: {error}"))?;
    record_live(
        "writer state",
        recovery_draft::encode(source, &document.id, &package),
    )?;
    Ok(true)
}

/// Write the draft from the timer without blocking the window: the document is
/// copied now, serialized on one worker thread at a time, and recorded on the UI
/// thread (where the store lives) unless a newer edit, synchronous write, or a
/// clear invalidated it. While a worker is active, only the newest snapshot waits.
pub(super) fn record_document_deferred(
    app: &crate::WriterApp,
    document: &WriterDocument,
    source: Option<PathBuf>,
) -> Result<DeferredDispatch, String> {
    if crate::protection::suppresses_recovery() {
        return Ok(DeferredDispatch::Queued);
    }
    #[cfg(test)]
    WRITES.with(|writes| writes.set(writes.get() + 1));
    let snapshot = deferred_snapshot(app, document, source);
    if let Some(snapshot) = DEFERRED.with(|state| state.submit(snapshot)) {
        start_deferred_snapshot(snapshot)?;
        Ok(DeferredDispatch::Started)
    } else {
        Ok(DeferredDispatch::Queued)
    }
}

#[derive(Clone)]
struct DeferredSnapshot {
    epoch: u64,
    /// Submission order. A completion is recorded only when it is newer than the
    /// last snapshot recorded, so a slower serializer cannot replace a newer draft.
    sequence: u64,
    document: WriterDocument,
    source: Option<PathBuf>,
    app: slint::Weak<crate::WriterApp>,
}

/// Copy the document for a deferred recording, stamped with the current epoch and
/// the next submission sequence number.
fn deferred_snapshot(
    app: &crate::WriterApp,
    document: &WriterDocument,
    source: Option<PathBuf>,
) -> DeferredSnapshot {
    let (epoch, sequence) = DEFERRED.with(|state| (state.epoch(), state.allocate_sequence()));
    DeferredSnapshot {
        epoch,
        sequence,
        document: document.clone(),
        source,
        app: app.as_weak(),
    }
}

fn start_deferred_snapshot(snapshot: DeferredSnapshot) -> Result<(), String> {
    let retry = snapshot.clone();
    #[cfg(test)]
    let test_worker = DEFERRED_TEST_WORKER.with(|worker| worker.borrow().clone());
    let result = std::thread::Builder::new()
        .name("writer-recovery".into())
        .spawn(move || {
            #[cfg(test)]
            if let Some(worker) = test_worker.as_ref() {
                worker.before_serialize();
            }
            let payload = loom_writer_core::save_document(&snapshot.document)
                .map(|package| {
                    recovery_draft::encode(
                        snapshot.source.as_deref(),
                        &snapshot.document.id,
                        &package,
                    )
                })
                .map_err(|error| format!("could not prepare recovery data: {error}"));
            #[cfg(test)]
            if let Some(worker) = test_worker.as_ref() {
                worker.after_serialize();
            }
            let complete = move || deliver_deferred_snapshot(snapshot, payload);
            #[cfg(test)]
            match test_worker {
                Some(worker) => {
                    let _ = worker.completed.send(Box::new(complete));
                }
                None => {
                    // Without a running event loop there is nowhere to record it.
                    let _ = slint::invoke_from_event_loop(complete);
                }
            }
            #[cfg(not(test))]
            {
                // Without a running event loop there is nowhere to record it.
                let _ = slint::invoke_from_event_loop(complete);
            }
        });
    match result {
        Ok(_) => Ok(()),
        Err(error) => {
            schedule_retry(&retry);
            DEFERRED.with(|state| state.start_failed(retry));
            Err(format!("could not start the recovery writer: {error}"))
        }
    }
}

/// Arm the retry of a recording that failed. Typing alone would never write the
/// draft again, so the failure itself schedules the next attempt, at the same
/// debounce interval. The retry does nothing when an edit, save, or replacement has
/// changed the epoch since: that change has its own write.
fn schedule_retry(failed: &DeferredSnapshot) {
    let (epoch, app, document, source) = (
        failed.epoch,
        failed.app.clone(),
        failed.document.clone(),
        failed.source.clone(),
    );
    let retry = move || {
        let Some(app) = app.upgrade() else {
            return;
        };
        if DEFERRED.with(|state| state.retry_due(epoch)) {
            if let Err(error) = record_document_deferred(&app, &document, source.clone()) {
                crate::warn_recovery_failed(&app, &error);
            }
        }
    };
    #[cfg(test)]
    RETRY_SCHEDULED.with(|slot| *slot.borrow_mut() = Some(Box::new(retry)));
    #[cfg(not(test))]
    RECOVERY_RETRY.with(|timer| timer.start(slint::TimerMode::SingleShot, WRITE_DELAY, retry));
}

#[cfg(not(test))]
std::thread_local! {
    /// Fires the retry of a failed recording, on the UI thread that records.
    static RECOVERY_RETRY: slint::Timer = slint::Timer::default();
}

fn deliver_deferred_snapshot(snapshot: DeferredSnapshot, payload: Result<Vec<u8>, String>) {
    if DEFERRED.with(|state| state.accepts(&snapshot)) {
        let result = payload.and_then(|payload| {
            #[cfg(test)]
            if INJECT_FAILURE.with(std::cell::Cell::get) {
                return Err("injected recovery failure".into());
            }
            record_live("writer state", payload)
        });
        match result {
            Ok(()) => {
                DEFERRED.with(|state| state.delivered(snapshot.sequence));
                if let Some(app) = snapshot.app.upgrade() {
                    crate::clear_recovery_failed(&app);
                }
            }
            Err(error) => {
                DEFERRED.with(|state| state.retryable(snapshot.epoch));
                schedule_retry(&snapshot);
                if let Some(app) = snapshot.app.upgrade() {
                    crate::warn_recovery_failed(&app, &error);
                }
            }
        }
    }

    if let Some(next) = DEFERRED.with(DeferredWrite::finished) {
        let weak = next.app.clone();
        if let Err(error) = start_deferred_snapshot(next) {
            if let Some(app) = weak.upgrade() {
                crate::warn_recovery_failed(&app, &error);
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DeferredDispatch {
    Started,
    Queued,
}

#[cfg(test)]
pub(super) type DeferredCompletion = Box<dyn FnOnce() + Send + 'static>;

#[cfg(test)]
#[derive(Clone)]
struct DeferredTestWorker {
    started: std::sync::mpsc::Sender<usize>,
    completed: std::sync::mpsc::Sender<DeferredCompletion>,
    release_first: std::sync::Arc<std::sync::Mutex<std::sync::mpsc::Receiver<()>>>,
    start_count: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    in_flight: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    max_in_flight: std::sync::Arc<std::sync::atomic::AtomicUsize>,
}

#[cfg(test)]
impl DeferredTestWorker {
    fn before_serialize(&self) {
        use std::sync::atomic::Ordering;

        let index = self.start_count.fetch_add(1, Ordering::SeqCst);
        let active = self.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
        self.max_in_flight.fetch_max(active, Ordering::SeqCst);
        let _ = self.started.send(index);
        if index == 0 {
            if let Ok(receiver) = self.release_first.lock() {
                let _ = receiver.recv();
            }
        }
    }

    fn after_serialize(&self) {
        use std::sync::atomic::Ordering;

        self.in_flight.fetch_sub(1, Ordering::SeqCst);
    }
}

#[cfg(test)]
pub(super) struct DeferredWriteTestHarness {
    pub(super) started: std::sync::mpsc::Receiver<usize>,
    pub(super) completed: std::sync::mpsc::Receiver<DeferredCompletion>,
    release_first: std::sync::mpsc::Sender<()>,
    max_in_flight: std::sync::Arc<std::sync::atomic::AtomicUsize>,
}

#[cfg(test)]
impl DeferredWriteTestHarness {
    pub(super) fn install() -> Self {
        let (started_tx, started) = std::sync::mpsc::channel();
        let (completed_tx, completed) = std::sync::mpsc::channel();
        let (release_first, release_first_rx) = std::sync::mpsc::channel();
        let max_in_flight = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let worker = DeferredTestWorker {
            started: started_tx,
            completed: completed_tx,
            release_first: std::sync::Arc::new(std::sync::Mutex::new(release_first_rx)),
            start_count: std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            in_flight: std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            max_in_flight: max_in_flight.clone(),
        };
        DEFERRED_TEST_WORKER.with(|slot| *slot.borrow_mut() = Some(worker));
        Self {
            started,
            completed,
            release_first,
            max_in_flight,
        }
    }

    pub(super) fn release_first(&self) {
        let _ = self.release_first.send(());
    }

    pub(super) fn max_in_flight(&self) -> usize {
        self.max_in_flight.load(std::sync::atomic::Ordering::SeqCst)
    }
}

#[cfg(test)]
impl Drop for DeferredWriteTestHarness {
    fn drop(&mut self) {
        DEFERRED_TEST_WORKER.with(|slot| *slot.borrow_mut() = None);
        self.release_first();
    }
}

#[cfg(test)]
std::thread_local! {
    static DEFERRED_TEST_WORKER: std::cell::RefCell<Option<DeferredTestWorker>> =
        const { std::cell::RefCell::new(None) };
}

/// Starts one serializer without the one-at-a-time gate that
/// `record_document_deferred` applies. Production never has two in flight; tests
/// use this to drive the delivery rules directly.
#[cfg(test)]
pub(super) fn start_snapshot_for_test(
    app: &crate::WriterApp,
    document: &WriterDocument,
) -> Result<(), String> {
    start_deferred_snapshot(deferred_snapshot(app, document, None))
}

#[cfg(test)]
std::thread_local! {
    /// The retry a failed recording armed, for a test to run as the timer would.
    static RETRY_SCHEDULED: std::cell::RefCell<Option<Box<dyn FnMut()>>> =
        const { std::cell::RefCell::new(None) };
}

/// Take the retry armed by the last failed recording, if one was armed.
#[cfg(test)]
pub(super) fn take_scheduled_retry() -> Option<Box<dyn FnMut()>> {
    RETRY_SCHEDULED.with(|slot| slot.borrow_mut().take())
}

/// Checkpoint the recovery store after the document has been saved to `source`.
pub(super) fn checkpoint_document(
    document: &WriterDocument,
    source: Option<&Path>,
) -> Result<(), String> {
    #[cfg(test)]
    if INJECT_FAILURE.with(std::cell::Cell::get) {
        return Err("injected recovery failure".into());
    }
    DEFERRED.with(DeferredWrite::settled);
    if crate::protection::suppresses_recovery() {
        return Ok(());
    }
    let package = loom_writer_core::save_document(document)
        .map_err(|error| format!("could not prepare recovery checkpoint: {error}"))?;
    let root = recovery_draft::quarantine_root()?;
    let payload = recovery_draft::encode(source, &document.id, &package);
    let _lock = recovery_draft::checkpoint_guard(&root, &payload)?;
    live_slot_ready_under(&root)?;
    checkpoint_snapshot_recovery(payload)
}

/// Forget the recovery data when the user deliberately closes the document
/// (clean, saved or discarded). A crash leaves it in place for the next launch;
/// an intentional close must not, or a discarded draft comes back every time.
pub(super) fn discard_document_recovery() -> Result<(), String> {
    DEFERRED.with(DeferredWrite::settled);
    let Some(recovery) = LOOM_SNAPSHOT_RECOVERY.with(|slot| slot.borrow_mut().take()) else {
        return Ok(());
    };
    recovery.clear().map_err(|error| {
        // The discarded draft may still be stored. Writes stay off, so a later edit
        // cannot reopen the slot and keep that draft as if it were another window's.
        LIVE_SLOT_WITHHELD.with(|withheld| withheld.set(true));
        error.to_string()
    })
}

/// A document replacement that discards the open document (New, Open, a template,
/// or the Quick Start sample) ends its recovery session. In-flight writes of the old
/// document are invalidated, and the stored draft is cleared, so a later crash
/// cannot restore discarded text. The slot is reopened empty so the replacement
/// document is recorded normally. With no live slot there is nothing stored to forget.
pub(super) fn end_replaced_session(app: &crate::WriterApp) {
    DEFERRED.with(DeferredWrite::settled);
    crate::protection::forget();
    let Some(live) = LOOM_SNAPSHOT_RECOVERY.with(|slot| slot.borrow_mut().take()) else {
        return;
    };
    let cleared = live.clear().map_err(|error| error.to_string());
    // Reopen the slot whether or not the clear worked: an unopened slot would
    // silently drop every later edit.
    let reopened = initialize_snapshot_recovery().map(|_| ());
    if let Err(error) = cleared.and(reopened) {
        crate::warn_recovery_failed(app, &error);
    }
}

/// The stored recovery copies of the open document, set aside before it is
/// protected. Nothing is deleted until `commit`, so a refused change leaves every
/// copy in the quarantine, including a backup of the open document's newest state.
pub(super) struct Retirement {
    set_aside: recovery_draft::SetAside,
    /// Held until the retirement commits or is abandoned, so another process cannot
    /// return or discard the same kept drafts in between.
    _lock: recovery_draft::RetirementLock,
    /// The store the protection marker is kept in.
    root: PathBuf,
    /// The document's file and whether the change protects it. Recorded under the lock
    /// at the commit point, so another window cannot checkpoint it in the clear.
    marker: Option<(PathBuf, bool)>,
}

/// Set aside the kept drafts of `source` and, when given, a backup of the open
/// document. Drafts of other files stay where they are.
pub(super) fn begin_retirement(
    source: Option<&Path>,
    identity: Option<&str>,
    backup: Option<Vec<u8>>,
) -> Result<Retirement, String> {
    let root = recovery_draft::quarantine_root()?;
    begin_retirement_in(&root, source, identity, backup)
}

pub(super) fn begin_retirement_in(
    root: &Path,
    source: Option<&Path>,
    identity: Option<&str>,
    backup: Option<Vec<u8>>,
) -> Result<Retirement, String> {
    // With the live slot withheld, the stored draft cannot be cleared safely, so the
    // change is refused rather than reported as done.
    if LIVE_SLOT_WITHHELD.with(std::cell::Cell::get) {
        return Err(
            "protection is unavailable: a stored draft could not be preserved at startup. \
             Restart Writer to change protection"
                .into(),
        );
    }
    let lock = recovery_draft::lock_retirements(root)?;
    // An earlier retirement that stopped midway must hand its drafts back first,
    // or they would stay outside the quarantine after this change succeeds.
    recovery_draft::recover_interrupted(root, &lock)?;
    let mut set_aside = recovery_draft::set_aside_kept_of(root, source, identity)?;
    if let Some(payload) = backup {
        if let Err(error) = set_aside.add_backup(&payload) {
            return Err(restore_after(set_aside, error));
        }
    }
    Ok(Retirement {
        set_aside,
        _lock: lock,
        root: root.to_path_buf(),
        marker: None,
    })
}

impl Retirement {
    /// Kept drafts of the same file that stay in the quarantine unencrypted, because
    /// they carry no document identity. The caller reports them to the user.
    pub(super) fn unidentified_kept(&self) -> usize {
        self.set_aside.kept_unidentified
    }

    /// Records in the store whether the document at `source` is protected, as part of
    /// this retirement. A document without a file is not recorded: no other window can
    /// hold it open.
    pub(super) fn marking_protection(mut self, source: Option<&Path>, protected: bool) -> Self {
        self.marker = source.map(|path| (path.to_path_buf(), protected));
        self
    }

    /// Clear the live slot, commit the set-aside drafts, then `apply` the protection
    /// change. A failure before the commit point returns every draft to the quarantine
    /// and refuses the change; see `SetAside::commit`. A protection marker is set before
    /// the clear and removed after the commit point, so it never names a change that
    /// was refused.
    pub(super) fn commit(self, apply: impl FnOnce()) -> Result<(), String> {
        let Retirement {
            set_aside,
            _lock,
            root,
            marker,
        } = self;
        let protect = marker.as_ref().filter(|(_, protected)| *protected);
        let unprotect = marker.as_ref().filter(|(_, protected)| !*protected);
        set_aside.commit(
            || {
                if let Some((source, _)) = protect {
                    recovery_draft::mark_protection(&root, source, true)?;
                }
                let cleared = clear_live_slot();
                if let (Err(_), Some((source, _))) = (&cleared, protect) {
                    let _ = recovery_draft::mark_protection(&root, source, false);
                }
                cleared
            },
            || {
                if let Some((source, _)) = unprotect {
                    if let Err(error) = recovery_draft::mark_protection(&root, source, false) {
                        eprintln!("Writer could not clear a protection record: {error}");
                    }
                }
                apply();
            },
        )?;
        DEFERRED.with(DeferredWrite::settled);
        Ok(())
    }
}

fn restore_after(set_aside: recovery_draft::SetAside, error: String) -> String {
    match set_aside.restore() {
        Ok(()) => error,
        Err(restore) => format!("{error}; {restore}"),
    }
}

/// Clear the live slot's data, then reopen the empty slot. The slot is reopened
/// whether or not the clear worked, as `end_replaced_session` does.
fn clear_live_slot() -> Result<(), String> {
    match LOOM_SNAPSHOT_RECOVERY.with(|slot| slot.borrow_mut().take()) {
        Some(live) => {
            let cleared = live.clear().map_err(|error| error.to_string());
            // Reopen the slot whether or not the clear worked, as end_replaced_session does.
            let reopened = initialize_snapshot_recovery().map(|_| ());
            after_clear(cleared.and(reopened))
        }
        // With no live handle the store may still hold a draft. It is opened to find out,
        // rather than assuming it is empty.
        None if RECOVERY_STARTED.with(std::cell::Cell::get) => match initialize_snapshot_recovery()
        {
            Ok(stored) => after_absent_slot(stored),
            Err(error) => after_clear(Err(error)),
        },
        None => Ok(()),
    }
}

/// A clear that failed, or whose reopen failed, may leave a draft in the store that this
/// session no longer tracks. Recovery is then withheld, so no write reopens over it.
fn after_clear(outcome: Result<(), String>) -> Result<(), String> {
    if outcome.is_err() {
        LIVE_SLOT_WITHHELD.with(|withheld| withheld.set(true));
    }
    outcome
}

/// With no live handle, a stored draft that is still there refuses the change and
/// withholds recovery, since the store cannot be verified as clear.
fn after_absent_slot(stored: Option<Vec<u8>>) -> Result<(), String> {
    if stored.is_none() {
        return Ok(());
    }
    // Drop the handle without clearing: the stored draft is not this session's to erase.
    let _ = LOOM_SNAPSHOT_RECOVERY.with(|slot| slot.borrow_mut().take());
    LIVE_SLOT_WITHHELD.with(|withheld| withheld.set(true));
    Err(
        "protection is unavailable: a stored draft is still recorded and was not cleared. \
         Restart Writer to change protection"
            .into(),
    )
}

std::thread_local! {
    /// Set once a session has started recovery. Only then does a missing live
    /// slot get reopened: a headless or test run never opens the store.
    static RECOVERY_STARTED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Set when a startup failed after the live slot was dropped on purpose. The
    /// slot then holds a draft this launch has not preserved, so no write may
    /// reopen it for the rest of the session: a reopened slot would record over
    /// that draft.
    static LIVE_SLOT_WITHHELD: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Writes to the live slot. A slot that failed to reopen earlier is reopened
/// here, so recovery resumes on the next write instead of silently storing nothing.
/// Records a successful native save of `path` in the protection marks. Called after the
/// file is written, before the checkpoint, so a save over a stale mark can checkpoint.
pub(super) fn record_saved_path(path: &Path, protected: bool) -> Result<(), String> {
    let root = recovery_draft::quarantine_root()?;
    recovery_draft::record_save_in(&root, path, protected)
}

fn record_live(label: &str, payload: Vec<u8>) -> Result<(), String> {
    let root = recovery_draft::quarantine_root()?;
    // Every write holds the retirement lock from the protection check to the write, so
    // a protection change in another window cannot land in between.
    let _lock = recovery_draft::checkpoint_guard(&root, &payload)?;
    live_slot_ready_under(&root)?;
    record_snapshot_recovery(label, payload)
}

/// Reopens the live slot if this session has none. The caller holds the retirement
/// lock of `root`, which a reopen needs to keep and clear a draft safely.
fn live_slot_ready_under(root: &Path) -> Result<(), String> {
    ensure_live_slot_with(root, initialize_snapshot_recovery, reset_live_slot)
}

/// Reopen the live slot when a started session has none. A draft that the reopened
/// slot already holds was not written by this session, possibly by another window,
/// so it is kept under `root` before `clear` empties the slot. A draft that cannot
/// be kept withholds recovery for the session. A failed open is retried by the next call.
pub(super) fn ensure_live_slot_with(
    root: &Path,
    open: impl FnOnce() -> Result<Option<Vec<u8>>, String>,
    clear: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    let started = RECOVERY_STARTED.with(std::cell::Cell::get);
    let open_now = LOOM_SNAPSHOT_RECOVERY.with(|slot| slot.borrow().is_some());
    if LIVE_SLOT_WITHHELD.with(std::cell::Cell::get) && !open_now {
        return Err(
            "recovery is off for this session: a stored draft could not be preserved. \
             Restart Writer to resume recovery"
                .into(),
        );
    }
    if !started || open_now {
        return Ok(());
    }
    let Some(payload) = open()? else {
        return Ok(());
    };
    if let Err(error) = recovery_draft::keep(root, &payload) {
        LIVE_SLOT_WITHHELD.with(|withheld| withheld.set(true));
        let _ = LOOM_SNAPSHOT_RECOVERY.with(|slot| slot.borrow_mut().take());
        return Err(format!(
            "recovery is off for this session: a stored draft could not be preserved ({error}). \
             Restart Writer to resume recovery"
        ));
    }
    clear()
}

/// How long after an unrecorded keystroke before recovery serialization is
/// attempted. This debounce interval is not a crash-loss bound: serialization
/// and the recovery-store write can still be in progress after it fires.
pub(super) const WRITE_DELAY: std::time::Duration = std::time::Duration::from_millis(600);

/// Bookkeeping for writing the recovery draft off the keystroke path: typing
/// marks the draft stale and arms one timer, and the timer (or any synchronous
/// write that covers the same state) settles it.
#[derive(Default)]
pub(super) struct DeferredWrite {
    stale: std::cell::Cell<bool>,
    armed: std::cell::Cell<bool>,
    /// Bumped by edits and synchronous writes so older serialized drafts are
    /// discarded before they can reach the recovery store.
    epoch: std::cell::Cell<u64>,
    in_flight: std::cell::Cell<bool>,
    pending: std::cell::RefCell<Option<DeferredSnapshot>>,
    /// The last sequence number handed to a deferred snapshot.
    last_sequence: std::cell::Cell<u64>,
    /// The sequence of the newest deferred snapshot recorded so far.
    recorded_sequence: std::cell::Cell<u64>,
}

impl DeferredWrite {
    /// A keystroke changed the document. Returns whether the caller must start
    /// the timer, which is only once per delay window.
    pub(super) fn note_edit(&self) -> bool {
        self.stale.set(true);
        self.epoch.set(self.epoch.get().wrapping_add(1));
        !self.armed.replace(true)
    }

    /// The timer fired. Returns whether the draft needs writing.
    pub(super) fn fire(&self) -> bool {
        self.armed.set(false);
        self.stale.replace(false)
    }

    /// A synchronous write already recorded the current document.
    pub(super) fn settled(&self) {
        self.stale.set(false);
        self.armed.set(false);
        self.pending.borrow_mut().take();
        self.epoch.set(self.epoch.get().wrapping_add(1));
    }

    fn submit(&self, snapshot: DeferredSnapshot) -> Option<DeferredSnapshot> {
        if self.in_flight.get() {
            self.pending.replace(Some(snapshot));
            None
        } else {
            self.pending.borrow_mut().take();
            self.in_flight.set(true);
            Some(snapshot)
        }
    }

    fn start_failed(&self, snapshot: DeferredSnapshot) {
        self.in_flight.set(false);
        if snapshot.epoch == self.epoch.get() {
            self.pending.replace(Some(snapshot));
            self.stale.set(true);
        }
    }

    fn finished(&self) -> Option<DeferredSnapshot> {
        self.in_flight.set(false);
        let pending = self.pending.borrow_mut().take();
        pending
            .filter(|snapshot| snapshot.epoch == self.epoch.get())
            .inspect(|_| self.in_flight.set(true))
    }

    /// The snapshot with this sequence number is now the recorded draft.
    fn delivered(&self, sequence: u64) {
        self.recorded_sequence.set(sequence);
        self.stale.set(false);
    }

    fn retryable(&self, epoch: u64) {
        if self.epoch.get() == epoch {
            self.stale.set(true);
        }
    }

    /// Whether a failed recording is due its retry: nothing newer has replaced it.
    /// Taking the retry clears the stale mark; the retry sets it again if it fails.
    fn retry_due(&self, epoch: u64) -> bool {
        if self.epoch.get() == epoch && self.stale.get() {
            self.stale.set(false);
            true
        } else {
            false
        }
    }

    /// A completed serialization may be recorded only in the current epoch and only
    /// when no newer snapshot has been recorded before it.
    fn accepts(&self, snapshot: &DeferredSnapshot) -> bool {
        snapshot.epoch == self.epoch.get() && snapshot.sequence > self.recorded_sequence.get()
    }

    fn allocate_sequence(&self) -> u64 {
        let next = self.last_sequence.get() + 1;
        self.last_sequence.set(next);
        next
    }

    pub(super) fn epoch(&self) -> u64 {
        self.epoch.get()
    }

    #[cfg(test)]
    pub(super) fn is_stale(&self) -> bool {
        self.stale.get()
    }
}

std::thread_local! {
    pub(super) static DEFERRED: DeferredWrite = DeferredWrite::default();
}

#[cfg(test)]
std::thread_local! {
    /// Drafts written on this thread, for tests of when writes happen.
    pub(super) static WRITES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("loom-recovery-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create test directory");
        dir
    }

    #[test]
    fn a_failed_reopen_is_retried_by_the_next_write() {
        RECOVERY_STARTED.with(|started| started.set(true));
        let mut attempts = 0;
        let root = scratch("retry-reopen").join("quarantine");
        let first = ensure_live_slot_with(
            &root,
            || {
                attempts += 1;
                Err("the live slot cannot be opened".into())
            },
            || Ok(()),
        );
        assert!(first.is_err(), "the failure is reported");
        let second = ensure_live_slot_with(
            &root,
            || {
                attempts += 1;
                Ok(None)
            },
            || Ok(()),
        );
        assert!(second.is_ok(), "the next write reopens the slot");
        assert_eq!(attempts, 2, "the slot was reopened again, not skipped");
        RECOVERY_STARTED.with(|started| started.set(false));
    }

    #[test]
    fn a_refused_retirement_keeps_the_pending_write_armed() {
        let dir = scratch("pending");
        let protected = dir.join("secret.docx");
        // The kept root is a file, so the retirement cannot inspect it.
        let blocked = dir.join("kept");
        std::fs::write(&blocked, b"not a directory").expect("blocking file");

        DEFERRED.with(|deferred| {
            deferred.note_edit();
        });
        assert!(DEFERRED.with(|deferred| deferred.is_stale()));
        assert!(begin_retirement_in(&blocked, Some(&protected), Some("doc-1"), None).is_err());
        assert!(
            DEFERRED.with(|deferred| deferred.is_stale()),
            "a refused change must not drop the write it still owes"
        );

        let clean = dir.join("nothing-kept");
        let retirement =
            begin_retirement_in(&clean, Some(&protected), Some("doc-1"), None).expect("begin");
        retirement.commit(|| {}).expect("commit");
        assert!(
            !DEFERRED.with(|deferred| deferred.is_stale()),
            "a committed change supersedes the pending write"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_reopened_slot_holding_another_draft_keeps_it_before_clearing() {
        let dir = scratch("reopen-keeps");
        let root = dir.join("quarantine");
        let foreign = recovery_draft::encode(
            Some(Path::new("other.docx")),
            "doc-2",
            b"unsaved work of another window",
        );
        let cleared = std::cell::Cell::new(false);
        RECOVERY_STARTED.with(|started| started.set(true));
        let outcome = ensure_live_slot_with(
            &root,
            || Ok(Some(foreign.clone())),
            || {
                cleared.set(true);
                Ok(())
            },
        );
        RECOVERY_STARTED.with(|started| started.set(false));
        assert!(outcome.is_ok(), "{outcome:?}");
        assert!(cleared.get(), "the slot is cleared once its draft is kept");
        assert_eq!(
            recovery_draft::kept_entries(&root).len(),
            1,
            "the draft is kept, not lost"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_reopened_slot_whose_draft_cannot_be_kept_stays_withheld() {
        let dir = scratch("reopen-blocked");
        // A file where the kept-draft directory should be makes keeping fail.
        let root = dir.join("quarantine");
        std::fs::write(&root, b"not a directory").expect("blocking file");
        let foreign =
            recovery_draft::encode(Some(Path::new("other.docx")), "doc-1", b"unsaved work");
        let cleared = std::cell::Cell::new(false);
        RECOVERY_STARTED.with(|started| started.set(true));
        let outcome = ensure_live_slot_with(
            &root,
            || Ok(Some(foreign.clone())),
            || {
                cleared.set(true);
                Ok(())
            },
        );
        let withheld = LIVE_SLOT_WITHHELD.with(std::cell::Cell::get);
        LIVE_SLOT_WITHHELD.with(|flag| flag.set(false));
        RECOVERY_STARTED.with(|started| started.set(false));
        assert!(outcome.is_err(), "a draft that cannot be kept is reported");
        assert!(
            !cleared.get(),
            "the slot is never cleared over an unkept draft"
        );
        assert!(withheld, "writes stay off for the session");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_failed_clear_withholds_recovery_even_when_the_reopen_works() {
        let outcome = after_clear(Err("the clear failed".into()));
        let withheld = LIVE_SLOT_WITHHELD.with(std::cell::Cell::get);
        LIVE_SLOT_WITHHELD.with(|flag| flag.set(false));
        assert!(outcome.is_err());
        assert!(
            withheld,
            "a draft may remain that this session no longer tracks"
        );
    }

    #[test]
    fn a_missing_handle_with_a_stored_draft_refuses_protection() {
        let outcome = after_absent_slot(Some(b"stored draft".to_vec()));
        let withheld = LIVE_SLOT_WITHHELD.with(std::cell::Cell::get);
        LIVE_SLOT_WITHHELD.with(|flag| flag.set(false));
        assert!(
            outcome.is_err(),
            "the change must not report success over a stored draft"
        );
        assert!(withheld);
        assert!(
            after_absent_slot(None).is_ok(),
            "an empty store lets the change proceed"
        );
    }

    #[test]
    fn a_busy_retirement_lock_at_startup_does_not_withhold_recovery() {
        let busy = recovery_draft::retirement_busy_message(std::path::Path::new("q.lock"));
        assert!(
            !withholds_after_startup(&busy),
            "a transient lock wait is retried later"
        );
        assert!(withholds_after_startup("could not open the store"));
    }

    #[test]
    fn a_withheld_live_slot_refuses_protection() {
        let dir = scratch("withheld");
        let root = dir.join("quarantine");
        LIVE_SLOT_WITHHELD.with(|withheld| withheld.set(true));
        let refused = begin_retirement_in(&root, None, None, None);
        LIVE_SLOT_WITHHELD.with(|withheld| withheld.set(false));
        assert!(
            refused.is_err(),
            "protection must not succeed over a stored draft that was not preserved"
        );
        let _ = std::fs::remove_dir_all(dir);
    }
}
