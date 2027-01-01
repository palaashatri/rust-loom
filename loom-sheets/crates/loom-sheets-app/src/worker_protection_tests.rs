//! A password-protected workbook must never reach disk in the clear (#150):
//! recovery stays off, Save As to a Loom workbook is refused, and exports are
//! sealed with the password or refused.

use super::ProtectionFault;
use crate::workbook_worker::{CellUpdate, WorkbookWorker};
use loom_sheets_core::xlsx::{export_protected_xlsx, import_protected_xlsx, is_protected_xlsx};
use loom_sheets_core::{CellRef, Sheet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::time::Duration;

static NEXT_DIRECTORY: AtomicU64 = AtomicU64::new(0);
const PASSWORD: &str = "pässword";
const SECRET: &str = "Quarterly secret";
const EARLIER: &str = "earlier unprotected draft";

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "loom-sheets-protection-{}-{}",
            std::process::id(),
            NEXT_DIRECTORY.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&path).expect("scratch directory");
        Self(path)
    }

    /// The recovery store sits beside the directory as well as inside it.
    fn recovery_paths(&self) -> Vec<PathBuf> {
        let name = self.0.file_name().and_then(|n| n.to_str()).expect("name");
        vec![
            self.0.clone(),
            self.0.with_file_name(format!("{name}.sheets-recovery-v1")),
        ]
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        for path in self.recovery_paths() {
            let _ = fs::remove_dir_all(&path).or_else(|_| fs::remove_file(&path));
        }
        for path in copy_entries(self) {
            let _ = fs::remove_file(path);
        }
    }
}

fn files_under(path: &Path, found: &mut Vec<PathBuf>) {
    if path.is_file() {
        found.push(path.to_path_buf());
        return;
    }
    let Ok(entries) = fs::read_dir(path) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            files_under(&path, found);
        } else {
            found.push(path);
        }
    }
}

/// Whether any recovery file holds `needle`: as raw bytes, as the decimal
/// byte list the journal's JSON payloads use, or inside a package it contains.
fn holds(bytes: &[u8], needle: &str) -> bool {
    let decimal = needle
        .bytes()
        .map(|byte| byte.to_string())
        .collect::<Vec<_>>()
        .join(",");
    contains(bytes, needle)
        || contains(bytes, &decimal)
        || loom_package::PackageArchive::from_bytes(bytes).is_ok_and(|archive| {
            archive
                .paths()
                .into_iter()
                .filter_map(|path| archive.get(path))
                .any(|entry| contains(entry, needle) || contains(entry, &decimal))
        })
}

fn recovery_holds(scratch: &Scratch, needle: &str) -> bool {
    let mut files = Vec::new();
    for path in scratch.recovery_paths() {
        files_under(&path, &mut files);
    }
    files.extend(kept_copies(scratch));
    files
        .iter()
        .any(|file| fs::read(file).is_ok_and(|bytes| holds(&bytes, needle)))
}

fn contains(haystack: &[u8], needle: &str) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle.as_bytes())
}

fn cell(address: &str) -> CellRef {
    CellRef::parse(address).expect("cell reference")
}

fn edit(revision: u64, address: &str, raw: &str) -> CellUpdate {
    CellUpdate {
        revision,
        active_sheet: 0,
        sheet: 0,
        cell: cell(address),
        raw: Some(raw.to_string()),
    }
}

type Channels = (
    WorkbookWorker,
    mpsc::Receiver<crate::save_operations::SaveCompletion>,
    mpsc::Receiver<crate::export_operations::ExportCompletion>,
);

fn start(scratch: &Scratch) -> Channels {
    let (save_tx, save_rx) = mpsc::channel();
    let (export_tx, export_rx) = mpsc::channel();
    let (worker, startup) = WorkbookWorker::start_at_with_file_completions(
        scratch.0.clone(),
        "loom.sheets/1",
        save_tx,
        export_tx,
    )
    .expect("start worker");
    assert!(startup.recovery_error.is_none());
    (worker, save_rx, export_rx)
}

/// Open a protected workbook over an earlier unprotected session, the way the
/// app will: discard the old store, then install the password, then replace.
fn open_protected(worker: &WorkbookWorker, sheet: Sheet, revision: u64) {
    worker.discard_recovery().expect("discard earlier recovery");
    worker.set_protection(Some(PASSWORD.to_string()));
    worker
        .submit_replacement(revision, 0, vec![sheet], None)
        .expect("submit protected replacement");
    worker
        .wait_for_result(revision)
        .expect("protected workbook result");
}

#[test]
fn protected_edits_leave_no_plaintext_in_recovery_storage() {
    let scratch = Scratch::new();
    let (worker, _saves, _exports) = start(&scratch);
    worker
        .initialize_workbook(1, 0, vec![Sheet::new("Earlier")])
        .expect("initialize");
    worker.wait_for_result(1).expect("initial result");
    worker
        .submit_cell(edit(2, "A1", EARLIER))
        .expect("earlier edit");
    worker.wait_for_result(2).expect("earlier result");
    assert!(
        recovery_holds(&scratch, EARLIER),
        "the unprotected session is recovered, so the scan below means something"
    );

    let mut budget = Sheet::new("Budget");
    budget.set_raw(cell("A1"), "opening value");
    open_protected(&worker, budget, 3);
    for (revision, raw) in [(4, SECRET), (5, "=A1&\" edited\"")] {
        worker
            .submit_cell(edit(revision, "A2", raw))
            .expect("protected edit");
        worker.wait_for_result(revision).expect("protected result");
    }

    assert!(
        !recovery_holds(&scratch, SECRET),
        "protected edit reached recovery"
    );
    assert!(
        !recovery_holds(&scratch, "opening value"),
        "opened contents reached recovery"
    );
    assert!(
        !recovery_holds(&scratch, EARLIER),
        "earlier draft survived the protected open"
    );
}

#[test]
fn xlsx_export_of_a_protected_workbook_is_sealed_and_plain_formats_are_refused() {
    let scratch = Scratch::new();
    let (worker, _saves, exports) = start(&scratch);
    let mut budget = Sheet::new("Budget");
    budget.set_raw(cell("A1"), SECRET);
    open_protected(&worker, budget, 1);

    let xlsx = scratch.0.join("budget.xlsx");
    let csv = scratch.0.join("budget.csv");
    for (operation_id, format, path) in [
        (
            1,
            crate::export_operations::ExportFormat::Xlsx,
            xlsx.clone(),
        ),
        (2, crate::export_operations::ExportFormat::Csv, csv.clone()),
    ] {
        worker
            .queue_export(crate::export_operations::ExportOperation {
                operation_id,
                document_generation: 1,
                target_revision: 1,
                format,
                path,
                source_name: "Budget".into(),
                require_encryption: false,
            })
            .expect("queue export");
    }
    let first = exports.recv_timeout(Duration::from_secs(5)).expect("xlsx");
    let second = exports.recv_timeout(Duration::from_secs(5)).expect("csv");
    assert!(first.result.is_ok(), "{:?}", first.result);
    assert!(
        second.result.is_err(),
        "CSV of a protected workbook must be refused"
    );
    assert!(!csv.exists(), "refused CSV export must not write a file");

    let sealed = fs::read(&xlsx).expect("sealed xlsx");
    assert!(is_protected_xlsx(&sealed));
    assert!(!contains(&sealed, SECRET));
    let imported = import_protected_xlsx(&sealed, PASSWORD).expect("opens with password");
    assert_eq!(imported.sheets[0].raw(cell("A1")), Some(SECRET));
}

#[test]
fn plain_xlsx_export_never_replaces_a_protected_file() {
    let scratch = Scratch::new();
    let (worker, _saves, exports) = start(&scratch);
    worker
        .initialize_workbook(1, 0, vec![Sheet::new("Plain")])
        .expect("initialize");
    worker.wait_for_result(1).expect("initial result");

    let target = scratch.0.join("protected.xlsx");
    let mut other = Sheet::new("Other");
    other.set_raw(cell("A1"), SECRET);
    let (sealed, _) = export_protected_xlsx(&[other], "someone-else").expect("seal");
    fs::write(&target, &sealed).expect("write protected file");

    worker
        .queue_export(crate::export_operations::ExportOperation {
            operation_id: 1,
            document_generation: 1,
            target_revision: 1,
            format: crate::export_operations::ExportFormat::Xlsx,
            path: target.clone(),
            source_name: "Plain".into(),
            require_encryption: false,
        })
        .expect("queue export");
    let completion = exports
        .recv_timeout(Duration::from_secs(5))
        .expect("completion");
    assert!(
        completion.result.is_err(),
        "plain XLSX over a protected file must be refused"
    );
    assert_eq!(fs::read(&target).expect("unchanged"), sealed);
}

#[test]
fn save_as_loom_workbook_is_refused_while_protected() {
    let scratch = Scratch::new();
    let (worker, saves, _exports) = start(&scratch);
    let mut budget = Sheet::new("Budget");
    budget.set_raw(cell("A1"), SECRET);
    open_protected(&worker, budget, 1);

    let target = scratch.0.join("budget.loomtable");
    worker
        .queue_save(1, 1, 1, None, target.clone())
        .expect("queue save");
    let completion = saves
        .recv_timeout(Duration::from_secs(5))
        .expect("save completion");
    assert!(completion.write_result.is_err());
    assert!(
        !target.exists(),
        "a protected workbook must not be saved in the clear"
    );
}

fn queue_plain_export(worker: &WorkbookWorker, operation_id: u64, path: PathBuf) {
    worker
        .queue_export(crate::export_operations::ExportOperation {
            operation_id,
            document_generation: 1,
            target_revision: 1,
            format: crate::export_operations::ExportFormat::Xlsx,
            path,
            source_name: "Plain".into(),
            require_encryption: false,
        })
        .expect("queue export");
}

#[test]
fn a_queued_unprotect_does_not_expose_an_earlier_protected_replacement() {
    let scratch = Scratch::new();
    let (worker, _saves, _exports) = start(&scratch);
    worker
        .initialize_workbook(1, 0, vec![Sheet::new("Earlier")])
        .expect("initialize");
    worker.wait_for_result(1).expect("initial result");

    // Everything below is queued while the worker is held at the gate, the way
    // a fast New or Remove Password follows a protected edit in the app.
    let (entered, release) = worker.enqueue_test_gate();
    entered
        .recv_timeout(Duration::from_secs(5))
        .expect("worker reached the gate");
    let mut budget = Sheet::new("Budget");
    budget.set_raw(cell("A1"), SECRET);
    worker.set_protection(Some(PASSWORD.to_string()));
    worker
        .submit_replacement(2, 0, vec![budget], None)
        .expect("protected replacement");
    worker.set_protection(None);
    // An edit to the protected workbook queued after the unprotect would be
    // journaled in the clear if the worker applied the unprotect too early.
    worker
        .submit_cell(edit(3, "A2", SECRET))
        .expect("edit to the protected workbook");
    release.send(()).expect("release the worker");

    // Checked before the plain replacement is submitted: a later checkpoint
    // would overwrite a leaked draft and hide the leak.
    worker.wait_for_result(3).expect("protected edit result");
    assert!(
        !recovery_holds(&scratch, SECRET),
        "the protected workbook was written to recovery in the clear after unprotect was queued"
    );

    let mut plain = Sheet::new("Plain");
    plain.set_raw(cell("A1"), "plain marker");
    worker
        .submit_replacement(4, 0, vec![plain], None)
        .expect("plain replacement");
    worker.wait_for_result(4).expect("plain result");
    assert!(recovery_holds(&scratch, "plain marker"));
    assert!(!recovery_holds(&scratch, SECRET));
}

#[test]
fn a_queued_export_keeps_the_protection_of_the_revision_it_exports() {
    let scratch = Scratch::new();
    let (worker, _saves, exports) = start(&scratch);
    let mut budget = Sheet::new("Budget");
    budget.set_raw(cell("A1"), SECRET);
    open_protected(&worker, budget, 1);

    let (entered, release) = worker.enqueue_test_gate();
    entered
        .recv_timeout(Duration::from_secs(5))
        .expect("worker reached the gate");
    let xlsx = scratch.0.join("budget.xlsx");
    worker
        .queue_export(crate::export_operations::ExportOperation {
            operation_id: 1,
            document_generation: 1,
            target_revision: 1,
            format: crate::export_operations::ExportFormat::Xlsx,
            path: xlsx.clone(),
            source_name: "Budget".into(),
            require_encryption: false,
        })
        .expect("queue export");
    worker.set_protection(None);
    release.send(()).expect("release the worker");

    let completion = exports
        .recv_timeout(Duration::from_secs(5))
        .expect("export completion");
    assert!(completion.result.is_ok(), "{:?}", completion.result);
    let written = fs::read(&xlsx).expect("export written");
    assert!(
        is_protected_xlsx(&written),
        "an export queued under a password must be sealed even if the password is removed after it"
    );
    assert!(!contains(&written, SECRET));
}

#[cfg(unix)]
#[test]
fn a_plain_export_to_a_named_pipe_is_refused_without_blocking_the_worker() {
    let scratch = Scratch::new();
    let (worker, _saves, exports) = start(&scratch);
    worker
        .initialize_workbook(1, 0, vec![Sheet::new("Plain")])
        .expect("initialize");
    worker.wait_for_result(1).expect("initial result");

    let pipe = scratch.0.join("target.xlsx");
    let made = std::process::Command::new("mkfifo")
        .arg(&pipe)
        .status()
        .expect("run mkfifo");
    assert!(made.success(), "mkfifo failed");
    // A worker stuck on the pipe must not be joined when the test fails.
    let worker = std::mem::ManuallyDrop::new(worker);
    queue_plain_export(&worker, 1, pipe);
    let completion = exports
        .recv_timeout(Duration::from_secs(5))
        .expect("the worker keeps running while the target is a named pipe");
    assert!(
        completion.result.is_err(),
        "a named pipe is not a workbook file"
    );
}

#[test]
fn a_plain_export_stops_when_its_target_cannot_be_inspected() {
    let scratch = Scratch::new();
    let (worker, _saves, exports) = start(&scratch);
    worker
        .initialize_workbook(1, 0, vec![Sheet::new("Plain")])
        .expect("initialize");
    worker.wait_for_result(1).expect("initial result");

    // The parent is a file, so reading the target fails for a reason other
    // than the target being missing.
    let blocker = scratch.0.join("blocker.txt");
    fs::write(&blocker, b"not a directory").expect("write blocker");
    let target = blocker.join("budget.xlsx");
    queue_plain_export(&worker, 1, target.clone());
    let completion = exports
        .recv_timeout(Duration::from_secs(5))
        .expect("export completion");
    let message = completion.result.expect_err("the export must stop");
    assert!(
        message.contains("could not be inspected"),
        "unexpected refusal: {message}"
    );
    assert!(!target.exists());
}

#[test]
fn an_abandoned_protection_change_leaves_the_recovery_draft_alone() {
    let scratch = Scratch::new();
    let (worker, _saves, _exports) = start(&scratch);
    worker
        .initialize_workbook(1, 0, vec![Sheet::new("Earlier")])
        .expect("initialize");
    worker.wait_for_result(1).expect("initial result");
    worker
        .submit_cell(edit(2, "A1", EARLIER))
        .expect("earlier edit");
    worker.wait_for_result(2).expect("earlier result");
    assert!(
        recovery_holds(&scratch, EARLIER),
        "control: the draft exists"
    );

    // The worker is held past the UI's reply deadline, so the UI gives up on
    // the change before the worker reaches it.
    let (entered, release) = worker.enqueue_test_gate();
    entered
        .recv_timeout(Duration::from_secs(5))
        .expect("worker reached the gate");
    let outcome = worker
        .set_protection_confirmed_within(Some(PASSWORD.to_string()), Duration::from_millis(50));
    assert!(
        outcome.is_err(),
        "a change the UI gave up on is reported as failed"
    );
    release.send(()).expect("release the worker");

    worker
        .submit_cell(edit(3, "A2", "typed after the abandoned change"))
        .expect("later edit");
    worker.wait_for_result(3).expect("later result");
    assert!(
        recovery_holds(&scratch, EARLIER),
        "the abandoned protection change discarded the recovery draft"
    );
    assert!(
        recovery_holds(&scratch, "typed after the abandoned change"),
        "the abandoned protection change was applied anyway"
    );
    assert!(
        !worker
            .shared
            .protection_queued
            .load(std::sync::atomic::Ordering::SeqCst),
        "edits are still held back for a protection change that will never apply"
    );
}

/// Make the legacy recovery store unreadable after the versioned store has
/// been cleared, so a discard fails part way through.
fn break_legacy_store(scratch: &Scratch) {
    fs::remove_dir_all(&scratch.0).expect("remove the legacy store");
    fs::write(&scratch.0, b"not a directory").expect("replace the legacy store with a file");
}

#[test]
fn a_partly_failed_discard_latches_the_recovery_pause() {
    let scratch = Scratch::new();
    let (worker, _saves, _exports) = start(&scratch);
    worker
        .initialize_workbook(1, 0, vec![Sheet::new("Earlier")])
        .expect("initialize");
    worker.wait_for_result(1).expect("initial result");
    worker
        .submit_cell(edit(2, "A1", EARLIER))
        .expect("earlier edit");
    worker.wait_for_result(2).expect("earlier result");
    assert!(
        recovery_holds(&scratch, EARLIER),
        "control: the draft exists"
    );
    assert!(worker.recovery_pause().is_none(), "control: no pause yet");

    break_legacy_store(&scratch);
    let outcome =
        worker.set_protection_confirmed_within(Some(PASSWORD.to_string()), Duration::from_secs(5));
    assert!(outcome.is_err(), "a failed discard is reported to the UI");
    assert!(
        worker.recovery_pause().is_some(),
        "a partly deleted recovery store must show the recovery pause"
    );
}

#[test]
fn a_protected_replacement_whose_outgoing_draft_cannot_be_cleared_latches_the_pause() {
    let scratch = Scratch::new();
    let (worker, _saves, _exports) = start(&scratch);
    worker
        .initialize_workbook(1, 0, vec![Sheet::new("Earlier")])
        .expect("initialize");
    worker.wait_for_result(1).expect("initial result");
    worker
        .submit_cell(edit(2, "A1", EARLIER))
        .expect("earlier edit");
    worker.wait_for_result(2).expect("earlier result");

    break_legacy_store(&scratch);
    worker
        .submit_replacement_protected(
            3,
            0,
            vec![Sheet::new("Secret")],
            None,
            Some(PASSWORD.to_string()),
        )
        .expect("submit protected replacement");
    worker
        .wait_for_result(3)
        .expect("protected replacement result");
    assert!(
        worker.recovery_pause().is_some(),
        "the outgoing draft was not cleared, so the user must see the recovery pause"
    );
}

#[cfg(unix)]
#[test]
fn a_plain_export_follows_a_symlink_to_a_plain_file_but_never_replaces_a_sealed_one() {
    use std::os::unix::fs::symlink;
    let scratch = Scratch::new();
    let (worker, _saves, exports) = start(&scratch);
    worker
        .initialize_workbook(1, 0, vec![Sheet::new("Plain")])
        .expect("initialize");
    worker.wait_for_result(1).expect("initial result");

    let plain_target = scratch.0.join("plain-target.xlsx");
    fs::write(&plain_target, b"old plain contents").expect("write plain target");
    let plain_link = scratch.0.join("plain-link.xlsx");
    symlink(&plain_target, &plain_link).expect("symlink to plain file");
    queue_plain_export(&worker, 1, plain_link.clone());
    let completion = exports
        .recv_timeout(Duration::from_secs(5))
        .expect("completion");
    assert!(
        completion.result.is_ok(),
        "a plain export through a symlink to a plain file must still work: {:?}",
        completion.result
    );
    assert_ne!(
        fs::read(&plain_target).expect("plain target"),
        b"old plain contents",
        "the export replaced the file the symlink names"
    );

    let mut other = Sheet::new("Other");
    other.set_raw(cell("A1"), SECRET);
    let (sealed, _) = export_protected_xlsx(&[other], "someone-else").expect("seal");
    let sealed_target = scratch.0.join("sealed-target.xlsx");
    fs::write(&sealed_target, &sealed).expect("write sealed target");
    let sealed_link = scratch.0.join("sealed-link.xlsx");
    symlink(&sealed_target, &sealed_link).expect("symlink to sealed file");
    queue_plain_export(&worker, 2, sealed_link);
    let completion = exports
        .recv_timeout(Duration::from_secs(5))
        .expect("completion");
    assert!(
        completion.result.is_err(),
        "a plain export through a symlink must never replace a sealed file"
    );
    assert_eq!(fs::read(&sealed_target).expect("sealed target"), sealed);
}

#[test]
fn a_retry_after_the_store_is_repaired_clears_the_pause_without_writing_the_protected_workbook() {
    let scratch = Scratch::new();
    let (worker, _saves, _exports) = start(&scratch);
    worker
        .initialize_workbook(1, 0, vec![Sheet::new("Earlier")])
        .expect("initialize");
    worker.wait_for_result(1).expect("initial result");
    worker
        .submit_cell(edit(2, "A1", EARLIER))
        .expect("earlier edit");
    worker.wait_for_result(2).expect("earlier result");

    break_legacy_store(&scratch);
    worker
        .submit_replacement_protected(
            3,
            0,
            vec![Sheet::new("Secret")],
            None,
            Some(PASSWORD.to_string()),
        )
        .expect("submit protected replacement");
    worker.wait_for_result(3).expect("replacement result");
    assert!(
        worker.recovery_pause().is_some(),
        "control: the pause is latched"
    );

    // The fault is repaired. Retry Recovery is a protected replacement: it must
    // redo the cleanup in order and clear the pause, writing no contents.
    repair_legacy_store(&scratch);
    let mut retry = Sheet::new("Secret");
    retry.set_raw(cell("A1"), SECRET);
    worker
        .submit_replacement_protected(4, 0, vec![retry], None, Some(PASSWORD.to_string()))
        .expect("submit retry");
    worker.wait_for_result(4).expect("retry result");
    assert!(
        worker.recovery_pause().is_none(),
        "Retry Recovery left the recovery pause latched after the cleanup succeeded"
    );
    assert!(
        !recovery_holds(&scratch, SECRET),
        "the retry wrote protected contents to recovery"
    );
}

/// Undo `break_legacy_store`: the legacy store is an empty directory again.
#[test]
fn a_failed_cleanup_on_a_protected_retry_is_reported_in_its_result() {
    let scratch = Scratch::new();
    let (worker, _saves, _exports) = start(&scratch);
    worker
        .initialize_workbook(1, 0, vec![Sheet::new("Earlier")])
        .expect("initialize");
    worker.wait_for_result(1).expect("initial result");
    worker
        .submit_cell(edit(2, "A1", EARLIER))
        .expect("earlier edit");
    worker.wait_for_result(2).expect("earlier result");

    break_legacy_store(&scratch);
    worker
        .submit_replacement_protected(
            3,
            0,
            vec![Sheet::new("Secret")],
            None,
            Some(PASSWORD.to_string()),
        )
        .expect("submit protected replacement");
    worker.wait_for_result(3).expect("replacement result");

    // The store is still broken, so the retry's cleanup fails again. Its
    // result must say so instead of reporting no recovery error.
    let retry = Sheet::new("Secret");
    worker
        .submit_replacement_protected(4, 0, vec![retry], None, Some(PASSWORD.to_string()))
        .expect("submit retry");
    let result = worker.wait_for_result(4).expect("retry result");
    assert!(
        result.recovery_error.is_some(),
        "a failed cleanup was discarded from the result"
    );
}

fn repair_legacy_store(scratch: &Scratch) {
    fs::remove_file(&scratch.0).expect("remove the stand-in file");
    fs::create_dir_all(&scratch.0).expect("recreate the legacy store");
}

#[test]
fn a_protection_change_is_queued_without_waiting_for_the_worker() {
    let scratch = Scratch::new();
    let (worker, _saves, _exports) = start(&scratch);
    worker
        .initialize_workbook(1, 0, vec![Sheet::new("Plain")])
        .expect("initialize");
    worker.wait_for_result(1).expect("initial result");

    let (entered, release) = worker.enqueue_test_gate();
    entered
        .recv_timeout(Duration::from_secs(5))
        .expect("worker reached the gate");
    let started = std::time::Instant::now();
    let mut ticket = worker
        .begin_protection_change(Some(PASSWORD.to_string()))
        .expect("queue the change");
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "queuing a protection change waited for the worker"
    );
    assert!(
        ticket.poll().is_none(),
        "the change is not answered while the worker is held"
    );
    release.send(()).expect("release the worker");

    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let answer = loop {
        if let Some(answer) = ticket.poll() {
            break answer;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the change was never answered"
        );
        std::thread::sleep(Duration::from_millis(1));
    };
    assert!(answer.is_ok(), "{answer:?}");
    assert!(worker.recovery_pause().is_none());
}

#[test]
fn an_export_that_requires_encryption_is_refused_rather_than_written_plain() {
    let scratch = Scratch::new();
    let (worker, _saves, exports) = start(&scratch);
    worker
        .initialize_workbook(1, 0, vec![Sheet::new("Plain")])
        .expect("initialize");
    worker.wait_for_result(1).expect("initial result");

    let path = scratch.0.join("must-be-sealed.xlsx");
    worker
        .queue_export(crate::export_operations::ExportOperation {
            operation_id: 1,
            document_generation: 1,
            target_revision: 1,
            format: crate::export_operations::ExportFormat::Xlsx,
            path: path.clone(),
            source_name: "Plain".into(),
            require_encryption: true,
        })
        .expect("queue export");
    let completion = exports
        .recv_timeout(Duration::from_secs(5))
        .expect("export result");
    assert!(
        completion.result.is_err(),
        "an export that requires encryption was accepted for an unprotected workbook"
    );
    assert!(
        !path.exists(),
        "a refused encrypted export must not write plaintext"
    );
}

/// Every file Set Password keeps beside the recovery store, partial files
/// included. Copies carry the store's name, a time and a counter.
fn copy_entries(scratch: &Scratch) -> Vec<PathBuf> {
    let name = scratch
        .0
        .file_name()
        .and_then(|n| n.to_str())
        .expect("name");
    let prefix = format!("{name}.protection-copy-");
    let parent = scratch.0.parent().expect("parent");
    let Ok(entries) = fs::read_dir(parent) else {
        return Vec::new();
    };
    let mut found: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with(&prefix))
        })
        .collect();
    found.sort();
    found
}

/// The kept copies that are complete, oldest first.
fn kept_copies(scratch: &Scratch) -> Vec<PathBuf> {
    copy_entries(scratch)
        .into_iter()
        .filter(|path| {
            !path
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.ends_with(".partial"))
        })
        .collect()
}

/// A worker that also reports what it found on startup.
fn start_with_startup(
    scratch: &Scratch,
) -> (
    WorkbookWorker,
    crate::workbook_worker::WorkerStartup,
    mpsc::Receiver<crate::save_operations::SaveCompletion>,
    mpsc::Receiver<crate::export_operations::ExportCompletion>,
) {
    let (save_tx, save_rx) = mpsc::channel();
    let (export_tx, export_rx) = mpsc::channel();
    let (worker, startup) = WorkbookWorker::start_at_with_file_completions(
        scratch.0.clone(),
        "loom.sheets/1",
        save_tx,
        export_tx,
    )
    .expect("start worker");
    (worker, startup, save_rx, export_rx)
}

fn protected(worker: &WorkbookWorker) -> bool {
    worker
        .shared
        .protection
        .lock()
        .expect("protection slot")
        .is_some()
}

/// A worker whose recovery holds the earlier unprotected draft.
fn with_earlier_draft(scratch: &Scratch) -> Channels {
    let channels = start(scratch);
    let worker = &channels.0;
    worker
        .initialize_workbook(1, 0, vec![Sheet::new("Earlier")])
        .expect("initialize");
    worker.wait_for_result(1).expect("initial result");
    worker
        .submit_cell(edit(2, "A1", EARLIER))
        .expect("earlier edit");
    worker.wait_for_result(2).expect("earlier result");
    assert!(
        recovery_holds(scratch, EARLIER),
        "control: the draft exists"
    );
    channels
}

fn arm(worker: &WorkbookWorker, faults: &[ProtectionFault]) {
    worker
        .shared
        .protection_state
        .faults
        .lock()
        .expect("fault list")
        .extend_from_slice(faults);
}

fn set_password(worker: &WorkbookWorker) -> Result<(), String> {
    worker.set_protection_confirmed_within(Some(PASSWORD.to_string()), Duration::from_secs(5))
}

#[test]
fn a_set_password_that_succeeds_leaves_no_copy_or_draft_behind() {
    let scratch = Scratch::new();
    let (worker, _saves, _exports) = with_earlier_draft(&scratch);
    set_password(&worker).expect("protection applies");
    assert!(protected(&worker), "the workbook is protected");
    assert!(
        kept_copies(&scratch).is_empty(),
        "a copy of the edits survived"
    );
    assert!(
        !recovery_holds(&scratch, EARLIER),
        "the protected workbook left its draft on disk"
    );
}

/// Failure point 1: the copy cannot be written. Nothing has been cleared yet.
#[test]
fn a_refused_set_password_keeps_the_draft_when_the_copy_cannot_be_written() {
    let scratch = Scratch::new();
    let (worker, _saves, _exports) = with_earlier_draft(&scratch);
    arm(&worker, &[ProtectionFault::CopyWrite]);
    let outcome = set_password(&worker);
    assert!(outcome.is_err(), "a change without a copy is refused");
    assert!(
        !protected(&worker),
        "a refused change protected the workbook"
    );
    assert!(
        recovery_holds(&scratch, EARLIER),
        "a refused change cleared the draft"
    );
}

/// Failure point 2: the store clear fails before it deletes anything.
#[test]
fn a_refused_set_password_keeps_the_draft_when_the_clear_fails_before_deleting() {
    let scratch = Scratch::new();
    let (worker, _saves, _exports) = with_earlier_draft(&scratch);
    arm(&worker, &[ProtectionFault::Discard]);
    let outcome = set_password(&worker);
    assert!(outcome.is_err(), "a failed clear is refused");
    assert!(
        !protected(&worker),
        "a refused change protected the workbook"
    );
    assert!(
        recovery_holds(&scratch, EARLIER),
        "a refused change lost the draft"
    );
}

/// Failure point 3: the clear fails part way and writing the edits back fails
/// too, the case the issue reports. The copy is the only complete record left.
#[test]
fn a_refused_set_password_keeps_a_complete_copy_when_the_clear_and_restore_both_fail() {
    let scratch = Scratch::new();
    let (worker, _saves, _exports) = with_earlier_draft(&scratch);
    break_legacy_store(&scratch);
    let error = set_password(&worker).expect_err("a part-failed clear is refused");
    assert!(
        !protected(&worker),
        "a refused change protected the workbook"
    );
    assert!(
        kept_copies(&scratch).len() == 1,
        "the complete copy was not kept"
    );
    assert!(
        recovery_holds(&scratch, EARLIER),
        "the unsaved edits are not in the kept copy"
    );
    assert!(
        error.contains("protection-copy"),
        "the refusal does not say where the kept copy is: {error}"
    );
}

/// Failure point 4: the commit point (removing the copy) fails after the clear.
/// The edits are written back to the live store and the change is refused.
#[test]
fn a_refused_set_password_restores_the_draft_when_the_commit_point_fails() {
    let scratch = Scratch::new();
    let (worker, _saves, _exports) = with_earlier_draft(&scratch);
    arm(&worker, &[ProtectionFault::RemoveCopy]);
    assert!(set_password(&worker).is_err(), "a failed commit is refused");
    assert!(
        !protected(&worker),
        "a refused change protected the workbook"
    );
    assert!(
        recovery_holds(&scratch, EARLIER),
        "the draft was not written back after a refused commit"
    );
    assert!(
        kept_copies(&scratch).is_empty(),
        "the refused change left its own copy behind"
    );
}

/// Failure point 5: the commit point fails and so does the write-back. The copy
/// must stay, because it is the only complete record of the edits.
#[test]
fn a_refused_set_password_keeps_the_copy_when_the_write_back_also_fails() {
    let scratch = Scratch::new();
    let (worker, _saves, _exports) = with_earlier_draft(&scratch);
    arm(
        &worker,
        &[ProtectionFault::RemoveCopy, ProtectionFault::Restore],
    );
    let error = set_password(&worker).expect_err("a failed commit is refused");
    assert!(
        !protected(&worker),
        "a refused change protected the workbook"
    );
    assert!(
        kept_copies(&scratch).len() == 1,
        "the copy was removed although the edits were not written back"
    );
    assert!(
        recovery_holds(&scratch, EARLIER),
        "the kept copy does not hold the unsaved edits"
    );
    assert!(
        error.contains("protection-copy"),
        "the refusal does not say where the kept copy is: {error}"
    );
}

/// Failure point 6: a copy is kept by a refused change. Another change in the
/// same session must not overwrite or remove that copy, and it is refused
/// while the copy stands: the copy is the only record of unsaved edits.
#[test]
fn a_kept_copy_is_never_overwritten_and_a_later_change_is_refused_while_it_stands() {
    let scratch = Scratch::new();
    let (worker, _saves, _exports) = with_earlier_draft(&scratch);
    arm(
        &worker,
        &[ProtectionFault::RemoveCopy, ProtectionFault::Restore],
    );
    set_password(&worker).expect_err("a change whose copy is kept is refused");
    let kept = kept_copies(&scratch);
    assert_eq!(kept.len(), 1, "one kept copy: {kept:?}");
    let bytes = fs::read(&kept[0]).expect("read the kept copy");

    let refusal = set_password(&worker).expect_err("a later change is refused while a copy stands");
    assert!(!protected(&worker), "a later change protected the workbook");
    assert_eq!(
        kept_copies(&scratch),
        kept,
        "a later change changed the kept copies"
    );
    assert_eq!(
        fs::read(&kept[0]).expect("the kept copy is still there"),
        bytes,
        "the kept copy was overwritten"
    );
    assert!(
        refusal.contains(&kept[0].display().to_string()),
        "the refusal does not name the kept copy: {refusal}"
    );
}

/// A kept copy holds unsaved plaintext, so only its owner may read it.
#[cfg(unix)]
#[test]
fn a_kept_copy_is_readable_by_its_owner_only() {
    use std::os::unix::fs::PermissionsExt;
    let scratch = Scratch::new();
    let (worker, _saves, _exports) = with_earlier_draft(&scratch);
    arm(
        &worker,
        &[ProtectionFault::RemoveCopy, ProtectionFault::Restore],
    );
    set_password(&worker).expect_err("a change whose copy is kept is refused");
    let kept = kept_copies(&scratch);
    assert_eq!(kept.len(), 1, "one kept copy: {kept:?}");
    let mode = fs::metadata(&kept[0])
        .expect("metadata")
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600, "the kept copy is not owner-only");
}

/// Startup offers a kept copy as the recovered draft, and the copy goes only
/// once its checkpoint is in the recovery store.
#[test]
fn a_kept_copy_is_offered_as_the_recovered_draft_at_startup_and_removed_once_stored() {
    let scratch = Scratch::new();
    {
        let (worker, _saves, _exports) = with_earlier_draft(&scratch);
        arm(
            &worker,
            &[ProtectionFault::RemoveCopy, ProtectionFault::Restore],
        );
        set_password(&worker).expect_err("a change whose copy is kept is refused");
    }
    let (worker, startup, _saves, _exports) = start_with_startup(&scratch);
    let payload = startup
        .restored_payload
        .expect("the kept copy is offered as the recovered draft");
    assert!(
        holds(&payload, EARLIER),
        "the offered draft is not the kept edits"
    );
    let recovered = crate::workbook_io::restore_workbook_from_snapshot(&payload)
        .expect("the offered draft opens");
    worker
        .initialize_workbook(1, recovered.active, recovered.sheets)
        .expect("initialize");
    worker.wait_for_result(1).expect("initial result");
    assert!(
        kept_copies(&scratch).is_empty(),
        "the copy outlived its checkpoint"
    );
    assert!(
        recovery_holds(&scratch, EARLIER),
        "the offered draft is not in the recovery store"
    );
}

/// A copy that cannot be opened is not offered, and stays on disk even after a
/// first workbook is stored.
#[test]
fn a_kept_copy_that_does_not_open_is_not_offered_or_removed() {
    let scratch = Scratch::new();
    crate::protection_copies::write_new(&scratch.0, None, b"not a workbook").expect("copy");
    let (worker, startup, _saves, _exports) = start_with_startup(&scratch);
    assert!(
        startup.restored_payload.is_none(),
        "an unreadable copy was offered"
    );
    assert!(
        startup.recovery_error.is_some(),
        "the unreadable copy was not reported"
    );
    worker
        .initialize_workbook(1, 0, vec![Sheet::new("Blank")])
        .expect("initialize");
    worker.wait_for_result(1).expect("initial result");
    assert_eq!(
        kept_copies(&scratch).len(),
        1,
        "the unreadable copy was removed"
    );
}

/// A recovered copy keeps the file it saves to across another restart.
#[test]
fn a_recovered_copy_keeps_its_file_in_the_recovery_store() {
    let scratch = Scratch::new();
    let file = scratch.0.with_file_name("budget.xlsx");
    let mut sheet = Sheet::new("Kept");
    sheet.set_raw(cell("A1"), "KEPT draft");
    let package = crate::workbook_io::workbook_package_bytes(&[sheet], 0).expect("package");
    crate::protection_copies::write_new(&scratch.0, Some(&file), &package).expect("copy");
    {
        let (worker, startup, _saves, _exports) = start_with_startup(&scratch);
        let payload = startup.restored_payload.expect("the copy is offered");
        let recovered = crate::workbook_io::restore_workbook_from_snapshot(&payload)
            .expect("the offered draft opens");
        worker
            .initialize_workbook(1, recovered.active, recovered.sheets)
            .expect("initialize");
        worker.wait_for_result(1).expect("initial result");
    }
    let (_worker, startup, _saves, _exports) = start_with_startup(&scratch);
    assert_eq!(startup.restored_source, Some(file));
}

/// Two kept copies: the oldest is offered, and the newer one is kept on disk.
#[test]
fn startup_offers_the_oldest_kept_copy_and_keeps_the_others() {
    let scratch = Scratch::new();
    let legacy = scratch.0.clone();
    let mut older = Sheet::new("Older");
    older.set_raw(cell("A1"), "OLDEST draft");
    let mut newer = Sheet::new("Newer");
    newer.set_raw(cell("A1"), "NEWER draft");
    let older_package = crate::workbook_io::workbook_package_bytes(&[older], 0).expect("package");
    let newer_package = crate::workbook_io::workbook_package_bytes(&[newer], 0).expect("package");
    crate::protection_copies::write_new(&legacy, None, &older_package).expect("older copy");
    crate::protection_copies::write_new(&legacy, None, &newer_package).expect("newer copy");

    let (_worker, startup, _saves, _exports) = start_with_startup(&scratch);
    let payload = startup.restored_payload.expect("a kept copy is offered");
    assert!(
        holds(&payload, "OLDEST draft"),
        "the oldest copy was not offered"
    );
    assert!(
        !holds(&payload, "NEWER draft"),
        "the newer copy was offered first"
    );
    assert_eq!(
        kept_copies(&scratch).len(),
        2,
        "no copy may be discarded at startup"
    );
}
