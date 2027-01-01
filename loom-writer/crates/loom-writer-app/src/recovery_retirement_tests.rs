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
    let payload = encode(Some(source), body);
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

    let refused = crate::recovery::begin_retirement_in(&root, Some(&protected), None);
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
    let interrupted = set_aside_kept_of(&root, &protected).expect("set aside");
    drop(interrupted);
    assert!(
        try_kept_entries(&root).expect("list").is_empty(),
        "the draft has left the quarantine"
    );

    // The next retirement, for another document, first returns the draft.
    let retirement = crate::recovery::begin_retirement_in(&root, Some(&other), None)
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
    let retirement = crate::recovery::begin_retirement_in(&root, Some(&other), None)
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
    let newest = encode(Some(&source), b"newest state of the open document");
    let mut set_aside = set_aside_kept_of(&root, &source).expect("set aside");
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
    let set_aside = set_aside_kept_of(&root, &source).expect("set aside");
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
    let set_aside = set_aside_kept_of(&root, &source).expect("set aside");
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
    let set_aside = set_aside_kept_of(&root, &source).expect("set aside");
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
    crate::recovery::begin_retirement_in(&root, Some(&document), None)
        .expect("begin the protection")
        .marking_protection(Some(&document), true)
        .commit(|| {})
        .expect("protect");

    // A second window still has the document open unprotected. Its checkpoint would
    // write the plaintext draft back into the shared store, so it is refused.
    let payload = encode(Some(&document), b"plaintext edits");
    assert!(
        checkpoint_guard(&root, &payload).is_err(),
        "a checkpoint of a protected document must be refused in every window"
    );
    // Other documents keep their recovery.
    let other = encode(Some(&dir.join("other.docx")), b"other edits");
    assert!(checkpoint_guard(&root, &other).is_ok());

    // Removing the protection lifts the refusal.
    crate::recovery::begin_retirement_in(&root, Some(&document), None)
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
    crate::recovery::begin_retirement_in(&root, Some(&path), None)
        .expect("begin the protection")
        .marking_protection(Some(&path), true)
        .commit(|| {})
        .expect("protect");
    // A new unprotected document is saved to the same path afterwards.
    let payload = encode(Some(&path), b"new unprotected document");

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
