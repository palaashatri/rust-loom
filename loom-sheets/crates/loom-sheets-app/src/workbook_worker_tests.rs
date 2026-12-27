use super::*;
use loom_production::snapshot::SnapshotRecovery;
use std::fs;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_TEMP_ID: AtomicU64 = AtomicU64::new(0);

struct ScratchDirectory(PathBuf);

fn versioned_recovery_path(base: &Path) -> PathBuf {
    let name = base
        .file_name()
        .and_then(|name| name.to_str())
        .expect("scratch directory name");
    base.with_file_name(format!("{name}.sheets-recovery-v1"))
}

impl ScratchDirectory {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "loom-sheets-worker-{}-{}",
            std::process::id(),
            NEXT_TEMP_ID.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&path).expect("create test recovery directory");
        Self(path)
    }

    fn path(&self) -> PathBuf {
        self.0.clone()
    }
}

impl Drop for ScratchDirectory {
    fn drop(&mut self) {
        if fs::remove_dir_all(&self.0).is_err() {
            let _ = fs::remove_file(&self.0);
        }
        let versioned = versioned_recovery_path(&self.0);
        if fs::remove_dir_all(&versioned).is_err() {
            let _ = fs::remove_file(versioned);
        }
    }
}

fn cell(revision: u64, cell: CellRef, raw: &str) -> PendingUpdate {
    PendingUpdate::Cell(CellUpdate {
        revision,
        active_sheet: 0,
        sheet: 0,
        cell,
        raw: Some(raw.to_string()),
    })
}

fn value<'a>(result: &'a WorkbookResult, address: &str) -> &'a Value {
    result
        .values
        .get(&CellRef::parse(address).unwrap())
        .expect("calculated cell value")
}

fn export_operation(
    operation_id: u64,
    generation: u64,
    revision: u64,
    format: crate::export_operations::ExportFormat,
    path: PathBuf,
) -> crate::export_operations::ExportOperation {
    crate::export_operations::ExportOperation {
        operation_id,
        document_generation: generation,
        target_revision: revision,
        format,
        path,
        source_name: "Test workbook".into(),
        require_encryption: false,
    }
}

fn start_worker_with_exports(
    temporary: &ScratchDirectory,
) -> (
    WorkbookWorker,
    std::sync::mpsc::Receiver<crate::export_operations::ExportCompletion>,
) {
    let (save_tx, _save_rx) = std::sync::mpsc::channel();
    let (export_tx, export_rx) = std::sync::mpsc::channel();
    let (worker, startup) = WorkbookWorker::start_at_with_file_completions(
        temporary.path(),
        "loom.sheets/1",
        save_tx,
        export_tx,
    )
    .expect("start worker with export completion channel");
    assert!(startup.recovery_error.is_none());
    (worker, export_rx)
}

#[test]
fn pending_updates_keep_latest_value_per_cell_and_keep_other_cells() {
    let a1 = CellRef::parse("A1").unwrap();
    let b1 = CellRef::parse("B1").unwrap();
    let mut pending = PendingBatch::default();

    pending.merge(cell(1, a1, "old"));
    pending.merge(cell(2, a1, "new"));
    pending.merge(cell(3, b1, "kept"));

    assert_eq!(pending.revision, 3);
    assert_eq!(
        pending.cells.get(&(0, a1)).and_then(Option::as_deref),
        Some("new")
    );
    assert_eq!(
        pending.cells.get(&(0, b1)).and_then(Option::as_deref),
        Some("kept")
    );
}

#[test]
fn replacement_drops_older_deltas_and_keeps_later_deltas() {
    let a1 = CellRef::parse("A1").unwrap();
    let b1 = CellRef::parse("B1").unwrap();
    let mut replacement = Sheet::new("replacement");
    replacement.set_str("A1", "replacement value");
    let mut pending = PendingBatch::default();

    pending.merge(cell(1, a1, "old A1"));
    pending.merge(cell(2, b1, "old B1"));
    pending.merge(PendingUpdate::Replace {
        revision: 3,
        active_sheet: 0,
        sheets: vec![replacement],
        source: None,
    });
    pending.merge(cell(4, b1, "new B1"));

    assert_eq!(pending.revision, 4);
    assert_eq!(
        pending.replacement.as_ref().unwrap()[0].raw(a1),
        Some("replacement value")
    );
    assert_eq!(pending.cells.len(), 1);
    assert_eq!(
        pending.cells.get(&(0, b1)).and_then(Option::as_deref),
        Some("new B1")
    );
    assert!(!pending.cells.contains_key(&(0, a1)));
}

#[test]
fn latest_result_slot_never_replaces_a_newer_revision() {
    let shared = Shared::default();
    publish_result(
        &shared,
        WorkbookResult {
            revision: 2,
            active_sheet: 1,
            values: HashMap::new(),
            recovery_error: None,
            input_error: None,
            dirty: true,
            update_kind: WorkerUpdateKind::InitialModel,
            cell_updates: 0,
            evaluation_duration: Duration::ZERO,
            recovery_package_duration: Duration::ZERO,
            recovery_journal_duration: Duration::ZERO,
        },
    );
    publish_result(
        &shared,
        WorkbookResult {
            revision: 1,
            active_sheet: 0,
            values: HashMap::new(),
            recovery_error: None,
            input_error: None,
            dirty: true,
            update_kind: WorkerUpdateKind::InitialModel,
            cell_updates: 0,
            evaluation_duration: Duration::ZERO,
            recovery_package_duration: Duration::ZERO,
            recovery_journal_duration: Duration::ZERO,
        },
    );

    assert_eq!(
        shared
            .latest_result
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .revision,
        2
    );
}

#[test]
fn worker_evaluates_replacement_then_a_cell_delta() {
    let temporary = ScratchDirectory::new();
    let (worker, startup) =
        WorkbookWorker::start_at(temporary.path(), "loom.sheets/1").expect("start worker");
    assert!(startup.recovery_error.is_none());
    let mut sheet = Sheet::new("worker");
    sheet.set_str("A1", "2");
    sheet.set_str("B1", "=A1+3");
    worker
        .submit_replacement(1, 0, vec![sheet], None)
        .expect("send initial workbook");
    let first = worker.wait_for_result(1).expect("first result");
    assert_eq!(value(&first, "B1"), &Value::Number(5.0));

    worker
        .submit_cell(CellUpdate {
            revision: 2,
            active_sheet: 0,
            sheet: 0,
            cell: CellRef::parse("A1").unwrap(),
            raw: Some("4".to_string()),
        })
        .expect("send cell edit");
    let second = worker.wait_for_result(2).expect("second result");
    assert_eq!(second.revision, 2);
    assert_eq!(value(&second, "B1"), &Value::Number(7.0));
    assert!(second.recovery_error.is_none());
}

#[test]
fn csv_export_barrier_exports_revision_n_before_later_edit_n_plus_one() {
    let temporary = ScratchDirectory::new();
    let (worker, exports) = start_worker_with_exports(&temporary);
    let mut data = Sheet::new("Data");
    data.set_str("A1", "100");
    let mut report = Sheet::new("Report");
    report.set_str("A1", "1");
    report.set_str("B1", "=A1+1");
    worker
        .initialize_workbook(1, 1, vec![data, report])
        .expect("initialize workbook");
    worker.wait_for_result(1).expect("initial workbook result");

    let target = temporary.path().join("revision-n.csv");
    worker
        .submit_cell(CellUpdate {
            revision: 2,
            active_sheet: 1,
            sheet: 1,
            cell: CellRef::parse("A1").unwrap(),
            raw: Some("2".into()),
        })
        .expect("queue revision N");
    worker
        .queue_export(export_operation(
            1,
            1,
            2,
            crate::export_operations::ExportFormat::Csv,
            target.clone(),
        ))
        .expect("queue export barrier at revision N");
    worker
        .submit_cell(CellUpdate {
            revision: 3,
            active_sheet: 1,
            sheet: 1,
            cell: CellRef::parse("A1").unwrap(),
            raw: Some("3".into()),
        })
        .expect("queue revision N plus one");

    let completion = exports
        .recv_timeout(Duration::from_secs(5))
        .expect("CSV export completion");
    assert_eq!(completion.operation.operation_id, 1);
    assert_eq!(
        completion.result,
        Ok(crate::export_operations::ExportOutputSummary::Csv {
            sheet_name: "Report".into()
        })
    );
    let exported = std::fs::read_to_string(&target).expect("read independently written CSV");
    let exported_sheet = loom_sheets_core::from_csv("Export", &exported);
    assert_eq!(exported_sheet.raw(CellRef::parse("A1").unwrap()), Some("2"));
    assert_eq!(
        exported_sheet.raw(CellRef::parse("B1").unwrap()),
        Some("=A1+1")
    );
    let final_result = worker
        .wait_for_result(3)
        .expect("revision N plus one result");
    assert_eq!(final_result.revision, 3);
    assert_eq!(final_result.active_sheet, 1);
    assert_eq!(value(&final_result, "B1"), &Value::Number(4.0));
    eprintln!(
        "CSV worker export fixture: 2 sheets, active Report sheet, 1 edited cell, worker duration {} us",
        completion.worker_duration.as_micros()
    );
}

#[test]
fn export_completions_keep_fifo_order_across_success_and_atomic_write_failure() {
    let temporary = ScratchDirectory::new();
    let (worker, exports) = start_worker_with_exports(&temporary);
    let mut sheet = Sheet::new("Data");
    sheet.set_str("A1", "=A2+1");
    worker
        .initialize_workbook(1, 0, vec![sheet])
        .expect("initialize workbook");
    worker.wait_for_result(1).expect("initial workbook result");
    let blocked_parent = temporary.path().join("parent-file");
    std::fs::write(&blocked_parent, b"regular file").expect("create regular-file parent");

    let first = temporary.path().join("first.csv");
    let failed = blocked_parent.join("nested.csv");
    let last = temporary.path().join("last.csv");
    for (operation_id, path) in [(1, first.clone()), (2, failed.clone()), (3, last.clone())] {
        worker
            .queue_export(export_operation(
                operation_id,
                1,
                1,
                crate::export_operations::ExportFormat::Csv,
                path,
            ))
            .expect("queue export");
    }

    let completions = (0..3)
        .map(|_| {
            exports
                .recv_timeout(Duration::from_secs(5))
                .expect("export completion")
        })
        .collect::<Vec<_>>();
    assert_eq!(
        completions
            .iter()
            .map(|completion| completion.operation.operation_id)
            .collect::<Vec<_>>(),
        [1, 2, 3]
    );
    assert!(completions[0].result.is_ok());
    assert!(completions[1]
        .result
        .as_ref()
        .expect_err("regular-file parent must fail")
        .contains("could not be inspected before a plain export"));
    assert!(completions[2].result.is_ok());
    assert!(first.exists());
    assert!(!failed.exists());
    assert!(last.exists());
}

#[test]
fn worker_completion_sequence_tracks_export_before_save() {
    let temporary = ScratchDirectory::new();
    let (save_tx, save_rx) = std::sync::mpsc::channel();
    let (export_tx, export_rx) = std::sync::mpsc::channel();
    let (worker, startup) = WorkbookWorker::start_at_with_file_completions(
        temporary.path(),
        "loom.sheets/1",
        save_tx,
        export_tx,
    )
    .expect("start worker with both completion channels");
    assert!(startup.recovery_error.is_none());
    worker
        .initialize_workbook(1, 0, vec![Sheet::new("Data")])
        .expect("initialize workbook");
    worker.wait_for_result(1).expect("initial workbook result");

    let blocked_parent = temporary.path().join("regular-file-parent");
    fs::write(&blocked_parent, b"regular file").expect("create regular file parent");
    let export_path = blocked_parent.join("export.csv");
    let save_path = temporary.path().join("saved.loomtable");
    worker
        .queue_export(export_operation(
            1,
            1,
            1,
            crate::export_operations::ExportFormat::Csv,
            export_path,
        ))
        .expect("queue Export first");
    worker
        .queue_save(1, 1, 1, None, save_path)
        .expect("queue Save second");

    let export = export_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("Export completion");
    let save = save_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("Save completion");
    assert_eq!(export.completion_sequence, 1);
    assert_eq!(save.completion_sequence, 2);
    assert!(export.result.is_err());
    assert!(save.write_result.is_ok());
}

#[test]
fn queued_file_operations_fail_until_worker_input_is_resynchronized() {
    let temporary = ScratchDirectory::new();
    let (save_tx, save_rx) = std::sync::mpsc::channel();
    let (export_tx, export_rx) = std::sync::mpsc::channel();
    let (worker, startup) = WorkbookWorker::start_at_with_file_completions(
        temporary.path(),
        "loom.sheets/1",
        save_tx,
        export_tx,
    )
    .expect("start worker with file completions");
    assert!(startup.recovery_error.is_none());
    let mut initial = Sheet::new("Data");
    initial.set_str("A1", "1");
    worker
        .initialize_workbook(1, 0, vec![initial])
        .expect("initialize workbook");
    worker.wait_for_result(1).expect("initial worker result");

    let (entered, release) = worker.enqueue_test_gate();
    entered
        .recv_timeout(Duration::from_secs(5))
        .expect("worker gate");
    worker
        .submit_cell(CellUpdate {
            revision: 2,
            active_sheet: 0,
            sheet: 99,
            cell: CellRef::parse("A1").expect("cell reference"),
            raw: Some("unapplied edit".into()),
        })
        .expect("queue invalid input revision");
    let failed_save_path = temporary.path().join("must-not-save.loomtable");
    let failed_export_path = temporary.path().join("must-not-export.csv");
    worker
        .queue_save(1, 1, 2, None, failed_save_path.clone())
        .expect("queue Save behind invalid input");
    worker
        .queue_export(export_operation(
            1,
            1,
            2,
            crate::export_operations::ExportFormat::Csv,
            failed_export_path.clone(),
        ))
        .expect("queue Export behind invalid input");
    release.send(()).expect("release worker gate");

    let failed_save = save_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("failed Save completion");
    let failed_export = export_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("failed Export completion");
    assert!(failed_save
        .write_result
        .as_ref()
        .expect_err("Save must reject the incomplete worker mirror")
        .contains("cell edit targets missing sheet 99"));
    assert!(failed_export
        .result
        .as_ref()
        .expect_err("Export must reject the incomplete worker mirror")
        .contains("cell edit targets missing sheet 99"));
    assert!(!failed_save_path.exists());
    assert!(!failed_export_path.exists());
    assert_eq!(
        worker
            .pending_input_failure()
            .expect("read worker input-failure latch")
            .map(|failure| failure.revision),
        Some(2)
    );

    let mut resynchronized = Sheet::new("Data");
    resynchronized.set_str("A1", "2");
    worker
        .submit_replacement(3, 0, vec![resynchronized], None)
        .expect("queue full workbook resynchronization");
    worker
        .wait_for_result(3)
        .expect("successful resynchronization result");
    assert!(worker.pending_input_failure().unwrap().is_none());
    let saved_path = temporary.path().join("resynchronized.loomtable");
    let exported_path = temporary.path().join("resynchronized.csv");
    worker
        .queue_save(2, 1, 3, None, saved_path.clone())
        .expect("queue Save after resynchronization");
    worker
        .queue_export(export_operation(
            2,
            1,
            3,
            crate::export_operations::ExportFormat::Csv,
            exported_path.clone(),
        ))
        .expect("queue Export after resynchronization");
    assert!(save_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("resynchronized Save completion")
        .write_result
        .is_ok());
    assert!(export_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("resynchronized Export completion")
        .result
        .is_ok());
    assert!(saved_path.exists());
    assert!(exported_path.exists());
}

#[test]
fn xlsx_export_uses_every_worker_owned_sheet() {
    let temporary = ScratchDirectory::new();
    let (worker, exports) = start_worker_with_exports(&temporary);
    let mut data = Sheet::new("Data");
    data.set_str("A1", "source");
    let mut report = Sheet::new("Report");
    report.set_str("A1", "=Data!A1");
    worker
        .initialize_workbook(1, 1, vec![data, report])
        .expect("initialize workbook");
    worker.wait_for_result(1).expect("initial workbook result");
    let path = temporary.path().join("all-sheets.xlsx");
    worker
        .queue_export(export_operation(
            1,
            1,
            1,
            crate::export_operations::ExportFormat::Xlsx,
            path.clone(),
        ))
        .expect("queue XLSX export");

    let completion = exports
        .recv_timeout(Duration::from_secs(5))
        .expect("XLSX export completion");
    assert!(completion.result.is_ok(), "{:?}", completion.result);
    let bytes = std::fs::read(path).expect("read independently written XLSX");
    let imported = loom_sheets_core::extract_xlsx_sheets(&bytes).expect("inspect XLSX sheets");
    assert_eq!(imported.len(), 2);
    assert_eq!(imported[0].name, "Data");
    assert_eq!(imported[1].name, "Report");
    assert_eq!(
        imported[1].raw(CellRef::parse("A1").unwrap()),
        Some("=Data!A1")
    );
}

#[test]
fn export_returns_an_error_when_its_target_revision_is_unavailable() {
    let temporary = ScratchDirectory::new();
    let (worker, exports) = start_worker_with_exports(&temporary);
    worker
        .initialize_workbook(1, 0, vec![Sheet::new("Data")])
        .expect("initialize workbook");
    worker.wait_for_result(1).expect("initial workbook result");
    let target = temporary.path().join("unavailable.csv");
    worker
        .queue_export(export_operation(
            1,
            1,
            2,
            crate::export_operations::ExportFormat::Csv,
            target.clone(),
        ))
        .expect("queue export for unavailable revision");

    let completion = exports
        .recv_timeout(Duration::from_secs(5))
        .expect("unavailable export completion");
    assert_eq!(completion.operation.target_revision, 2);
    assert!(completion
        .result
        .expect_err("export must fail at a mismatched revision")
        .contains("revision 2 is unavailable; worker is at revision 1"));
    assert!(!target.exists());
}

#[test]
fn startup_restores_the_saved_active_tab_and_worker_values_match_evaluation() {
    let temporary = ScratchDirectory::new();
    let mut source = Sheet::new("Data");
    source.set_str("B1", "4");
    let mut report = Sheet::new("Report");
    report.set_str("A1", "=Data!B1+3");
    let sheets = vec![source, report];
    let payload = workbook_package_bytes(&sheets, 1).expect("package workbook");
    let mut recovery = SnapshotRecovery::open_at(temporary.path()).expect("open recovery");
    recovery
        .record("startup fixture", payload)
        .expect("write recovered workbook");
    drop(recovery);

    let (worker, startup) =
        WorkbookWorker::start_at(temporary.path(), "loom.sheets/1").expect("start worker");
    let recovered = crate::restore_workbook_from_snapshot(
        startup
            .restored_payload
            .as_deref()
            .expect("startup recovery payload"),
    )
    .expect("restore startup workbook");
    assert_eq!(recovered.active, 1);
    let expected = evaluate_workbook(&recovered.sheets)[recovered.active].clone();
    worker
        .initialize_workbook(1, recovered.active, recovered.sheets)
        .expect("initialize restored workbook on worker");
    let result = worker.wait_for_result(1).expect("initial values");

    assert_eq!(result.active_sheet, recovered.active);
    assert_eq!(result.values, expected);
    assert_eq!(
        result.values.get(&CellRef::parse("A1").unwrap()),
        Some(&Value::Number(7.0))
    );
}

#[test]
fn an_untouched_stored_draft_is_replaced_so_later_edits_are_not_based_on_it() {
    let temporary = ScratchDirectory::new();
    // The previous build wrote an untouched blank, its only tab named "Untitled",
    // into the versioned recovery store and then was force-killed.
    let (worker, _) =
        WorkbookWorker::start_at(temporary.path(), "loom.sheets/1").expect("start worker");
    worker
        .initialize_workbook(1, 0, vec![Sheet::new("Untitled")])
        .expect("initialize the stale blank");
    worker.wait_for_result(1).expect("stale blank result");
    drop(worker);

    let (worker, startup) =
        WorkbookWorker::start_at(temporary.path(), "loom.sheets/1").expect("restart worker");
    assert!(
        startup.restored_payload.is_some(),
        "the stale blank is stored"
    );
    worker
        .initialize_workbook_replacing_stored_draft(1, 0, vec![Sheet::new("Sheet 1")])
        .expect("initialize the fresh blank");
    worker.wait_for_result(1).expect("initial result");
    worker
        .submit_cell(CellUpdate {
            revision: 2,
            active_sheet: 0,
            sheet: 0,
            cell: CellRef::parse("A1").unwrap(),
            raw: Some("42".to_string()),
        })
        .expect("send cell edit");
    worker.wait_for_result(2).expect("edit result");
    drop(worker);

    // Relaunch after the crash: the edit restores on the fresh blank, not on
    // the stale "Untitled" checkpoint it would otherwise sit on.
    let (_worker, startup) =
        WorkbookWorker::start_at(temporary.path(), "loom.sheets/1").expect("restart worker");
    let restored = crate::restore_workbook_from_snapshot(
        startup
            .restored_payload
            .as_deref()
            .expect("the edit is recovered"),
    )
    .expect("restore the recovered workbook");
    assert_eq!(restored.sheets[0].name, "Sheet 1");
    assert_eq!(
        restored.sheets[0].raw(CellRef::parse("A1").unwrap()),
        Some("42")
    );
}

#[test]
fn startup_migrates_legacy_recovery_after_v1_baseline_publication() {
    let temporary = ScratchDirectory::new();
    let recovery_path = temporary.path();
    let mut data = Sheet::new("Data");
    data.set_str("A1", "6");
    data.set_str("B1", "=A1*2");
    let mut image =
        loom_sheets_core::SheetObject::image(CellRef { row: 0, col: 3 }, "legacy-chart.png")
            .expect("image object");
    image.embedded = Some(vec![137, 80, 78, 71, 13, 10, 26, 10].into());
    data.objects.push(image);
    let mut report = Sheet::new("Report");
    report.set_str("A1", "=Data!B1+3");
    let expected = workbook_package_bytes(&[data, report], 1).expect("legacy package");

    let mut legacy = SnapshotRecovery::open_at(&recovery_path).expect("open legacy recovery");
    legacy
        .record("legacy workbook", expected.clone())
        .expect("record legacy full package");
    drop(legacy);

    let operations_path = recovery_path.join("operations.jsonl");
    let mut legacy_file = OpenOptions::new()
        .append(true)
        .open(&operations_path)
        .expect("open legacy journal for torn-tail fixture");
    legacy_file
        .write_all(b"{\"sequence\": 2,")
        .expect("append torn legacy tail");
    legacy_file.sync_all().expect("sync torn legacy tail");
    drop(legacy_file);
    assert!(operations_path.exists());

    let (worker, startup) =
        WorkbookWorker::start_at(recovery_path.clone(), "loom.sheets/1").expect("start worker");
    assert!(startup.recovery_error.is_none());
    assert_eq!(startup.restored_payload, Some(expected));
    let restored = crate::restore_workbook_from_snapshot(
        startup
            .restored_payload
            .as_deref()
            .expect("legacy recovery payload"),
    )
    .expect("restore legacy workbook");
    assert_eq!(restored.active, 1);
    assert_eq!(
        restored.sheets[0].raw(CellRef::parse("B1").unwrap()),
        Some("=A1*2")
    );
    assert_eq!(
        restored.sheets[0].objects[0].embedded.as_deref(),
        Some(&[137, 80, 78, 71, 13, 10, 26, 10][..])
    );

    worker
        .initialize_workbook(1, restored.active, restored.sheets)
        .expect("publish versioned baseline from restored workbook");
    let result = worker.wait_for_result(1).expect("initial worker result");
    assert!(result.recovery_error.is_none());
    drop(worker);

    assert!(
        !operations_path.exists(),
        "legacy operations are removed only after the verified v1 baseline is published"
    );
    let legacy_marker: serde_json::Value = serde_json::from_slice(
        &fs::read(versioned_recovery_path(&recovery_path).join("legacy-migration.json"))
            .expect("read migration marker"),
    )
    .expect("decode migration marker");
    assert_eq!(legacy_marker["phase"], "complete");
    let versioned = loom_production::RecoveryJournal::open(versioned_recovery_path(&recovery_path))
        .expect("open versioned recovery journal");
    let recovered = versioned.recover().expect("read versioned baseline");
    assert!(recovered.checkpoint.is_some());
    assert!(recovered.operations.is_empty());
}

#[test]
fn versioned_cell_recovery_replays_exact_edits_after_a_complete_checkpoint() {
    let temporary = ScratchDirectory::new();
    let recovery_path = temporary.path();
    let (worker, startup) =
        WorkbookWorker::start_at(recovery_path.clone(), "loom.sheets/1").expect("start worker");
    assert!(startup.recovery_error.is_none());

    let mut data = Sheet::new("Data");
    data.set_str("A1", "8");
    data.set_str("A2", "delete me");
    data.set_str("B1", "=A1*2");
    let mut image = loom_sheets_core::SheetObject::image(CellRef { row: 0, col: 3 }, "chart.png")
        .expect("image object");
    image.embedded = Some(vec![137, 80, 78, 71, 13, 10, 26, 10].into());
    data.objects.push(image);
    let mut report = Sheet::new("Report");
    report.set_str("A1", "=Data!B1+1");

    worker
        .initialize_workbook(1, 0, vec![data, report])
        .expect("initialize complete workbook");
    worker
        .wait_for_result(1)
        .expect("complete checkpoint result");

    let (entered, release) = worker.enqueue_test_gate();
    entered
        .recv_timeout(Duration::from_secs(5))
        .expect("worker gate");
    worker
        .submit_cell(CellUpdate {
            revision: 2,
            active_sheet: 1,
            sheet: 0,
            cell: CellRef::parse("A1").expect("A1"),
            raw: Some("11".to_string()),
        })
        .expect("overwrite cell");
    worker
        .submit_cell(CellUpdate {
            revision: 3,
            active_sheet: 1,
            sheet: 0,
            cell: CellRef::parse("C1").expect("C1"),
            raw: Some(String::new()),
        })
        .expect("set explicit empty cell");
    worker
        .submit_cell(CellUpdate {
            revision: 4,
            active_sheet: 1,
            sheet: 0,
            cell: CellRef::parse("A2").expect("A2"),
            raw: None,
        })
        .expect("delete cell");
    worker.submit_active(5, 1).expect("change active sheet");
    release.send(()).expect("release worker gate");
    worker
        .wait_for_result(5)
        .expect("durable edit batch result");
    drop(worker);

    let versioned_directory = versioned_recovery_path(&recovery_path);
    let journal = loom_production::RecoveryJournal::open(&versioned_directory)
        .expect("open Sheets versioned recovery journal");
    let recovered = journal.recover().expect("read versioned recovery");
    assert!(
        recovered.checkpoint.is_some(),
        "the versioned journal must start from one complete package"
    );
    // Each edit accepted while the gate was held was journaled at submit
    // time (#129), so the three cell edits and the tab move are four durable
    // records rather than one coalesced worker batch.
    assert_eq!(recovered.operations.len(), 4);

    let (_restarted_worker, restarted) =
        WorkbookWorker::start_at(recovery_path, "loom.sheets/1").expect("restart worker");
    let payload = restarted
        .restored_payload
        .as_deref()
        .expect("replayed versioned workbook payload");
    let restored =
        crate::restore_workbook_from_snapshot(payload).expect("decode replayed workbook package");
    assert_eq!(restored.active, 1);
    assert_eq!(
        restored.sheets[0].raw(CellRef::parse("A1").unwrap()),
        Some("11")
    );
    assert_eq!(restored.sheets[0].raw(CellRef::parse("A2").unwrap()), None);
    assert_eq!(
        restored.sheets[0].raw(CellRef::parse("B1").unwrap()),
        Some("=A1*2")
    );
    assert_eq!(
        restored.sheets[0].raw(CellRef::parse("C1").unwrap()),
        Some("")
    );
    assert_eq!(
        restored.sheets[1].raw(CellRef::parse("A1").unwrap()),
        Some("=Data!B1+1")
    );
    assert_eq!(
        restored.sheets[0].objects[0].embedded.as_deref(),
        Some(&[137, 80, 78, 71, 13, 10, 26, 10][..])
    );
}

#[test]
fn initialize_workbook_returns_worker_owned_ui_copy_and_calculates_values() {
    let temporary = ScratchDirectory::new();
    let (worker, startup) =
        WorkbookWorker::start_at(temporary.path(), "loom.sheets/1").expect("worker");
    assert!(startup.recovery_error.is_none());

    let mut sheet = Sheet::new("initialized");
    sheet.set_str("A1", "6");
    sheet.set_str("B1", "=A1+4");
    let expected_values = evaluate_workbook(std::slice::from_ref(&sheet))[0].clone();
    let model = worker
        .initialize_workbook(1, 0, vec![sheet])
        .expect("initialize workbook on worker");
    let result = worker.wait_for_result(1).expect("initial calculation");

    assert_eq!(model.active_sheet, 0);
    assert_eq!(model.sheets.len(), 1);
    assert_eq!(
        model.sheets[0].raw(CellRef::parse("B1").unwrap()),
        Some("=A1+4")
    );
    assert_eq!(result.values, expected_values);
    assert_eq!(value(&result, "B1"), &Value::Number(10.0));
}

#[test]
fn initializing_a_cancelable_startup_import_does_not_replace_recovery() {
    let temporary = ScratchDirectory::new();
    let recovery_dir = temporary.path();
    let mut previous = Sheet::new("Recovered");
    previous.set_str("A1", "keep this recovery");
    let previous_payload = workbook_package_bytes(std::slice::from_ref(&previous), 0)
        .expect("package previous recovery");
    let mut recovery = SnapshotRecovery::open_at(&recovery_dir).expect("open recovery");
    recovery
        .record("previous workbook", previous_payload.clone())
        .expect("write previous recovery");
    drop(recovery);

    let (worker, startup) =
        WorkbookWorker::start_at(recovery_dir.clone(), "loom.sheets/1").expect("start worker");
    assert_eq!(startup.restored_payload, Some(previous_payload.clone()));
    worker
        .initialize_workbook_without_recovery(1, 0, vec![Sheet::new("Untitled")])
        .expect("show blank workbook until import confirmation");
    worker.wait_for_result(1).expect("blank initial values");
    drop(worker);

    let mut reopened = SnapshotRecovery::open_at(&recovery_dir).expect("reopen recovery");
    assert_eq!(
        reopened.take_restored_payload(),
        Some(previous_payload),
        "cancelling startup import must not replace recoverable work"
    );
}

#[test]
fn save_barrier_flushes_pending_work_and_compacts_recovery() {
    let temporary = ScratchDirectory::new();
    let recovery_path = temporary.path().join("recovery");
    std::fs::create_dir_all(&recovery_path).expect("create recovery directory");
    let save_path = temporary.path().join("saved.loomtable");
    let (save_sender, save_receiver) = std::sync::mpsc::channel();
    let (worker, _) = WorkbookWorker::start_at_with_completions(
        recovery_path.clone(),
        "loom.sheets/1",
        save_sender,
    )
    .expect("worker");
    let mut sheet = Sheet::new("checkpoint");
    sheet.set_str("A1", "12");
    let payload =
        workbook_package_bytes(std::slice::from_ref(&sheet), 0).expect("saved workbook package");

    worker
        .submit_replacement(1, 0, vec![sheet], None)
        .expect("queue pending workbook");
    worker
        .queue_save(1, 1, 1, None, save_path)
        .expect("queue save barrier");
    let completion = save_receiver
        .recv_timeout(Duration::from_secs(5))
        .expect("save completion");
    assert!(completion.write_result.is_ok());
    assert_eq!(completion.checkpoint_result, Some(Ok(())));
    let (baseline, active_sheet) = completion.baseline.expect("saved baseline");
    assert_eq!(active_sheet, 0);
    assert_eq!(baseline[0].raw(CellRef::parse("A1").unwrap()), Some("12"));

    drop(worker);
    let (_restarted_worker, startup) =
        WorkbookWorker::start_at(recovery_path, "loom.sheets/1").expect("reopen recovery");
    assert_eq!(startup.restored_payload, Some(payload));
}

#[test]
fn checkpoint_at_revision_n_preserves_later_n_plus_one_recovery() {
    let temporary = ScratchDirectory::new();
    let recovery_path = temporary.path().join("recovery");
    std::fs::create_dir_all(&recovery_path).expect("create recovery directory");
    let (save_sender, save_receiver) = std::sync::mpsc::channel();
    let (worker, _) = WorkbookWorker::start_at_with_completions(
        recovery_path.clone(),
        "loom.sheets/1",
        save_sender,
    )
    .expect("worker");
    let a1 = CellRef::parse("A1").unwrap();
    let mut saved_n = Sheet::new("checkpoint ordering");
    saved_n.set_str("A1", "saved N");
    worker
        .initialize_workbook(1, 0, vec![saved_n.clone()])
        .expect("initialize revision N");
    worker.wait_for_result(1).expect("revision N recovery");

    worker
        .queue_save(1, 1, 1, None, temporary.path().join("saved-n.loomtable"))
        .expect("queue checkpoint revision N");
    worker
        .submit_cell(CellUpdate {
            revision: 2,
            active_sheet: 0,
            sheet: 0,
            cell: a1,
            raw: Some("unsaved N+1".to_string()),
        })
        .expect("queue revision N+1 after save barrier");
    let completion = save_receiver
        .recv_timeout(Duration::from_secs(5))
        .expect("revision N save completion");
    assert!(completion.write_result.is_ok());
    assert_eq!(completion.checkpoint_result, Some(Ok(())));
    worker.wait_for_result(2).expect("revision N+1 recovery");
    drop(worker);

    let (_restarted_worker, startup) =
        WorkbookWorker::start_at(recovery_path, "loom.sheets/1").expect("reopen recovery");
    let payload = startup
        .restored_payload
        .expect("revision N+1 recovery payload");
    let workbook = crate::restore_workbook_from_snapshot(&payload).expect("restore workbook");
    assert_eq!(
        workbook.sheets[0].raw(a1),
        Some("unsaved N+1"),
        "checkpoint N must not erase recovery for N+1"
    );
}

#[test]
fn save_reports_native_file_write_failure_without_checkpointing() {
    let temporary = ScratchDirectory::new();
    let recovery_path = temporary.path();
    let (save_sender, save_receiver) = std::sync::mpsc::channel();
    let (worker, _) = WorkbookWorker::start_at_with_completions(
        recovery_path.clone(),
        "loom.sheets/1",
        save_sender,
    )
    .expect("worker");
    let mut sheet = Sheet::new("write failure");
    sheet.set_str("A1", "saved data");
    worker
        .initialize_workbook(1, 0, vec![sheet])
        .expect("initialize workbook");
    worker.wait_for_result(1).expect("initial result");
    worker
        .queue_save(1, 1, 1, None, recovery_path.clone())
        .expect("queue save to a directory path");

    let completion = save_receiver
        .recv_timeout(Duration::from_secs(5))
        .expect("failed save completion");
    assert!(completion.write_result.is_err());
    assert!(completion.checkpoint_result.is_none());
    assert!(completion.baseline.is_none());
}

#[test]
fn save_reports_recovery_checkpoint_failure_after_native_write() {
    let temporary = ScratchDirectory::new();
    let recovery_path = temporary.path();
    let (save_sender, save_receiver) = std::sync::mpsc::channel();
    let (worker, _) = WorkbookWorker::start_at_with_completions(
        recovery_path.clone(),
        "loom.sheets/1",
        save_sender,
    )
    .expect("worker");
    let mut sheet = Sheet::new("recovery failure");
    sheet.set_str("A1", "saved data");
    worker
        .initialize_workbook(1, 0, vec![sheet])
        .expect("initialize workbook");
    worker.wait_for_result(1).expect("initial result");

    let versioned_path = versioned_recovery_path(&recovery_path);
    fs::remove_dir_all(&versioned_path).expect("remove versioned recovery directory");
    fs::write(&versioned_path, "block recovery directory")
        .expect("block versioned recovery directory");
    let saved_path = recovery_path.with_extension("loomtable");
    worker
        .queue_save(1, 1, 1, None, saved_path.clone())
        .expect("queue save with broken recovery writer");

    let completion = save_receiver
        .recv_timeout(Duration::from_secs(5))
        .expect("save completion");
    assert!(completion.write_result.is_ok());
    assert!(completion
        .checkpoint_result
        .is_some_and(|result| result.is_err()));
    assert!(completion.baseline.is_some());
    assert!(saved_path.exists());
    let _ = fs::remove_file(saved_path);
}

#[test]
fn worker_reports_recovery_failure_and_keeps_evaluated_values() {
    let temporary = ScratchDirectory::new();
    let recovery_path = temporary.path();
    let (worker, startup) =
        WorkbookWorker::start_at(recovery_path.clone(), "loom.sheets/1").expect("start worker");
    assert!(startup.recovery_error.is_none());
    let versioned_path = versioned_recovery_path(&recovery_path);
    fs::remove_dir_all(&versioned_path).expect("remove versioned recovery directory");
    fs::write(&versioned_path, "block recovery directory").expect("replace with a file");

    let mut sheet = Sheet::new("in memory");
    sheet.set_str("A1", "7");
    sheet.set_str("B1", "=A1+1");
    worker
        .submit_replacement(1, 0, vec![sheet], None)
        .expect("send workbook");
    let result = worker.wait_for_result(1).expect("calculated result");

    assert_eq!(value(&result, "B1"), &Value::Number(8.0));
    assert!(result.recovery_error.is_some());
}

#[test]
fn shutdown_drains_the_last_pending_edit_to_recovery() {
    let temporary = ScratchDirectory::new();
    let recovery_path = temporary.path();
    let (worker, _) =
        WorkbookWorker::start_at(recovery_path.clone(), "loom.sheets/1").expect("start worker");
    let mut sheet = Sheet::new("shutdown");
    sheet.set_str("A1", "2");
    sheet.set_str("B1", "=A1+1");
    worker
        .submit_replacement(1, 0, vec![sheet], None)
        .expect("send initial workbook");
    worker
        .submit_cell(CellUpdate {
            revision: 2,
            active_sheet: 0,
            sheet: 0,
            cell: CellRef::parse("A1").unwrap(),
            raw: Some("9".to_string()),
        })
        .expect("send pending edit");
    drop(worker);

    let (_restarted_worker, startup) =
        WorkbookWorker::start_at(recovery_path, "loom.sheets/1").expect("reopen recovery");
    let payload = startup
        .restored_payload
        .expect("shutdown edit was journaled");
    let workbook = crate::restore_workbook_from_snapshot(&payload).expect("recover workbook");
    assert_eq!(
        workbook.sheets[0].raw(CellRef::parse("A1").unwrap()),
        Some("9")
    );
    let values = evaluate_workbook(&workbook.sheets);
    assert_eq!(
        values[0].get(&CellRef::parse("B1").unwrap()),
        Some(&Value::Number(10.0))
    );
}

#[test]
fn a_replacement_records_its_file_so_a_restart_restores_the_draft_under_it() {
    let temporary = ScratchDirectory::new();
    let source = temporary.path().join("saved.loomtable");
    let (worker, _) =
        WorkbookWorker::start_at(temporary.path(), "loom.sheets/1").expect("start worker");
    let mut sheet = Sheet::new("Data");
    sheet.set_str("A1", "10");
    worker
        .submit_replacement(1, 0, vec![sheet], Some(source.clone()))
        .expect("queue the saved workbook");
    worker.wait_for_result(1).expect("saved workbook result");
    worker
        .submit_cell(CellUpdate {
            revision: 2,
            active_sheet: 0,
            sheet: 0,
            cell: CellRef::parse("A1").unwrap(),
            raw: Some("42".to_string()),
        })
        .expect("queue the unsaved edit");
    worker.wait_for_result(2).expect("edit result");
    drop(worker);

    let (_, startup) =
        WorkbookWorker::start_at(temporary.path(), "loom.sheets/1").expect("restart worker");
    assert_eq!(startup.restored_source, Some(source));
    let recovered = crate::restore_workbook_from_snapshot(
        startup
            .restored_payload
            .as_deref()
            .expect("the unsaved draft is stored"),
    )
    .expect("restore the draft");
    assert_eq!(
        recovered.sheets[0].raw(CellRef::parse("A1").unwrap()),
        Some("42")
    );
}

/// Issue #129: edits accepted while a long calculation runs must be durable
/// before that calculation can lose them. The test gate stands in for the
/// long evaluation: the worker cannot dequeue anything while it is held, so
/// an edit journaled only by the worker would not be on disk yet.
#[test]
fn edit_submitted_while_calculation_runs_is_journaled_before_dequeue() {
    let temporary = ScratchDirectory::new();
    let (worker, startup) =
        WorkbookWorker::start_at(temporary.path(), "loom.sheets/1").expect("start worker");
    assert!(startup.recovery_error.is_none());
    let mut sheet = Sheet::new("Data");
    sheet.set_str("A1", "1");
    worker
        .initialize_workbook(1, 0, vec![sheet])
        .expect("initialize workbook");
    worker.wait_for_result(1).expect("initial result");

    let (entered, release) = worker.enqueue_test_gate();
    entered
        .recv_timeout(Duration::from_secs(5))
        .expect("worker held at gate");

    // Accepted (Ok) while the worker is busy, exactly as typed cells are
    // shown during a long calculation.
    worker
        .submit_cell(CellUpdate {
            revision: 2,
            active_sheet: 0,
            sheet: 0,
            cell: CellRef::parse("B1").unwrap(),
            raw: Some("while-calculating".to_string()),
        })
        .expect("submit text edit during gate");
    worker
        .submit_cell(CellUpdate {
            revision: 3,
            active_sheet: 0,
            sheet: 0,
            cell: CellRef::parse("C1").unwrap(),
            raw: Some("=REPT(\"x\",100)".to_string()),
        })
        .expect("submit formula edit during gate");
    worker
        .submit_cell(CellUpdate {
            revision: 4,
            active_sheet: 0,
            sheet: 0,
            cell: CellRef::parse("C2").unwrap(),
            raw: Some("=C1&C1".to_string()),
        })
        .expect("submit dependent edit during gate");

    // The worker has not dequeued any of these, yet the journal must already
    // carry them: a crash/OOM now cannot lose what the grid accepted.
    let journaled =
        loom_production::RecoveryJournal::open(versioned_recovery_path(&temporary.path()))
            .expect("open recovery journal for inspection")
            .recover()
            .expect("read recovery journal")
            .operations
            .iter()
            .map(|record| String::from_utf8_lossy(&record.payload).into_owned())
            .collect::<Vec<_>>()
            .join("\n");
    assert!(
        journaled.contains("while-calculating"),
        "submit-time journal must contain the text edit before dequeue: {journaled}"
    );
    assert!(
        journaled.contains("REPT"),
        "submit-time journal must contain the formula edit before dequeue: {journaled}"
    );
    assert!(
        journaled.contains("C1&C1"),
        "submit-time journal must contain the dependent edit before dequeue: {journaled}"
    );

    release.send(()).expect("release worker gate");
    let applied = worker.wait_for_result(4).expect("queued edits result");
    assert!(applied.recovery_error.is_none());
    drop(worker);

    // Crash-style reopen: recovery replays checkpoint + journal.
    let (_, startup) =
        WorkbookWorker::start_at(temporary.path(), "loom.sheets/1").expect("restart worker");
    let recovered = crate::restore_workbook_from_snapshot(
        startup
            .restored_payload
            .as_deref()
            .expect("restored payload after restart"),
    )
    .expect("restore restarted workbook");
    assert_eq!(
        recovered.sheets[0].raw(CellRef::parse("B1").unwrap()),
        Some("while-calculating")
    );
    assert_eq!(
        recovered.sheets[0].raw(CellRef::parse("C1").unwrap()),
        Some("=REPT(\"x\",100)")
    );
    assert_eq!(
        recovered.sheets[0].raw(CellRef::parse("C2").unwrap()),
        Some("=C1&C1")
    );
}
