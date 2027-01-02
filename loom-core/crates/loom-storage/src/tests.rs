use super::*;

fn temp_dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("loom-test-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

#[test]
fn atomic_write_roundtrip_and_no_tmp_leak() {
    let dir = temp_dir("atomic");
    let p = dir.join("doc.loomdoc");
    atomic_write(&p, b"hello").unwrap();
    assert_eq!(read_file(&p).unwrap(), b"hello");
    atomic_write(&p, b"world").unwrap();
    assert_eq!(read_file(&p).unwrap(), b"world");

    let left: Vec<_> = fs::read_dir(&dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().contains("tmp"))
        .collect();
    assert!(left.is_empty());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn atomic_write_accepts_a_near_limit_destination_name() {
    // 236 letters + ".pdf" is a legal 240-byte component; a staging
    // name derived from it would exceed the 255-byte limit.
    let dir = temp_dir("long-name");
    let p = dir.join(format!("{}.pdf", "a".repeat(236)));
    atomic_write(&p, b"payload").unwrap();
    assert_eq!(read_file(&p).unwrap(), b"payload");
    atomic_write(&p, b"again").unwrap();
    assert_eq!(read_file(&p).unwrap(), b"again");
    let _ = fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn symlink_destination_is_preserved_and_target_updated() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let dir = temp_dir("symlink-preserved");
    let real_dir = dir.join("real");
    fs::create_dir_all(&real_dir).unwrap();
    let target = real_dir.join("report.md");
    fs::write(&target, b"old").unwrap();
    fs::set_permissions(&target, fs::Permissions::from_mode(0o640)).unwrap();
    let link = dir.join("link.md");
    std::os::unix::fs::symlink("real/report.md", &link).unwrap();

    atomic_write(&link, b"new").unwrap();

    assert!(
        fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink(),
        "the symlink itself must survive"
    );
    assert_eq!(read_file(&target).unwrap(), b"new");
    assert_eq!(read_file(&link).unwrap(), b"new");
    assert_eq!(
        fs::metadata(&target).unwrap().mode() & 0o7777,
        0o640,
        "the target's mode must be preserved through the symlink"
    );
    let _ = fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn symlink_chain_and_relative_links_across_directories_resolve() {
    let dir = temp_dir("symlink-chain");
    let real_dir = dir.join("real").join("deep");
    fs::create_dir_all(&real_dir).unwrap();
    let target = real_dir.join("doc.txt");
    fs::write(&target, b"old").unwrap();
    let link_dir = dir.join("links");
    fs::create_dir_all(&link_dir).unwrap();
    // link-a (in links/) -> ../real/deep/doc.txt; link-b (in dir/) -> links/link-a.
    std::os::unix::fs::symlink("../real/deep/doc.txt", link_dir.join("link-a.txt")).unwrap();
    std::os::unix::fs::symlink("links/link-a.txt", dir.join("link-b.txt")).unwrap();

    atomic_write(&dir.join("link-b.txt"), b"new").unwrap();

    assert!(fs::symlink_metadata(dir.join("link-b.txt"))
        .unwrap()
        .file_type()
        .is_symlink());
    assert!(fs::symlink_metadata(link_dir.join("link-a.txt"))
        .unwrap()
        .file_type()
        .is_symlink());
    assert_eq!(read_file(&target).unwrap(), b"new");
    let _ = fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn dangling_symlink_creates_target_and_missing_parents() {
    let dir = temp_dir("symlink-dangling");
    let link = dir.join("link.md");
    std::os::unix::fs::symlink("missing/sub/target.md", &link).unwrap();

    atomic_write(&link, b"created").unwrap();

    assert!(fs::symlink_metadata(&link)
        .unwrap()
        .file_type()
        .is_symlink());
    let target = dir.join("missing").join("sub").join("target.md");
    assert_eq!(read_file(&target).unwrap(), b"created");
    assert_eq!(read_file(&link).unwrap(), b"created");
    let _ = fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn symlink_loop_is_refused_without_touching_links() {
    let dir = temp_dir("symlink-loop");
    let a = dir.join("a.txt");
    let b = dir.join("b.txt");
    std::os::unix::fs::symlink("b.txt", &a).unwrap();
    std::os::unix::fs::symlink("a.txt", &b).unwrap();

    let error = atomic_write(&a, b"new").unwrap_err();
    assert!(matches!(error, StorageError::UnsafePath(_)), "{error}");
    assert!(fs::symlink_metadata(&a).unwrap().file_type().is_symlink());
    assert!(fs::symlink_metadata(&b).unwrap().file_type().is_symlink());
    let _ = fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn existing_file_mode_is_preserved_after_overwrite() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let dir = temp_dir("mode-preserved");
    let path = dir.join("private.md");
    fs::write(&path, b"secret").unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();

    atomic_write(&path, b"still-secret").unwrap();

    assert_eq!(fs::metadata(&path).unwrap().mode() & 0o7777, 0o600);
    assert_eq!(read_file(&path).unwrap(), b"still-secret");

    // Special bits are part of the preserved mode: setuid + sticky + 0640.
    let special = dir.join("special.md");
    fs::write(&special, b"data").unwrap();
    fs::set_permissions(&special, fs::Permissions::from_mode(0o5640)).unwrap();
    atomic_write(&special, b"data2").unwrap();
    assert_eq!(fs::metadata(&special).unwrap().mode() & 0o7777, 0o5640);
    let _ = fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn readonly_destination_is_refused_and_left_intact() {
    use std::os::unix::fs::PermissionsExt;
    let dir = temp_dir("readonly-refused");
    let path = dir.join("locked.md");
    fs::write(&path, b"original").unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o444)).unwrap();

    let error = atomic_write(&path, b"overwrite").unwrap_err();
    assert!(matches!(error, StorageError::Io(_)), "{error}");
    assert_eq!(read_file(&path).unwrap(), b"original");
    let _ = fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn hardlinked_destination_keeps_one_inode_for_all_names() {
    use std::os::unix::fs::MetadataExt;
    let dir = temp_dir("hardlink-preserved");
    let a = dir.join("a.txt");
    let b = dir.join("b.txt");
    fs::write(&a, b"old").unwrap();
    fs::hard_link(&a, &b).unwrap();
    let ino_before = fs::metadata(&a).unwrap().ino();

    atomic_write(&a, b"new-content").unwrap();

    assert_eq!(read_file(&a).unwrap(), b"new-content");
    assert_eq!(
        read_file(&b).unwrap(),
        b"new-content",
        "the other hard link must see the new content"
    );
    assert_eq!(fs::metadata(&a).unwrap().ino(), ino_before);
    assert_eq!(fs::metadata(&b).unwrap().ino(), ino_before);
    assert_eq!(fs::metadata(&a).unwrap().nlink(), 2);
    let _ = fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn hardlinked_target_written_through_symlink_stays_linked() {
    use std::os::unix::fs::MetadataExt;
    let dir = temp_dir("hardlink-through-symlink");
    let target = dir.join("real.txt");
    let other = dir.join("other.txt");
    fs::write(&target, b"old").unwrap();
    fs::hard_link(&target, &other).unwrap();
    let ino_before = fs::metadata(&target).unwrap().ino();
    let link = dir.join("link.txt");
    std::os::unix::fs::symlink("real.txt", &link).unwrap();

    atomic_write(&link, b"via-link").unwrap();

    assert!(fs::symlink_metadata(&link)
        .unwrap()
        .file_type()
        .is_symlink());
    assert_eq!(read_file(&target).unwrap(), b"via-link");
    assert_eq!(read_file(&other).unwrap(), b"via-link");
    assert_eq!(fs::metadata(&target).unwrap().ino(), ino_before);
    assert_eq!(fs::metadata(&other).unwrap().ino(), ino_before);
    let _ = fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn non_regular_destinations_are_refused_not_replaced() {
    let dir = temp_dir("non-regular-refused");
    let subdir = dir.join("a-directory");
    fs::create_dir_all(&subdir).unwrap();
    fs::write(subdir.join("keep.txt"), b"keep").unwrap();

    let error = atomic_write(&subdir, b"new").unwrap_err();
    assert!(matches!(error, StorageError::UnsafePath(_)), "{error}");
    assert!(subdir.is_dir());
    assert_eq!(read_file(&subdir.join("keep.txt")).unwrap(), b"keep");

    // A symlink to a directory resolves to the directory and is refused too.
    let link = dir.join("dir-link");
    std::os::unix::fs::symlink("a-directory", &link).unwrap();
    let error = atomic_write(&link, b"new").unwrap_err();
    assert!(matches!(error, StorageError::UnsafePath(_)), "{error}");
    assert!(fs::symlink_metadata(&link)
        .unwrap()
        .file_type()
        .is_symlink());
    assert!(subdir.is_dir());
    let _ = fs::remove_dir_all(&dir);

    // Device entries must never be renamed over, even by this test.
    let dev_null = Path::new("/dev/null");
    if dev_null.exists() {
        let error = atomic_write(dev_null, b"new").unwrap_err();
        assert!(matches!(error, StorageError::UnsafePath(_)), "{error}");
        assert!(!fs::symlink_metadata(dev_null).unwrap().is_file());
    }
}

#[cfg(unix)]
#[test]
fn fifo_destination_is_refused_not_replaced() {
    let dir = temp_dir("fifo-refused");
    let fifo = dir.join("pipe");
    let status = std::process::Command::new("mkfifo")
        .arg(&fifo)
        .status()
        .expect("run mkfifo");
    assert!(status.success(), "mkfifo failed");
    // Do not open the FIFO (that would block); symlink_metadata suffices.
    let mode = {
        use std::os::unix::fs::MetadataExt;
        fs::symlink_metadata(&fifo).unwrap().mode()
    };
    assert_eq!(mode & 0o170000, 0o010000, "fixture must be a FIFO");

    let error = atomic_write(&fifo, b"new").unwrap_err();
    assert!(matches!(error, StorageError::UnsafePath(_)), "{error}");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn prior_valid_destination_survives_interrupted_write() {
    let dir = temp_dir("failpoint");
    let path = dir.join("important.loomdoc");
    atomic_write(&path, b"original-good-data").unwrap();

    for fp in [
        FailPoint::BeforeTempCreate,
        FailPoint::DuringWrite,
        FailPoint::BeforeSync,
        FailPoint::BeforeRename,
    ] {
        set_fail_point(Some(fp));
        let res = atomic_write(&path, b"corrupted-overwrite");
        assert!(res.is_err(), "failpoint {:?} should cause error", fp);
        // Prior valid file must be completely intact
        assert_eq!(read_file(&path).unwrap(), b"original-good-data");
    }

    set_fail_point(None);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn interrupted_write_removes_tmp_and_preserves_destination() {
    let dir = temp_dir("tmp-cleanup");
    let path = dir.join("important.loomdoc");
    atomic_write(&path, b"original-good-data").unwrap();

    for fp in [
        FailPoint::BeforeTempCreate,
        FailPoint::DuringWrite,
        FailPoint::BeforeSync,
        FailPoint::BeforeRename,
    ] {
        set_fail_point(Some(fp));
        let res = atomic_write(&path, b"corrupted-overwrite");
        set_fail_point(None);
        assert!(res.is_err(), "failpoint {:?} should cause error", fp);
        // Prior valid file must be completely intact.
        assert_eq!(read_file(&path).unwrap(), b"original-good-data");
        // The interrupted attempt must not leave its temporary sibling.
        let leftovers: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .filter_map(|entry| entry.ok())
            .filter(|entry| entry.file_name().to_string_lossy().contains("loom-tmp"))
            .collect();
        assert!(
            leftovers.is_empty(),
            "failpoint {:?} left temp files behind: {:?}",
            fp,
            leftovers.iter().map(|e| e.file_name()).collect::<Vec<_>>()
        );
    }

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn journal_reads_legacy_records_authenticates_headers_and_heals_a_torn_trailer() {
    let dir = std::env::temp_dir().join(format!("loom-journal-v2-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("journal.bin");
    // A legacy record: magic, seq, op, payload, sha256(payload).
    let mut legacy = b"LOOM".to_vec();
    legacy.extend_from_slice(&1u64.to_le_bytes());
    legacy.extend_from_slice(&1u32.to_le_bytes());
    legacy.push(b'a');
    legacy.extend_from_slice(&1u32.to_le_bytes());
    legacy.push(b'x');
    legacy.extend_from_slice(&sha256(b"x"));
    fs::write(&path, &legacy).unwrap();
    let mut journal = RecoveryJournal::open(&path).unwrap();
    journal.append("b", b"y".to_vec()).unwrap();
    journal.append("c", b"z".to_vec()).unwrap();
    assert_eq!(RecoveryJournal::open(&path).unwrap().len(), 3);

    // Tampering with an interior operation name is corruption.
    let good = fs::read(&path).unwrap();
    let mut tampered = good.clone();
    tampered[legacy.len() + 16] = b'q';
    fs::write(&path, &tampered).unwrap();
    assert!(RecoveryJournal::open(&path).is_err());

    // A damaged final trailer is a torn append: the tail is dropped.
    let mut torn = good;
    *torn.last_mut().unwrap() ^= 0xff;
    fs::write(&path, &torn).unwrap();
    assert_eq!(RecoveryJournal::open(&path).unwrap().len(), 2);
    let kept = fs::read(dir.join(format!(
        "{}.rejected",
        path.file_name().unwrap().to_str().unwrap()
    )))
    .unwrap();
    assert!(torn.ends_with(&kept) && !kept.is_empty());
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn journal_append_reopen_and_checksum() {
    let dir = temp_dir("journal");
    let p = dir.join("recovery.journal");
    {
        let mut j = RecoveryJournal::open(&p).unwrap();
        j.append("edit.bold", vec![1, 2, 3]).unwrap();
        j.append("edit.italic", vec![4]).unwrap();
    }
    let j2 = RecoveryJournal::open(&p).unwrap();
    assert_eq!(j2.len(), 2);
    assert_eq!(j2.entries()[0].op, "edit.bold");
    assert_eq!(j2.entries()[0].payload, vec![1, 2, 3]);
    assert_eq!(j2.entries()[1].seq, 2);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn failed_journal_write_does_not_consume_sequence() {
    let dir = temp_dir("journal-failed-write");
    let p = dir.join("recovery.journal");
    let mut journal = RecoveryJournal::open(&p).unwrap();

    set_fail_point(Some(FailPoint::JournalBeforeWrite));
    assert!(journal.append("edit", vec![1, 2, 3]).is_err());
    set_fail_point(None);

    let entry = journal.append("edit", vec![4, 5, 6]).unwrap();
    assert_eq!(entry.seq, 1);
    let reopened = RecoveryJournal::open(&p).unwrap();
    assert_eq!(reopened.entries()[0].seq, 1);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn failed_journal_open_does_not_consume_sequence() {
    let dir = temp_dir("journal-failed-open");
    let p = dir.join("recovery.journal");
    let mut journal = RecoveryJournal::open(&p).unwrap();
    fs::create_dir(&p).unwrap();

    let error = journal.append("edit", vec![1, 2, 3]).unwrap_err();
    assert!(matches!(error, StorageError::Io(_)));
    fs::remove_dir(&p).unwrap();

    let entry = journal.append("edit", vec![4, 5, 6]).unwrap();
    assert_eq!(entry.seq, 1);
    let reopened = RecoveryJournal::open(&p).unwrap();
    assert_eq!(reopened.entries()[0].seq, 1);
    assert_eq!(reopened.entries()[0].payload, vec![4, 5, 6]);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn partial_journal_write_is_truncated_before_retry() {
    let dir = temp_dir("journal-partial-write");
    let p = dir.join("recovery.journal");
    let mut journal = RecoveryJournal::open(&p).unwrap();

    set_fail_point(Some(FailPoint::JournalPartialWrite));
    let error = journal.append("edit", vec![1, 2, 3]).unwrap_err();
    assert_eq!(error, StorageError::InjectedFailure("JournalPartialWrite"));
    set_fail_point(None);

    let entry = journal.append("edit", vec![4, 5, 6]).unwrap();
    assert_eq!(entry.seq, 1);
    let reopened = RecoveryJournal::open(&p).unwrap();
    assert_eq!(reopened.entries()[0].payload, vec![4, 5, 6]);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn failed_journal_sync_is_truncated_before_retry() {
    let dir = temp_dir("journal-failed-sync");
    let p = dir.join("recovery.journal");
    let mut journal = RecoveryJournal::open(&p).unwrap();

    set_fail_point(Some(FailPoint::JournalBeforeSync));
    let error = journal.append("edit", vec![1, 2, 3]).unwrap_err();
    assert_eq!(error, StorageError::InjectedFailure("JournalBeforeSync"));
    set_fail_point(None);

    let entry = journal.append("edit", vec![4, 5, 6]).unwrap();
    assert_eq!(entry.seq, 1);
    let reopened = RecoveryJournal::open(&p).unwrap();
    assert_eq!(reopened.entries()[0].payload, vec![4, 5, 6]);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn rollback_failures_block_the_handle_and_reopen_recovers_next_sequence() {
    for (fail_point, suffix, rollback_error) in [
        (
            FailPoint::JournalPartialWriteRollbackTruncate,
            "truncate",
            "injected failure at: JournalRollbackTruncate",
        ),
        (
            FailPoint::JournalPartialWriteRollbackSync,
            "sync",
            "injected failure at: JournalRollbackSync",
        ),
    ] {
        let dir = temp_dir(&format!("journal-rollback-{suffix}"));
        let p = dir.join("recovery.journal");
        let mut journal = RecoveryJournal::open(&p).unwrap();
        assert_eq!(journal.append("seed", vec![1]).unwrap().seq, 1);

        set_fail_point(Some(fail_point));
        let append_error = journal.append("failed", vec![2, 3, 4]).unwrap_err();
        set_fail_point(None);
        assert!(matches!(&append_error, StorageError::Io(_)));
        let diagnostic = append_error.to_string();
        assert!(
            diagnostic.contains("injected failure at: JournalPartialWrite"),
            "{diagnostic}"
        );
        assert!(diagnostic.contains(rollback_error), "{diagnostic}");

        let failed_tail_len = fs::metadata(&p).unwrap().len();
        let blocked_error = journal.append("same-handle-retry", vec![5]).unwrap_err();
        assert!(matches!(blocked_error, StorageError::Corruption(_)));
        assert_eq!(fs::metadata(&p).unwrap().len(), failed_tail_len);
        drop(journal);

        let mut reopened = RecoveryJournal::open(&p).unwrap();
        assert_eq!(reopened.len(), 1);
        assert_eq!(reopened.entries()[0].seq, 1);
        assert_eq!(reopened.entries()[0].op, "seed");
        assert_eq!(reopened.append("recovered", vec![6]).unwrap().seq, 2);

        let final_reopen = RecoveryJournal::open(&p).unwrap();
        assert_eq!(final_reopen.len(), 2);
        assert_eq!(final_reopen.entries()[1].seq, 2);
        assert_eq!(final_reopen.entries()[1].op, "recovered");
        let _ = fs::remove_dir_all(&dir);
    }
}

#[test]
fn journal_open_reports_write_readiness_when_torn_tail_cannot_be_preserved() {
    let dir = temp_dir("torn-tail-unpreserved");
    let p = dir.join("recovery.journal");
    {
        let mut j = RecoveryJournal::open(&p).unwrap();
        j.append("op.1", vec![10]).unwrap();
        j.append("op.2", vec![20]).unwrap();
        assert!(j.is_write_ready());
        assert_eq!(j.write_blocked_reason(), None);
    }
    let mut torn = fs::read(&p).unwrap();
    torn.extend_from_slice(b"LOOM\x03\x00\x00\x00\x00\x00\x00\x00partial");
    fs::write(&p, &torn).unwrap();
    // A directory where the sidecar belongs makes the rejected bytes unpreservable.
    let mut sidecar = p.as_os_str().to_owned();
    sidecar.push(".rejected");
    fs::create_dir(std::path::PathBuf::from(sidecar)).unwrap();

    let mut j = RecoveryJournal::open(&p).expect("open keeps the readable prefix");
    assert_eq!(j.len(), 2);
    assert_eq!(j.entries()[1].op, "op.2");
    assert!(
        !j.is_write_ready(),
        "an unhealed tail must not look writable"
    );
    let reason = j
        .write_blocked_reason()
        .expect("blocked reason is reported");
    assert!(reason.contains("could not be preserved"), "{reason}");
    assert!(j.append("op.3", vec![30]).is_err());
    assert_eq!(
        fs::read(&p).unwrap(),
        torn,
        "the unhealed file must be left as it was"
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn journal_torn_tail_self_heals() {
    let dir = temp_dir("torn-tail");
    let p = dir.join("recovery.journal");
    {
        let mut j = RecoveryJournal::open(&p).unwrap();
        j.append("op.1", vec![10, 20]).unwrap();
        j.append("op.2", vec![30, 40]).unwrap();
    }

    // Simulate crash during append: append half a record to the end of the file
    let mut file = OpenOptions::new().append(true).open(&p).unwrap();
    file.write_all(b"LOOM\x03\x00\x00\x00\x00\x00\x00\x00partial")
        .unwrap();
    drop(file);

    // Open should heal torn tail, keeping the two verified records
    let mut j2 = RecoveryJournal::open(&p).unwrap();
    assert_eq!(j2.len(), 2);
    assert_eq!(j2.entries()[0].op, "op.1");
    assert_eq!(j2.entries()[1].op, "op.2");

    // Appending a new record works cleanly with next sequence number 3
    j2.append("op.3", vec![50]).unwrap();
    assert_eq!(j2.entries()[2].seq, 3);

    let _ = fs::remove_dir_all(&dir);
}

#[cfg(unix)]
fn rejected_sidecar_path(journal: &Path) -> PathBuf {
    let mut name = journal.as_os_str().to_owned();
    name.push(".rejected");
    PathBuf::from(name)
}

#[cfg(unix)]
fn append_raw(path: &Path, bytes: &[u8]) {
    let mut file = OpenOptions::new().append(true).open(path).unwrap();
    file.write_all(bytes).unwrap();
}

/// A truncated record header followed by `tag`, numbered as the next record.
#[cfg(unix)]
fn torn_tail(seq: u8, tag: &[u8]) -> Vec<u8> {
    let mut bytes = b"LOOM".to_vec();
    bytes.push(seq);
    bytes.extend_from_slice(&[0; 7]);
    bytes.extend_from_slice(tag);
    bytes
}

#[cfg(unix)]
#[test]
fn journal_rejected_sidecar_is_private_and_keeps_earlier_bytes() {
    use std::os::unix::fs::PermissionsExt;
    let dir = temp_dir("rejected-private");
    let p = dir.join("recovery.journal");
    {
        let mut j = RecoveryJournal::open(&p).unwrap();
        j.append("op.1", vec![10]).unwrap();
    }
    // An earlier sidecar with a permissive mode must be tightened, and its
    // earlier bytes must survive the next repair.
    let sidecar = rejected_sidecar_path(&p);
    fs::write(&sidecar, b"EARLIER").unwrap();
    fs::set_permissions(&sidecar, fs::Permissions::from_mode(0o644)).unwrap();

    append_raw(&p, &torn_tail(2, b"first"));
    assert_eq!(RecoveryJournal::open(&p).unwrap().len(), 1);
    assert_eq!(
        fs::metadata(&sidecar).unwrap().permissions().mode() & 0o777,
        0o600
    );

    append_raw(&p, &torn_tail(2, b"second"));
    assert_eq!(RecoveryJournal::open(&p).unwrap().len(), 1);
    let kept = fs::read(&sidecar).unwrap();
    assert!(kept.starts_with(b"EARLIER"), "earlier bytes were lost");
    assert!(kept.ends_with(b"second"), "later tail was not appended");
    fs::remove_dir_all(&dir).unwrap();
}

#[cfg(unix)]
#[test]
fn journal_rejected_sidecar_symlink_is_not_followed_and_entries_stay_readable() {
    let dir = temp_dir("rejected-symlink");
    let p = dir.join("recovery.journal");
    {
        let mut j = RecoveryJournal::open(&p).unwrap();
        j.append("op.1", vec![10]).unwrap();
        j.append("op.2", vec![20]).unwrap();
    }
    let victim = dir.join("victim.txt");
    fs::write(&victim, b"KEEP").unwrap();
    std::os::unix::fs::symlink(&victim, rejected_sidecar_path(&p)).unwrap();
    append_raw(&p, &torn_tail(3, b"partial"));
    let journal_before = fs::read(&p).unwrap();

    // The verified prefix stays readable; the journal is not rewritten
    // because its rejected bytes cannot be preserved.
    let mut j = RecoveryJournal::open(&p).unwrap();
    assert_eq!(j.len(), 2);
    assert_eq!(fs::read(&victim).unwrap(), b"KEEP", "symlink was followed");
    assert_eq!(fs::read(&p).unwrap(), journal_before);
    // Appending after an unrecovered tail would corrupt the journal, so it is refused.
    assert!(j.append("op.3", vec![30]).is_err());
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn journal_interior_corruption_fails_loudly() {
    let dir = temp_dir("corrupt-interior");
    let p = dir.join("recovery.journal");
    {
        let mut j = RecoveryJournal::open(&p).unwrap();
        j.append("op.1", vec![10, 20]).unwrap();
        j.append("op.2", vec![30, 40]).unwrap();
        j.append("op.3", vec![50, 60]).unwrap();
    }

    // Corrupt a byte in the interior record payload
    let mut data = fs::read(&p).unwrap();
    data[25] ^= 0xff; // Flip bits in interior record
    fs::write(&p, data).unwrap();

    let result = RecoveryJournal::open(&p);
    assert!(matches!(result, Err(StorageError::Corruption(_))));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn journal_clear() {
    let dir = temp_dir("journal-clear");
    let p = dir.join("recovery.journal");
    let mut j = RecoveryJournal::open(&p).unwrap();
    j.append("a", vec![]).unwrap();
    assert_eq!(j.len(), 1);
    j.clear().unwrap();
    assert!(j.is_empty());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn autosave_recency_pruning() {
    let dir = temp_dir("autosave-prune");
    let mut a = Autosave::in_dir(&dir).unwrap();
    for i in 0..5 {
        a.save_snapshot(&format!("doc-{i}"), &[i]).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(5));
    }

    a.prune_keep(2).unwrap();
    let remaining = fs::read_dir(&dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| {
            e.path()
                .extension()
                .map(|s| s == "autosave")
                .unwrap_or(false)
        })
        .count();
    assert_eq!(remaining, 2);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn safe_path_validation() {
    assert!(is_safe_storage_path(Path::new("doc/contents.x")));
    assert!(!is_safe_storage_path(Path::new("../secret.x")));
    assert!(is_absolute_path(Path::new("/etc/passwd")));
    assert!(!is_absolute_path(Path::new("relative")));
}

#[cfg(unix)]
#[test]
fn staging_directory_is_private_and_payload_gets_the_create_mode() {
    use std::os::unix::fs::MetadataExt;
    let dir = temp_dir("stage-private");
    let stage = create_stage(&dir).unwrap();
    let stage_dir = stage.dir.clone().unwrap();
    assert_eq!(fs::metadata(&stage_dir).unwrap().mode() & 0o777, 0o700);
    drop(create_payload(&stage.payload).unwrap());
    let reference = dir.join("reference");
    drop(
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&reference)
            .unwrap(),
    );
    assert_eq!(
        fs::metadata(&stage.payload).unwrap().mode() & 0o7777,
        fs::metadata(&reference).unwrap().mode() & 0o7777
    );
    stage.discard();
    assert!(!stage_dir.exists());
    let _ = fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn staging_directory_keeps_the_parents_set_group_id_bit() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let dir = temp_dir("stage-setgid");
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o2775)).unwrap();
    let stage = create_stage(&dir).unwrap();
    let mode = fs::metadata(stage.dir.as_ref().unwrap()).unwrap().mode();
    assert_eq!(mode & 0o2000, 0o2000, "set-group-ID lost: {mode:o}");
    assert_eq!(mode & 0o077, 0, "group/other access: {mode:o}");
    stage.discard();
    let _ = fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn leftover_reserved_names_never_block_a_later_write() {
    // A crash can leave staging entries behind, and a later process with
    // the same pid reaches the same names. Those entries must neither
    // fail the write nor be touched.
    use std::os::unix::fs::symlink;
    let dir = temp_dir("leftover-names");
    let outside = temp_dir("leftover-outside");
    let pid = std::process::id();
    let next = TMP_COUNTER.load(Ordering::Relaxed);
    for count in next..next + 32 {
        let stage = dir.join(format!(".loom-tmp-{pid}-{count}"));
        if count % 2 == 0 {
            fs::create_dir(&stage).unwrap();
            fs::write(stage.join("left-over"), b"keep").unwrap();
        } else {
            symlink(&outside, &stage).unwrap();
        }
    }
    let target = dir.join("new.loomdoc");
    atomic_write(&target, b"payload").unwrap();
    assert_eq!(fs::read(&target).unwrap(), b"payload");
    assert!(
        fs::read_dir(&outside).unwrap().next().is_none(),
        "a symlink target must stay untouched"
    );
    for count in next..next + 32 {
        let stage = dir.join(format!(".loom-tmp-{pid}-{count}"));
        if count % 2 == 0 {
            assert_eq!(fs::read(stage.join("left-over")).unwrap(), b"keep");
        } else {
            assert!(fs::symlink_metadata(&stage)
                .unwrap()
                .file_type()
                .is_symlink());
        }
    }
    let _ = fs::remove_dir_all(&dir);
    let _ = fs::remove_dir_all(&outside);
}

#[cfg(unix)]
#[test]
fn new_target_keeps_the_umask_default_mode() {
    use std::os::unix::fs::MetadataExt;
    let dir = temp_dir("new-umask");
    // An ordinary create in the same directory is the reference mode.
    let reference = dir.join("reference");
    drop(
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&reference)
            .unwrap(),
    );
    let expected = fs::metadata(&reference).unwrap().mode() & 0o7777;
    let target = dir.join("new.loomdoc");
    atomic_write(&target, b"payload").unwrap();
    assert_eq!(fs::metadata(&target).unwrap().mode() & 0o7777, expected);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn guarded_write_refuses_the_file_it_is_about_to_replace_and_leaves_it_alone() {
    let dir = temp_dir("guarded-refuse");
    let p = dir.join("book.xlsx");
    fs::write(&p, b"sealed-by-someone-else").unwrap();

    let mut seen = Vec::new();
    let result = atomic_write_guarded(&p, b"plain", |current| {
        seen.push(current.map(<[u8]>::to_vec));
        Err("destination is protected".to_string())
    });
    assert!(result.is_err(), "a refusing guard must stop the write");
    assert_eq!(
        seen,
        vec![Some(b"sealed-by-someone-else".to_vec())],
        "the guard sees the bytes of the file being replaced"
    );
    assert_eq!(read_file(&p).unwrap(), b"sealed-by-someone-else");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn guarded_write_sees_no_destination_for_a_new_file() {
    let dir = temp_dir("guarded-new");
    let p = dir.join("new.csv");
    let mut seen = Vec::new();
    atomic_write_guarded(&p, b"a,b", |current| {
        seen.push(current.is_none());
        Ok(())
    })
    .unwrap();
    assert_eq!(seen, vec![true]);
    assert_eq!(read_file(&p).unwrap(), b"a,b");
    let _ = fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn guarded_write_does_not_block_on_a_named_pipe_at_the_destination() {
    let dir = temp_dir("guarded-fifo");
    let p = dir.join("pipe.xlsx");
    let made = std::process::Command::new("mkfifo")
        .arg(&p)
        .status()
        .unwrap();
    assert!(made.success());
    let result = atomic_write_guarded(&p, b"data", |_| Ok(()));
    assert!(
        result.is_err(),
        "a named pipe is not replaced by a workbook"
    );
    let _ = fs::remove_file(&p);
    let _ = fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn hardlinked_write_is_refused_when_the_approved_file_is_not_the_written_one() {
    let dir = temp_dir("hardlink-approved-identity");
    let dest = dir.join("dest.txt");
    let alias = dir.join("alias.txt");
    let other = dir.join("other.txt");
    fs::write(&dest, b"original").unwrap();
    fs::hard_link(&dest, &alias).unwrap();
    fs::write(&other, b"approved").unwrap();

    // Before the check the name points at another inode whose bytes the guard
    // approves; inside the guard the original inode is put back under the name.
    let (swap_in, dest_for_hook) = (other.clone(), dest.clone());
    set_before_hard_link_check(Box::new(move || {
        fs::rename(&swap_in, &dest_for_hook).unwrap();
    }));
    let mut approved = false;
    let (alias_for_guard, dest_for_guard) = (alias.clone(), dest.clone());
    let result = atomic_write_guarded_file(&dest, b"new-content", |file| {
        assert!(file.is_some(), "the guard receives the approved handle");
        approved = true;
        fs::rename(&alias_for_guard, &dest_for_guard).unwrap();
        Ok(())
    });

    assert!(approved, "the guard must have run");
    assert!(
        result.is_err(),
        "the write must not land in the original inode the guard never approved"
    );
    assert_eq!(
        read_file(&dest).unwrap(),
        b"original",
        "the original bytes must survive a refused write"
    );
    let _ = fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn guarded_in_place_write_refuses_an_absence_the_guard_approved() {
    let dir = temp_dir("hardlink-absent-approval");
    let dest = dir.join("dest.txt");
    let alias = dir.join("alias.txt");
    fs::write(&dest, b"original").unwrap();
    fs::hard_link(&dest, &alias).unwrap();

    // The name is gone when the guard looks. The guard approves that absence
    // and puts the original inode back under the name before the write.
    let dest_for_hook = dest.clone();
    set_before_hard_link_check(Box::new(move || {
        fs::remove_file(&dest_for_hook).unwrap();
    }));
    let (alias_for_guard, dest_for_guard) = (alias.clone(), dest.clone());
    let mut saw_absence = false;
    let result = atomic_write_guarded_file(&dest, b"new-content", |file| {
        if file.is_none() {
            saw_absence = true;
            fs::rename(&alias_for_guard, &dest_for_guard).unwrap();
        }
        Ok(())
    });

    assert!(saw_absence, "the guard must have seen the absence");
    assert!(
        result.is_err(),
        "an in-place write must not follow a guard that approved an absent destination"
    );
    assert_eq!(read_file(&dest).unwrap(), b"original");
    let _ = fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn guarded_write_refuses_a_fifo_swapped_in_before_the_guard_opens() {
    let dir = temp_dir("guarded-fifo-swap");
    let dest = dir.join("dest.xlsx");
    let alias = dir.join("alias.xlsx");
    let fifo = dir.join("pipe.xlsx");
    fs::write(&dest, b"original").unwrap();
    fs::hard_link(&dest, &alias).unwrap();
    assert!(std::process::Command::new("mkfifo")
        .arg(&fifo)
        .status()
        .unwrap()
        .success());

    // The FIFO appears after the hard-link inspection, so the guard's open
    // reaches it. The open must not block, and the write must be refused.
    let (swap_in, dest_for_hook) = (fifo.clone(), dest.clone());
    set_before_hard_link_check(Box::new(move || {
        fs::rename(&swap_in, &dest_for_hook).unwrap();
    }));
    let result = atomic_write_guarded_file(&dest, b"new-content", |_| Ok(()));

    assert!(
        result.is_err(),
        "a FIFO swapped in before the guard must be refused"
    );
    assert_eq!(
        fs::symlink_metadata(&alias).unwrap().len(),
        8,
        "the original inode must keep its bytes"
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn bare_relative_destination_and_journal_resolve_in_current_directory() {
    // A bare file name has an empty parent. Staging, the directory sync and the
    // journal's parent creation must accept it instead of failing.
    let name = format!("loom-audit-196-bare-{}", std::process::id());
    let path = PathBuf::from(&name);
    let _ = fs::remove_file(&path);
    atomic_write(&path, b"bare").expect("atomic_write to a bare relative name");
    assert_eq!(read_file(&path).unwrap(), b"bare");
    fs::remove_file(&path).unwrap();

    let journal_name = format!("loom-audit-196-journal-{}", std::process::id());
    let journal_path = PathBuf::from(&journal_name);
    let _ = fs::remove_file(&journal_path);
    let mut journal = RecoveryJournal::open(&journal_path).expect("open bare journal");
    journal
        .append("op", b"payload".to_vec())
        .expect("append to a bare journal path");
    assert_eq!(RecoveryJournal::open(&journal_path).unwrap().len(), 1);
    fs::remove_file(&journal_path).unwrap();
}
