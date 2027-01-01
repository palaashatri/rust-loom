//! Retirements that fail, or stop, must never strand a kept draft where startup
//! and later retirements do not look.

use super::*;

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("loom-retirement-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create test directory");
    dir
}

/// A kept draft of `source`, written the way startup keeps a displaced draft.
fn keep_draft_of(root: &Path, source: &Path, body: &[u8]) -> Vec<u8> {
    let payload = encode(Some(source), "doc-1", body);
    keep(root, &payload).expect("keep the draft");
    payload
}

#[test]
fn a_restore_creates_a_missing_quarantine_instead_of_losing_the_backup() {
    let dir = scratch("missing-quarantine");
    // Nothing is kept yet, so the quarantine directory does not exist.
    let root = dir.join("org.loom.writer-quarantine");
    let mut set_aside = SetAside::new(&root);
    set_aside
        .add_backup(b"newest state of the open document")
        .expect("set the backup aside");

    set_aside
        .restore()
        .expect("the backup returns to a new quarantine");

    let kept = try_kept_entries(&root).expect("list the quarantine");
    assert_eq!(kept.len(), 1, "the backup is offered again");
    assert_eq!(
        read_kept(&kept[0]).expect("read kept backup"),
        Some(b"newest state of the open document".to_vec())
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_retirement_refuses_when_a_kept_draft_cannot_be_inspected() {
    let dir = scratch("uninspectable");
    let root = dir.join("org.loom.writer-quarantine");
    let protected = dir.join("secret.docx");
    keep_draft_of(&root, &protected, b"unsaved work");
    // A directory where the store keeps its lock file makes the draft unopenable.
    let entry = kept_entries(&root).remove(0);
    std::fs::remove_file(entry.join(".checkpoint.lock")).expect("the store's lock file");
    std::fs::create_dir(entry.join(".checkpoint.lock")).expect("obstruct the draft");

    let refused =
        crate::recovery::begin_retirement_in(&root, Some(&protected), Some("doc-1"), None);
    assert!(
        refused.is_err(),
        "a retirement must not succeed without inspecting every kept draft"
    );
    assert!(entry.is_dir(), "the uninspectable draft is left in place");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn an_interrupted_retirement_is_returned_to_the_quarantine_before_the_next_one() {
    let dir = scratch("interrupted");
    let root = dir.join("org.loom.writer-quarantine");
    let protected = dir.join("secret.docx");
    let other = dir.join("other.docx");
    let payload = keep_draft_of(&root, &protected, b"unsaved work");

    // A retirement that stopped after moving the draft aside, before discarding it.
    let interrupted = set_aside_kept_of(&root, Some(&protected), Some("doc-1")).expect("set aside");
    drop(interrupted);
    assert!(
        try_kept_entries(&root).expect("list").is_empty(),
        "the draft has left the quarantine"
    );

    // The next retirement, for another document, first returns the draft.
    let retirement = crate::recovery::begin_retirement_in(&root, Some(&other), Some("doc-1"), None)
        .expect("a later retirement starts");
    drop(retirement);

    let kept = try_kept_entries(&root).expect("list the quarantine");
    assert_eq!(kept.len(), 1, "the interrupted draft is offered again");
    assert_eq!(
        read_kept(&kept[0]).expect("read kept draft"),
        Some(payload),
        "the draft's bytes are unchanged"
    );
    let _ = std::fs::remove_dir_all(dir);
}

/// Waits until `path` exists, for a child process to reach a known point.
fn wait_for(path: &Path) {
    for _ in 0..3000 {
        if path.exists() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!("{} never appeared", path.display());
}

#[test]
fn a_retirement_lock_excludes_another_process() {
    const TEST_NAME: &str =
        "recovery_draft::recovery_retirement_tests::a_retirement_lock_excludes_another_process";
    const ROOT: &str = "LOOM_RETIREMENT_LOCK_TEST_ROOT";
    if let Some(root) = std::env::var_os(ROOT) {
        // The child holds the retirement lock until the parent releases it.
        let root = PathBuf::from(root);
        let _lock = lock_retirements(&root.join("org.loom.writer-quarantine")).expect("child lock");
        std::fs::write(root.join("held"), b"").expect("held marker");
        wait_for(&root.join("release"));
        std::process::exit(0);
    }

    let dir = scratch("cross-process");
    let mut child = std::process::Command::new(std::env::current_exe().expect("test executable"))
        .args(["--exact", TEST_NAME])
        .env(ROOT, &dir)
        .spawn()
        .expect("spawn the lock holder");
    wait_for(&dir.join("held"));

    let lock_path = retirement_lock_path(&dir.join("org.loom.writer-quarantine"));
    let contender = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&lock_path)
        .expect("open the lock file");
    assert!(
        matches!(contender.try_lock(), Err(std::fs::TryLockError::WouldBlock)),
        "another process must not retire or sweep while a retirement holds the lock"
    );

    std::fs::write(dir.join("release"), b"").expect("release");
    assert!(child.wait().expect("holder exits").success());
    assert!(
        contender.try_lock().is_ok(),
        "the lock is free once its holder exits"
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn an_interrupted_backup_of_the_newest_edits_is_offered_again() {
    let dir = scratch("interrupted-backup");
    let root = dir.join("org.loom.writer-quarantine");
    let other = dir.join("other.docx");
    // The backup of the open document was set aside, and the change stopped before
    // it was decided.
    let mut set_aside = SetAside::new(&root);
    set_aside
        .add_backup(b"newest edits")
        .expect("set the backup aside");
    drop(set_aside);

    // The next retirement hands it back before it does anything else.
    let retirement = crate::recovery::begin_retirement_in(&root, Some(&other), Some("doc-1"), None)
        .expect("a later retirement starts");
    drop(retirement);

    let kept = try_kept_entries(&root).expect("list the quarantine");
    assert_eq!(kept.len(), 1, "the interrupted backup is offered again");
    assert_eq!(
        read_kept(&kept[0]).expect("read kept backup"),
        Some(b"newest edits".to_vec())
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_retirement_lock_wait_is_bounded() {
    let dir = scratch("bounded-lock");
    let root = dir.join("org.loom.writer-quarantine");
    let held = lock_retirements(&root).expect("hold the lock");
    let (sender, receiver) = std::sync::mpsc::channel();
    let waiting = root.clone();
    std::thread::spawn(move || {
        let outcome = lock_retirements_within(&waiting, std::time::Duration::from_millis(200));
        let _ = sender.send(outcome.map(|_| ()));
    });
    let outcome = receiver
        .recv_timeout(std::time::Duration::from_secs(10))
        .expect("a held lock must be refused after a bounded wait, not waited for forever");
    assert!(outcome.is_err(), "the held lock is refused");
    drop(held);
    let _ = std::fs::remove_dir_all(dir);
}

/// The kept drafts' payloads, newest first, as startup would read them.
fn kept_payloads(root: &Path) -> Vec<Vec<u8>> {
    kept_entries(root)
        .iter()
        .filter_map(|entry| read_kept(entry).ok().flatten())
        .collect()
}

#[test]
fn a_refused_retirement_returns_each_draft_in_its_order_and_contents() {
    let dir = scratch("refused-order");
    let root = dir.join("org.loom.writer-quarantine");
    let source = dir.join("letter.docx");
    let older = keep_draft_of(&root, &source, b"older kept version");
    let newer = keep_draft_of(&root, &source, b"newer kept version");
    let newest = encode(Some(&source), "doc-1", b"newest state of the open document");
    let mut set_aside = set_aside_kept_of(&root, Some(&source), Some("doc-1")).expect("set aside");
    set_aside.add_backup(&newest).expect("backup");
    let error = set_aside
        .commit(|| Err("the live slot refused".to_string()), || {})
        .expect_err("the refused clear refuses the change");
    assert!(error.contains("refused"), "{error}");

    // Newest first: the backup of the newest state is what startup restores.
    assert_eq!(kept_payloads(&root), vec![newest, newer, older]);
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn a_crash_before_the_commit_point_hands_the_drafts_back() {
    let dir = scratch("crash-before-commit");
    let root = dir.join("org.loom.writer-quarantine");
    let source = dir.join("letter.docx");
    let kept = keep_draft_of(&root, &source, b"kept version");
    let set_aside = set_aside_kept_of(&root, Some(&source), Some("doc-1")).expect("set aside");
    // The process stops here: nothing is committed and nothing is handed back.
    drop(set_aside);
    assert!(kept_payloads(&root).is_empty(), "the draft is set aside");

    let lock = lock_retirements(&root).expect("lock");
    recover_interrupted(&root, &lock).expect("startup");
    drop(lock);
    assert_eq!(kept_payloads(&root), vec![kept]);
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn a_crash_after_the_commit_point_is_completed_by_the_next_startup() {
    let dir = scratch("crash-after-commit");
    let root = dir.join("org.loom.writer-quarantine");
    let source = dir.join("letter.docx");
    keep_draft_of(&root, &source, b"kept version");
    let set_aside = set_aside_kept_of(&root, Some(&source), Some("doc-1")).expect("set aside");
    drop(set_aside);
    // The commit point is the rename to the committed name; the process stops after it.
    std::fs::rename(aside_root(&root), committed_root(&root)).expect("commit point");

    let lock = lock_retirements(&root).expect("lock");
    recover_interrupted(&root, &lock).expect("startup");
    drop(lock);
    assert!(
        kept_payloads(&root).is_empty(),
        "a committed draft is not restored"
    );
    assert!(
        !committed_root(&root).exists(),
        "the committed folder is deleted"
    );
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn a_committed_retirement_applies_the_change_and_deletes_its_drafts() {
    let dir = scratch("committed");
    let root = dir.join("org.loom.writer-quarantine");
    let source = dir.join("letter.docx");
    keep_draft_of(&root, &source, b"kept version");
    let set_aside = set_aside_kept_of(&root, Some(&source), Some("doc-1")).expect("set aside");
    let mut applied = false;
    set_aside
        .commit(|| Ok(()), || applied = true)
        .expect("commit");
    assert!(applied, "the change is applied");
    assert!(kept_payloads(&root).is_empty());
    assert!(!aside_root(&root).exists() && !committed_root(&root).exists());
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn only_the_busy_refusal_itself_is_a_busy_refusal() {
    let busy = super::retirement_busy_message(Path::new("q.lock"));
    assert!(super::is_retirement_busy(&busy));
    let embedded = format!("could not inspect {busy}");
    assert!(!super::is_retirement_busy(&embedded), "{embedded}");
}

#[test]
fn a_checkpoint_from_another_window_is_refused_once_the_document_is_protected() {
    let dir = scratch("protected-elsewhere");
    let root = dir.join("org.loom.writer-quarantine");
    let document = dir.join("letter.docx");
    // This window protects the document. Its retirement records the protection in the store.
    crate::recovery::begin_retirement_in(&root, Some(&document), Some("doc-1"), None)
        .expect("begin the protection")
        .marking_protection(Some(&document), true)
        .commit(|| {})
        .expect("protect");

    // A second window still has the document open unprotected. Its checkpoint would
    // write the plaintext draft back into the shared store, so it is refused.
    let payload = encode(Some(&document), "doc-1", b"plaintext edits");
    assert!(
        checkpoint_guard(&root, &payload).is_err(),
        "a checkpoint of a protected document must be refused in every window"
    );
    // Other documents keep their recovery.
    let other = encode(Some(&dir.join("other.docx")), "doc-1", b"other edits");
    assert!(checkpoint_guard(&root, &other).is_ok());

    // Removing the protection lifts the refusal.
    crate::recovery::begin_retirement_in(&root, Some(&document), Some("doc-1"), None)
        .expect("begin the removal")
        .marking_protection(Some(&document), false)
        .commit(|| {})
        .expect("unprotect");
    assert!(checkpoint_guard(&root, &payload).is_ok());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn an_unprotected_save_over_a_marked_path_clears_the_mark_and_a_protected_save_keeps_it() {
    let dir = scratch("save-clears-mark");
    let root = dir.join("org.loom.writer-quarantine");
    let path = dir.join("letter.docx");
    crate::recovery::begin_retirement_in(&root, Some(&path), Some("doc-1"), None)
        .expect("begin the protection")
        .marking_protection(Some(&path), true)
        .commit(|| {})
        .expect("protect");
    // A new unprotected document is saved to the same path afterwards.
    let payload = encode(Some(&path), "doc-1", b"new unprotected document");

    // A protected save keeps the mark: another window still must not checkpoint in the clear.
    record_save_in(&root, &path, true).expect("protected save");
    assert!(
        checkpoint_guard(&root, &payload).is_err(),
        "a protected save must keep the mark"
    );

    // An unprotected save clears it, so the document can checkpoint normally.
    record_save_in(&root, &path, false).expect("unprotected save");
    assert!(
        checkpoint_guard(&root, &payload).is_ok(),
        "an unprotected save over a marked path must clear the stale mark"
    );
    let _ = std::fs::remove_dir_all(dir);
}

/// A kept draft of `source` held by the document `identity`.
fn keep_draft_held_by(root: &Path, source: &Path, identity: &str, body: &[u8]) -> Vec<u8> {
    let payload = encode(Some(source), identity, body);
    keep(root, &payload).expect("keep the draft");
    payload
}

/// Bytes a build before draft identities wrote for a kept draft of `source`.
fn older_build_draft_of(source: &Path, body: &[u8]) -> Vec<u8> {
    let path = source.to_str().expect("a UTF-8 test path");
    let mut payload = b"LOOM-WRITER-DRAFT/1\n".to_vec();
    payload.extend_from_slice(format!("{}\n", path.len()).as_bytes());
    payload.extend_from_slice(path.as_bytes());
    payload.extend_from_slice(body);
    payload
}

#[test]
fn a_protection_change_keeps_the_kept_draft_of_another_document_at_the_same_path() {
    let dir = scratch("other-document-same-path");
    let root = dir.join("org.loom.writer-quarantine");
    let path = dir.join("report.loomdoc");
    // Document A was displaced from this path; its unsaved copy exists nowhere else.
    let only_copy = keep_draft_held_by(&root, &path, "doc-1", b"document A's only unsaved copy");

    // Document B, a different document now open at the same path, is protected.
    let retirement = crate::recovery::begin_retirement_in(&root, Some(&path), Some("doc-2"), None)
        .expect("begin the retirement");
    retirement.commit(|| {}).expect("commit the protection");

    let kept = try_kept_entries(&root).expect("list the quarantine");
    assert_eq!(
        kept.len(),
        1,
        "document A's draft must not be retired with document B"
    );
    assert_eq!(
        read_kept(&kept[0]).expect("read kept draft"),
        Some(only_copy)
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_protection_change_retires_the_kept_drafts_of_the_same_document() {
    let dir = scratch("same-document");
    let root = dir.join("org.loom.writer-quarantine");
    let path = dir.join("report.loomdoc");
    keep_draft_held_by(&root, &path, "doc-1", b"kept edits of this document");

    let retirement = crate::recovery::begin_retirement_in(&root, Some(&path), Some("doc-1"), None)
        .expect("begin the retirement");
    retirement.commit(|| {}).expect("commit the protection");

    assert!(
        try_kept_entries(&root)
            .expect("list the quarantine")
            .is_empty(),
        "the document's own kept draft is retired"
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_kept_draft_from_an_older_build_is_kept_by_a_protection_change() {
    let dir = scratch("older-build-draft");
    let root = dir.join("org.loom.writer-quarantine");
    let path = dir.join("report.loomdoc");
    // A draft with no document identity cannot be matched to any document, so it stays.
    keep(
        &root,
        &older_build_draft_of(&path, b"edits from an older build"),
    )
    .expect("keep the older draft");

    let retirement = crate::recovery::begin_retirement_in(&root, Some(&path), Some("doc-1"), None)
        .expect("begin the retirement");
    retirement.commit(|| {}).expect("commit the protection");

    assert_eq!(
        try_kept_entries(&root).expect("list the quarantine").len(),
        1,
        "a draft without an identity is never discarded by a protection change"
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_draft_from_an_older_build_restores_as_a_document_with_its_own_identity() {
    let dir = scratch("older-build-restore");
    let path = dir.join("report.loomdoc");
    let package = loom_writer_core::save_document(&loom_writer_core::WriterDocument::new(
        "untitled", "Untitled",
    ))
    .expect("package");
    let mut payload = b"LOOM-WRITER-DRAFT/1\n".to_vec();
    let path_text = path.to_str().expect("a UTF-8 test path");
    payload.extend_from_slice(format!("{}\n", path_text.len()).as_bytes());
    payload.extend_from_slice(path_text.as_bytes());
    payload.extend_from_slice(&package);

    let restored = crate::recovery_draft::RecoveredDraft::from_payload(&payload)
        .expect("an older draft still restores");
    assert_eq!(restored.source.as_deref(), Some(path.as_path()));
    assert!(
        crate::recovery_draft::is_identity(&restored.document.id),
        "a restored older draft is given an identity that its document's later drafts carry, not the shared id {:?}",
        restored.document.id
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_protection_change_retires_the_never_saved_drafts_of_the_same_document() {
    let dir = scratch("never-saved-document");
    let root = dir.join("org.loom.writer-quarantine");
    // A document that was never saved keeps its drafts without a path. A failed
    // protection attempt leaves such a copy in the quarantine, and a retry must
    // still retire it.
    keep(&root, &encode(None, "doc-1", b"a failed attempt's copy")).expect("keep the draft");
    keep(&root, &encode(None, "doc-2", b"another document's copy")).expect("keep the draft");

    let retirement = crate::recovery::begin_retirement_in(&root, None, Some("doc-1"), None)
        .expect("begin the retirement");
    retirement.commit(|| {}).expect("commit the protection");

    let kept = try_kept_entries(&root).expect("list the quarantine");
    assert_eq!(kept.len(), 1, "only the other document's copy stays");
    let remaining = read_kept(&kept[0]).expect("read kept draft");
    assert_eq!(
        remaining,
        Some(encode(None, "doc-2", b"another document's copy"))
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_set_aside_that_fails_partway_returns_the_drafts_it_already_moved() {
    let dir = scratch("partial-set-aside");
    let root = dir.join("org.loom.writer-quarantine");
    let source = dir.join("letter.docx");
    let older = keep_draft_of(&root, &source, b"older kept version");
    let newer = keep_draft_of(&root, &source, b"newer kept version");
    // Entries are listed newest first, so the newer draft moves and the older one is
    // the next move. A non-empty directory under its name makes that rename fail.
    let listed = kept_entries(&root);
    let aside = aside_root(&root);
    std::fs::create_dir_all(aside.join(listed[1].file_name().expect("name")))
        .expect("obstruct the second move");
    std::fs::write(
        aside
            .join(listed[1].file_name().expect("name"))
            .join("blocker"),
        b"x",
    )
    .expect("fill the obstruction");

    let refused = set_aside_kept_of(&root, Some(&source), Some("doc-1"));
    assert!(refused.is_err(), "the second move fails");
    assert_eq!(
        kept_payloads(&root),
        vec![newer, older],
        "the draft already moved aside is returned, with every draft intact"
    );
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn a_draft_recorded_under_the_constant_import_id_is_kept_not_retired() {
    let dir = scratch("imported-doc-id");
    let root = dir.join("org.loom.writer-quarantine");
    let source = dir.join("letter.docx");
    let kept = keep_draft_held_by(&root, &source, "imported-doc", b"unsaved import edits");

    let retirement =
        crate::recovery::begin_retirement_in(&root, Some(&source), Some("imported-doc"), None)
            .expect("begin the retirement");
    assert_eq!(
        retirement.unidentified_kept(),
        1,
        "the draft is reported as kept"
    );
    retirement.commit(|| {}).expect("commit the protection");
    assert_eq!(
        kept_payloads(&root),
        vec![kept],
        "a constant id names no document, so the draft is not retired"
    );
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn a_protection_change_reports_the_older_drafts_of_the_file_it_keeps() {
    let dir = scratch("reports-kept-legacy");
    let root = dir.join("org.loom.writer-quarantine");
    let path = dir.join("report.loomdoc");
    let legacy = older_build_draft_of(&path, b"unsaved edits from an older build");
    keep(&root, &legacy).expect("keep the older draft");
    keep_draft_held_by(&root, &path, "doc-2", b"another document's copy");

    let retirement = crate::recovery::begin_retirement_in(&root, Some(&path), Some("doc-1"), None)
        .expect("begin the retirement");
    assert_eq!(
        retirement.unidentified_kept(),
        1,
        "the older draft of this file is reported; another document's draft is not"
    );
    retirement.commit(|| {}).expect("commit the protection");
    assert_eq!(
        kept_payloads(&root).len(),
        2,
        "both drafts stay in the quarantine"
    );
    std::fs::remove_dir_all(dir).ok();
}
