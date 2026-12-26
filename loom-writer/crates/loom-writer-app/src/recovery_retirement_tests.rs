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
