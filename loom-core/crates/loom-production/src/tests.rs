
use super::*;

#[test]
fn recovery_directory_lock_contention_and_release() {
    use fs2::FileExt;
    use std::sync::mpsc;
    use std::thread;

    let temporary = tempfile::tempdir().expect("temporary recovery directory");
    let lock = lock_recovery_directory(temporary.path()).expect("acquire recovery lock");
    let check_handle = OpenOptions::new()
        .read(true)
        .write(true)
        .open(temporary.path().join(CHECKPOINT_LOCK_FILE))
        .expect("open shared lock file");
    assert!(
        check_handle.try_lock_exclusive().is_err(),
        "the public lock must use the journal checkpoint lock"
    );

    let path = temporary.path().to_path_buf();
    let (acquired_tx, acquired_rx) = mpsc::channel();
    let waiter = thread::spawn(move || {
        let _lock = lock_recovery_directory(path).expect("wait for recovery lock");
        acquired_tx.send(()).expect("report lock acquisition");
    });
    assert!(
        acquired_rx
            .recv_timeout(Duration::from_millis(100))
            .is_err(),
        "second handle must wait while the first lock is held"
    );
    drop(lock);
    acquired_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("second handle acquires after release");
    waiter.join().expect("lock waiter thread");
}

#[test]
fn recovery_journal_opens_under_an_existing_directory_lock() {
    let temporary = tempfile::tempdir().expect("temporary recovery directory");
    let lock = lock_recovery_directory(temporary.path()).expect("acquire recovery lock");

    let mut journal = RecoveryJournal::open_with_recovery_lock(&lock)
        .expect("open journal without reacquiring the held lock");
    assert_eq!(journal.directory(), temporary.path());

    drop(lock);
    journal
        .append("after-open", "after lock release", vec![1])
        .expect("normal journal operations acquire their own lock");
}

#[test]
fn atomic_write_replaces_existing_destination() {
    let temporary = tempfile::tempdir().expect("tempdir");
    let path = temporary.path().join(JOURNAL_FILE);
    fs::write(&path, b"old journal").expect("old journal");

    atomic_write(&path, b"new journal").expect("atomic replacement");

    assert_eq!(fs::read(path).expect("read replacement"), b"new journal");
}

#[test]
fn failed_atomic_write_preserves_existing_destination() {
    let temporary = tempfile::tempdir().expect("tempdir");
    let path = temporary.path().join(JOURNAL_FILE);
    fs::write(&path, b"old journal").expect("old journal");

    let result = atomic_write_with(&path, |file| {
        file.write_all(b"partial new journal")?;
        Err(io::Error::other("injected staging failure"))
    });

    assert!(result.is_err(), "injected failure must be returned");
    assert_eq!(fs::read(path).expect("read old journal"), b"old journal");
}

#[test]
fn failed_atomic_publish_preserves_existing_directory() {
    let temporary = tempfile::tempdir().expect("tempdir");
    let path = temporary.path().join(JOURNAL_FILE);
    fs::create_dir(&path).expect("destination directory");
    let sentinel = path.join("keep.txt");
    fs::write(&sentinel, b"keep me").expect("sentinel");

    assert!(atomic_write(&path, b"replacement file").is_err());
    assert_eq!(fs::read(sentinel).expect("read sentinel"), b"keep me");
}

#[test]
fn failed_compaction_staging_preserves_existing_records() {
    let temporary = tempfile::tempdir().expect("tempdir");
    let mut journal = RecoveryJournal::open(temporary.path()).expect("journal");
    journal
        .append("one", "Edit", b"first".to_vec())
        .expect("append");
    journal
        .append("two", "Edit", b"second".to_vec())
        .expect("append");

    let result = compact_journal_with(temporary.path(), 1, |path, bytes| {
        atomic_write_with(path, |file| {
            file.write_all(bytes)?;
            Err(io::Error::other("injected compaction staging failure"))
        })
    });

    assert!(result.is_err(), "injected failure must be returned");
    let records = journal.records().expect("read original journal");
    assert_eq!(records.len(), 2);
    assert_eq!(records[0].payload, b"first");
    assert_eq!(records[1].payload, b"second");
}

#[test]
fn failed_torn_tail_repair_preserves_verified_prefix() {
    let temporary = tempfile::tempdir().expect("tempdir");
    let mut journal = RecoveryJournal::open(temporary.path()).expect("journal");
    journal
        .append("one", "Edit", b"first".to_vec())
        .expect("append");
    journal
        .append("two", "Edit", b"second".to_vec())
        .expect("append");
    let path = temporary.path().join(JOURNAL_FILE);
    let mut file = OpenOptions::new()
        .append(true)
        .open(&path)
        .expect("open journal");
    file.write_all(b"{\"sequence\": 3,")
        .expect("write torn tail");
    file.sync_data().expect("sync torn tail");
    drop(file);

    let original_bytes = fs::read(&path).expect("read journal before repair");
    let read = read_records_at(&path, true).expect("read verified prefix");
    assert!(read.skipped_tail);
    assert_eq!(read.records.len(), 2);

    let result = repair_journal_with(temporary.path(), &read.records, |target, bytes| {
        atomic_write_with(target, |file| {
            file.write_all(bytes)?;
            Err(io::Error::other("injected repair staging failure"))
        })
    });

    assert!(result.is_err(), "injected failure must be returned");
    assert_eq!(
        fs::read(&path).expect("read original journal"),
        original_bytes
    );
    let still_verified = read_records_at(&path, true).expect("read original prefix");
    assert!(still_verified.skipped_tail);
    assert_eq!(still_verified.records.len(), 2);

    repair_journal(temporary.path(), &read.records).expect("repair on retry");
    assert_eq!(journal.records().expect("read repaired journal").len(), 2);
}

#[test]
fn append_from_stale_handle_uses_the_latest_disk_sequence() {
    let temporary = tempfile::tempdir().expect("tempdir");
    let mut first_handle = RecoveryJournal::open(temporary.path()).expect("first handle");
    let mut stale_handle = RecoveryJournal::open(temporary.path()).expect("stale handle");

    let first = first_handle
        .append("one", "Edit", b"first".to_vec())
        .expect("first append");
    let second = stale_handle
        .append("two", "Edit", b"second".to_vec())
        .expect("append through stale handle");

    assert_eq!(first.sequence, 1);
    assert_eq!(second.sequence, 2);
    let records = stale_handle.records().expect("records");
    assert_eq!(records.len(), 2);
    assert_eq!(records[0].payload, b"first");
    assert_eq!(records[1].payload, b"second");
}

#[test]
fn checkpoint_cannot_claim_unwritten_journal_operations() {
    let temporary = tempfile::tempdir().expect("tempdir");
    let journal = RecoveryJournal::open(temporary.path()).expect("journal");

    let result = journal.checkpoint(1, "loom.test/1", b"not saved");

    assert!(result.is_err(), "checkpoint must not skip a journal record");
    assert!(journal
        .recover()
        .expect("recover no checkpoint")
        .checkpoint
        .is_none());
}

#[test]
fn compaction_cannot_remove_records_newer_than_checkpoint() {
    let temporary = tempfile::tempdir().expect("tempdir");
    let mut journal = RecoveryJournal::open(temporary.path()).expect("journal");
    journal
        .append("one", "Edit", b"saved".to_vec())
        .expect("append saved operation");
    journal
        .append("two", "Edit", b"unsaved".to_vec())
        .expect("append unsaved operation");
    journal
        .checkpoint(1, "loom.test/1", b"saved")
        .expect("checkpoint saved operation");

    let result = journal.compact(2);

    assert!(result.is_err(), "uncheckpointed data must not be compacted");
    let state = journal.recover().expect("recover preserved operation");
    assert_eq!(state.checkpoint.as_deref(), Some(b"saved".as_slice()));
    assert_eq!(state.operations.len(), 1);
    assert_eq!(state.operations[0].payload, b"unsaved");
}

#[test]
fn concurrent_checkpoints_publish_distinct_generations_in_sequence_order() {
    use std::sync::Barrier;
    use std::thread;

    let temporary = tempfile::tempdir().expect("tempdir");
    let mut journal = RecoveryJournal::open(temporary.path()).expect("journal");
    journal
        .append("one", "Edit", b"older".to_vec())
        .expect("append older operation");
    journal
        .append("two", "Edit", b"newer".to_vec())
        .expect("append newer operation");
    let journal = Arc::new(journal);
    let barrier = Arc::new(Barrier::new(3));
    let older_journal = Arc::clone(&journal);
    let older_barrier = Arc::clone(&barrier);
    let older = thread::spawn(move || {
        older_barrier.wait();
        older_journal.checkpoint(1, "loom.test/1", b"older")
    });
    let newer_journal = Arc::clone(&journal);
    let newer_barrier = Arc::clone(&barrier);
    let newer = thread::spawn(move || {
        newer_barrier.wait();
        newer_journal.checkpoint(2, "loom.test/1", b"newer")
    });
    barrier.wait();

    let older_result = older.join().expect("older checkpoint thread");
    let newer_result = newer.join().expect("newer checkpoint thread");
    assert!(newer_result.is_ok(), "newer checkpoint must publish");
    if let Err(error) = older_result {
        assert!(
            matches!(error, ProductionError::Integrity(_)),
            "stale checkpoint must be rejected as an integrity error"
        );
    }

    let state = journal.recover().expect("recover newest checkpoint");
    assert_eq!(state.checkpoint.as_deref(), Some(b"newer".as_slice()));
    assert_eq!(
        state.checkpoint_metadata.expect("metadata").last_sequence,
        2
    );
}

#[test]
fn recovery_holds_write_lock_across_checkpoint_and_journal_reads() {
    use fs2::FileExt;

    let temporary = tempfile::tempdir().expect("tempdir");
    let mut journal = RecoveryJournal::open(temporary.path()).expect("journal");
    journal
        .append("one", "Edit", b"saved".to_vec())
        .expect("append saved operation");
    journal
        .checkpoint(1, "loom.test/1", b"saved")
        .expect("checkpoint");
    journal
        .append("two", "Edit", b"newer operation".to_vec())
        .expect("append newer operation");

    let state = journal
        .recover_with_checkpoint_hook(|| {
            let second_lock = OpenOptions::new()
                .read(true)
                .write(true)
                .open(temporary.path().join(CHECKPOINT_LOCK_FILE))
                .expect("open second lock handle");
            assert!(
                second_lock.try_lock_exclusive().is_err(),
                "writers must remain blocked until both recovery reads finish"
            );
        })
        .expect("recover consistent state");

    assert_eq!(state.checkpoint.as_deref(), Some(b"saved".as_slice()));
    assert_eq!(state.operations.len(), 1);
    assert_eq!(state.operations[0].payload, b"newer operation");
}

#[test]
fn valid_json_without_final_newline_is_dropped_as_uncommitted_tail() {
    let temporary = tempfile::tempdir().expect("tempdir");
    let mut journal = RecoveryJournal::open(temporary.path()).expect("journal");
    journal
        .append("one", "Edit", b"committed".to_vec())
        .expect("append committed operation");
    journal
        .append("two", "Edit", b"interrupted".to_vec())
        .expect("append interrupted operation");
    let path = temporary.path().join(JOURNAL_FILE);
    let mut bytes = fs::read(&path).expect("read journal");
    assert_eq!(bytes.pop(), Some(b'\n'));
    fs::write(&path, bytes).expect("simulate crash before delimiter");

    let mut reopened = RecoveryJournal::open(temporary.path()).expect("repair interrupted tail");
    let records = reopened.records().expect("read repaired journal");
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].payload, b"committed");

    let next = reopened
        .append("three", "Edit", b"next committed".to_vec())
        .expect("append after repair");
    assert_eq!(next.sequence, 2);
    assert_eq!(reopened.records().expect("read final journal").len(), 2);
}

#[test]
fn journal_recovers_after_checkpoint_and_rejects_tampering() {
    let temporary = tempfile::tempdir().expect("tempdir");
    let mut journal = RecoveryJournal::open(temporary.path()).expect("journal");
    journal
        .append("one", "Insert", b"first".to_vec())
        .expect("append");
    journal
        .append("two", "Adjust", b"second".to_vec())
        .expect("append");
    journal
        .checkpoint(1, "loom.test/1", b"checkpoint")
        .expect("checkpoint");
    let state = journal.recover().expect("recover");
    assert_eq!(state.checkpoint.as_deref(), Some(b"checkpoint".as_slice()));
    assert_eq!(state.operations.len(), 1);
    assert_eq!(state.operations[0].operation_id, "two");

    let journal_path = temporary.path().join(JOURNAL_FILE);
    let mut bytes = fs::read(&journal_path).expect("read journal");
    let position = bytes
        .iter()
        .position(|byte| *byte == b's')
        .expect("payload byte");
    bytes[position] = b'x';
    fs::write(journal_path, bytes).expect("tamper");
    assert!(RecoveryJournal::open(temporary.path()).is_err());
}

#[test]
fn checkpoint_generation_failure_preserves_previous_checkpoint_and_journal() {
    let temporary = tempfile::tempdir().expect("tempdir");
    let mut journal = RecoveryJournal::open(temporary.path()).expect("journal");
    journal
        .append("one", "Edit", b"old contents".to_vec())
        .expect("append");
    journal
        .checkpoint(1, "loom.test/1", b"old contents")
        .expect("checkpoint");
    journal
        .append("two", "Edit", b"latest contents".to_vec())
        .expect("append");

    // This is the legacy metadata-temp location. Publishing the new
    // pointer must fail before it can replace the old pointer.
    let blocker = temporary.path().join(format!(
        ".{CHECKPOINT_META_FILE}.{}.tmp",
        std::process::id()
    ));
    fs::create_dir(&blocker).expect("block metadata temp");
    assert!(journal
        .checkpoint(2, "loom.test/1", b"latest contents")
        .is_err());
    fs::remove_dir(&blocker).expect("remove metadata blocker");
    drop(journal);

    let reopened = RecoveryJournal::open(temporary.path()).expect("reopen");
    let state = reopened.recover().expect("recover previous generation");
    assert_eq!(
        state.checkpoint.as_deref(),
        Some(b"old contents".as_slice())
    );
    assert_eq!(state.operations.len(), 1);
    assert_eq!(state.operations[0].payload, b"latest contents");
}

#[test]
fn journal_sequence_starts_after_checkpoint_sequence() {
    let temporary = tempfile::tempdir().expect("tempdir");
    {
        let mut journal = RecoveryJournal::open(temporary.path()).expect("journal");
        journal
            .append("one", "Edit", b"saved".to_vec())
            .expect("append");
        journal
            .checkpoint(1, "loom.test/1", b"saved")
            .expect("checkpoint");
    }
    let mut reopened = RecoveryJournal::open(temporary.path()).expect("reopen");
    let record = reopened
        .append("two", "Edit", b"unsaved".to_vec())
        .expect("append after checkpoint");
    assert_eq!(record.sequence, 2);
    assert_eq!(reopened.recover().expect("recover").operations.len(), 1);
}

#[test]
fn journal_sequence_overflow_is_reported() {
    let temporary = tempfile::tempdir().expect("tempdir");
    let metadata = CheckpointMetadata {
        last_sequence: u64::MAX,
        sha256: sha256_hex(b"checkpoint"),
        timestamp_ms: unix_time_ms(),
        schema: "loom.test/1".into(),
    };
    fs::write(
        temporary.path().join(CHECKPOINT_META_FILE),
        serde_json::to_vec(&metadata).expect("metadata"),
    )
    .expect("write metadata");
    fs::write(temporary.path().join(CHECKPOINT_FILE), b"checkpoint").expect("write checkpoint");
    let error = RecoveryJournal::open(temporary.path()).expect_err("overflow must fail");
    assert!(format!("{error}").contains("exhausted"));
}

#[test]
fn crash_during_append_leaves_torn_tail_that_recovers_and_self_heals() {
    let temporary = tempfile::tempdir().expect("tempdir");
    {
        let mut journal = RecoveryJournal::open(temporary.path()).expect("journal");
        for sequence in 1..=3 {
            journal
                .append("op", "Edit", format!("payload-{sequence}").into_bytes())
                .expect("append");
        }
        // Simulate a crash interrupting a fourth append: a torn line that
        // was never synced to disk.
        let journal_path = temporary.path().join(JOURNAL_FILE);
        let mut file = OpenOptions::new()
            .append(true)
            .open(&journal_path)
            .expect("open journal");
        file.write_all(b"{\"sequence\": 4,").expect("torn write");
        file.sync_data().expect("sync torn tail");
    }
    // New process: open must tolerate the torn tail and repair the file.
    let mut journal = RecoveryJournal::open(temporary.path()).expect("reopen after crash");
    assert_eq!(journal.records().expect("records").len(), 3);
    let state = journal.recover().expect("recover");
    assert_eq!(state.operations.len(), 3);
    assert_eq!(state.operations[2].payload.as_slice(), b"payload-3");
    // Appending after repair writes a clean record 4.
    journal
        .append("op", "Edit", b"payload-4".to_vec())
        .expect("append after repair");
    let journal_path = temporary.path().join(JOURNAL_FILE);
    let final_lines = fs::read_to_string(journal_path).expect("read repaired journal");
    assert_eq!(final_lines.lines().count(), 4);
    assert!(journal.records().expect("records").len() == 4);
    let reopened = RecoveryJournal::open(temporary.path()).expect("final reopen");
    assert_eq!(
        reopened.records().expect("records")[3].payload.as_slice(),
        b"payload-4"
    );
}

#[test]
fn corrupt_checkpoint_fails_bounded_without_panicking() {
    let temporary = tempfile::tempdir().expect("tempdir");
    let mut journal = RecoveryJournal::open(temporary.path()).expect("journal");
    journal
        .append("one", "Edit", b"first".to_vec())
        .expect("append");
    journal
        .checkpoint(1, "loom.test/1", b"checkpoint")
        .expect("checkpoint");

    // Corrupt the active commit pointer on every platform. On Windows,
    // new checkpoints live behind uniquely named commit files; the legacy
    // checkpoint.json file is not the authoritative pointer there.
    #[cfg(windows)]
    let pointer_path = {
        let pointer = read_latest_commit_pointer(temporary.path())
            .expect("read published pointer")
            .expect("published checkpoint");
        temporary.path().join(format!(
            "{CHECKPOINT_COMMIT_PREFIX}{}{CHECKPOINT_COMMIT_SUFFIX}",
            pointer.generation
        ))
    };
    #[cfg(not(windows))]
    let pointer_path = temporary.path().join(CHECKPOINT_META_FILE);

    let valid_pointer = fs::read(&pointer_path).expect("read active pointer");
    let pointer: CheckpointPointer =
        serde_json::from_slice(&valid_pointer).expect("decode active pointer");

    // Garbage commit-pointer JSON must be a bounded error, never a panic.
    fs::write(&pointer_path, b"{\"not\": \"json\"\"").expect("corrupt pointer");
    let outcome = journal.recover();
    let error = match &outcome {
        Err(error) => format!("{error}"),
        Ok(_) => panic!("corrupt checkpoint pointer must not recover"),
    };
    assert!(
        error.contains("checkpoint") || error.to_lowercase().contains("json"),
        "error should describe the damaged checkpoint: {error}"
    );

    // Restore the commit pointer, then corrupt the referenced payload.
    fs::write(&pointer_path, valid_pointer).expect("restore pointer");
    fs::write(
        checkpoint_generation_payload_path(temporary.path(), pointer.generation),
        b"garbage",
    )
    .expect("torn payload");
    let outcome = journal.recover();
    assert!(
        matches!(outcome, Err(ProductionError::Integrity(_))),
        "torn checkpoint payload must be a bounded integrity error"
    );
}

#[test]
fn locale_fallback_and_arguments_are_deterministic() {
    let mut catalog = LocaleCatalog::new("en");
    catalog
        .load_json("en", r#"{"save":"Save {name}","open":"Open"}"#)
        .expect("English");
    catalog
        .load_json("fr", r#"{"open":"Ouvrir"}"#)
        .expect("French");
    assert_eq!(catalog.resolve("fr-CA", "open"), Some("Ouvrir"));
    assert_eq!(catalog.resolve("fr-CA", "save"), Some("Save {name}"));
    let arguments = BTreeMap::from([("name".into(), "Project".into())]);
    assert_eq!(
        catalog.format("fr-CA", "save", &arguments).as_deref(),
        Some("Save Project")
    );
}

#[test]
fn profiler_computes_percentiles() {
    let recorder = TraceRecorder::default();
    for milliseconds in 1..=100 {
        recorder
            .record("preview", Duration::from_millis(milliseconds))
            .expect("record");
    }
    let summary = recorder.summary("preview").expect("summary").expect("data");
    assert_eq!(summary.count, 100);
    assert_eq!(summary.p50, Duration::from_millis(51));
    assert_eq!(summary.p95, Duration::from_millis(96));
    assert_eq!(summary.p99, Duration::from_millis(100));
}

#[test]
fn accessibility_audit_reports_actionable_rules() {
    let node = AccessibilityNode {
        id: "save".into(),
        role: "button".into(),
        label: "".into(),
        description: String::new(),
        width: 18.0,
        height: 18.0,
        foreground_luminance: 0.4,
        background_luminance: 0.5,
        keyboard_focusable: false,
    };
    let rules: BTreeSet<String> = audit_accessibility(&[node])
        .into_iter()
        .map(|finding| finding.rule)
        .collect();
    assert!(rules.contains("label.required"));
    assert!(rules.contains("target.minimum"));
    assert!(rules.contains("keyboard.reachable"));
    assert!(rules.contains("contrast.normal-text"));
}

#[test]
fn release_matrix_requires_all_primary_platforms() {
    let errors = validate_release_matrix(&[InstallerTarget {
        operating_system: OperatingSystem::Linux,
        architecture: Architecture::X86_64,
        package_kind: "appimage".into(),
        signing_required: false,
        updates_supported: true,
    }]);
    assert_eq!(errors.len(), 2);
}
