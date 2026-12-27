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

#[test]
fn a_failed_discard_keeps_the_drafts_it_had_already_deleted() {
    let dir = scratch("discard-rollback");
    let root = dir.join("org.loom.writer-quarantine");
    let source = dir.join("letter.docx");
    let first = keep_draft_of(&root, &source, b"first draft");
    let second = keep_draft_of(&root, &source, b"second draft");
    let aside = super::set_aside_kept_of(&root, &source).expect("set aside");
    // The first deletion succeeds, and the second fails.
    super::REMOVALS_BEFORE_FAILURE.with(|removals| removals.set(Some(1)));
    let error = aside.discard().expect_err("the second deletion fails");
    super::REMOVALS_BEFORE_FAILURE.with(|removals| removals.set(None));
    assert!(error.contains("injected"), "{error}");

    let mut kept: Vec<Vec<u8>> = super::try_kept_entries(&root)
        .expect("list the quarantine")
        .iter()
        .filter_map(|entry| super::read_kept(entry).ok().flatten())
        .collect();
    kept.sort();
    let mut expected = vec![first, second];
    expected.sort();
    assert_eq!(
        kept, expected,
        "both drafts are kept after the failed discard"
    );
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn only_the_busy_refusal_itself_is_a_busy_refusal() {
    let busy = super::retirement_busy_message(Path::new("q.lock"));
    assert!(super::is_retirement_busy(&busy));
    let embedded = format!("could not inspect {busy}");
    assert!(!super::is_retirement_busy(&embedded), "{embedded}");
}
