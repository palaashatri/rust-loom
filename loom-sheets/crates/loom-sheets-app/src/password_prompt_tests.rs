//! Opening a password-protected XLSX (#150): a wrong password loads nothing,
//! and a plain-load of an encrypted file names the password instead of failing
//! with a parser error.

use super::*;
use loom_sheets_core::xlsx::export_protected_xlsx;
use loom_sheets_core::Sheet;

fn protected_file(name: &str, password: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "loom-sheets-password-{name}-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).expect("scratch directory");
    let path = dir.join("budget.xlsx");
    let mut sheet = Sheet::new("Secret");
    sheet.set_str("A1", "classified");
    let (bytes, _) = export_protected_xlsx(&[sheet], password).expect("seal workbook");
    std::fs::write(&path, bytes).expect("write protected workbook");
    path
}

#[test]
fn a_wrong_password_loads_nothing_and_the_right_one_loads_every_sheet() {
    let path = protected_file("open", "right one");
    let error = load_protected(&path, "wrong one")
        .err()
        .expect("wrong password refused");
    assert_eq!(error, WRONG_PASSWORD);

    let loaded = load_protected(&path, "right one").expect("right password opens");
    assert_eq!(loaded.workbook.sheets.len(), 1);
    assert_eq!(loaded.workbook.sheets[0].name, "Secret");
    assert_eq!(
        loaded.workbook.sheets[0].raw(loom_sheets_core::CellRef::parse("A1").unwrap()),
        Some("classified")
    );
}

#[test]
fn a_plain_load_of_a_protected_file_asks_for_its_password() {
    let path = protected_file("plain", "right one");
    let error = crate::workbook_io::load_workbook_with_report(&path)
        .err()
        .expect("plain load refused");
    assert!(error.contains("password-protected"), "{error}");
}

#[test]
fn replacing_the_workbook_ends_a_protected_load_that_was_superseded() {
    // The dialog closed while its protected file loaded; New or a practice
    // sheet then replaces the workbook, so the load's completion is stale and
    // would never clear the prompt.
    STATE.with_borrow_mut(|state| {
        state.prompt = Some(Prompt {
            path: Some(PathBuf::from("budget.xlsx")),
            dirty_authorized: None,
            loading: true,
        });
    });
    assert!(
        is_busy(),
        "control: the protected load keeps the prompt busy"
    );
    unprotect();
    assert!(
        !is_busy(),
        "a superseded protected load left the password prompt busy"
    );
}

#[test]
fn a_refused_set_reports_when_its_recovery_checkpoint_could_not_be_queued() {
    let status = refused_set_status(Some("the worker is stopping"))
        .expect("a failed recovery restore must be reported");
    assert!(
        status.contains("crash recovery could not be restored")
            && status.contains("the worker is stopping"),
        "{status}"
    );
    assert!(refused_set_status(None).is_none());
}

#[test]
fn a_refused_set_always_leaves_a_status_even_when_its_checkpoint_succeeded() {
    let status = refused_set_message(None, None, "the worker refused the change");
    assert!(status.contains("Password not set"), "{status}");
    assert!(status.contains("the worker refused the change"), "{status}");
    assert_eq!(
        refused_set_message(None, Some("Password removed.".into()), "refused"),
        "Password removed."
    );
}

#[test]
fn a_refused_set_keeps_the_worker_account_when_its_checkpoint_also_failed() {
    let copy = "the unsaved edits were not written back to recovery, so a complete copy is kept at /x/sheets.protection-copy";
    let status = refused_set_message(Some("the worker is stopping"), None, copy);
    assert!(status.starts_with("Password not set: "), "{status}");
    assert!(status.contains("protection-copy"), "{status}");
    assert!(
        status.contains("crash recovery could not be restored")
            && status.contains("the worker is stopping"),
        "{status}"
    );
}
