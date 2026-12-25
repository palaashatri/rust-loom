//! A password-protected workbook must never reach disk in the clear (#150):
//! recovery stays off, Save As to a Loom workbook is refused, and exports are
//! sealed with the password or refused.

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
    }
}

fn files_under(path: &Path, found: &mut Vec<PathBuf>) {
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
