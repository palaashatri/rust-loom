//! A protected document is encrypted on disk, leaves no recovery draft, and
//! opens only with its password.

use crate::actions_tests::test_state;
use crate::*;
use std::path::PathBuf;
use std::rc::Rc;

#[test]
fn password_save_reopen_and_remove() {
    let dir = std::env::temp_dir().join(format!("loom-protect-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("create test directory");
    let path: PathBuf = dir.join("secret.docx");
    let mut document = WriterDocument::new("protect-test", "Secret");
    document
        .blocks
        .push(RichBlock::new(1, "paragraph", "classified"));
    let dialogs: Rc<dyn FileDialogService> = Rc::new(loom_desktop::ScriptedFileDialogs::new(
        [],
        [Some(path.clone())],
    ));
    let (app, state) = test_state(document, dialogs);
    wire_writer_shared_callbacks(&app, &state, None);
    let dialog = app.global::<PasswordState>();

    protection::open_settings(&app);
    dialog.invoke_submit("one".into(), "two".into());
    assert!(dialog.get_open(), "a mismatch keeps the dialog");
    dialog.invoke_submit("open sesame".into(), "open sesame".into());
    assert!(!dialog.get_open() && document_is_dirty(&state));
    assert!(protection::suppresses_recovery());

    app.invoke_save_doc();
    let sealed = std::fs::read(&path).expect("read saved file");
    assert!(loom_package::protect::is_encrypted(&sealed));
    assert!(!document_is_dirty(&state));
    assert!(load_file(&path).is_err());

    protection::forget();
    assert!(protection::prompt_if_encrypted(&app, &path));
    dialog.invoke_submit("wrong".into(), "".into());
    assert!(dialog.get_open() && !dialog.get_error().is_empty());
    dialog.invoke_submit("open sesame".into(), "".into());
    assert!(!dialog.get_open(), "{}", dialog.get_error());
    assert_eq!(state.current.borrow().editor_text(), "classified");
    assert!(protection::suppresses_recovery() && !document_is_dirty(&state));

    protection::open_settings(&app);
    dialog.invoke_remove();
    assert!(document_is_dirty(&state));
    app.invoke_save_doc();
    assert!(std::fs::read(&path).expect("read").starts_with(b"PK"));
    assert!(!protection::suppresses_recovery());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn exports_discards_and_recovered_drafts_respect_protection() {
    let dir = std::env::temp_dir().join(format!("loom-protect-export-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("create test directory");
    let dialogs: Rc<dyn FileDialogService> =
        Rc::new(loom_desktop::ScriptedFileDialogs::new([], []));
    let mut document = WriterDocument::new("protect-export", "Secret");
    document
        .blocks
        .push(RichBlock::new(1, "paragraph", "classified"));
    let (app, state) = test_state(document.clone(), dialogs);
    wire_writer_shared_callbacks(&app, &state, None);
    protection::open_settings(&app);
    app.global::<PasswordState>()
        .invoke_submit("open sesame".into(), "open sesame".into());

    let (path, _) = docx_export::export_docx_file(&dir.join("copy.docx"), &document).expect("docx");
    assert!(protection::is_encrypted_file(&path));
    assert!(protection::unprotected("Exported x".into()).starts_with("Warning:"));

    let draft = protection::detach_protected_source(recovery_draft::RecoveredDraft {
        document: document.clone(),
        source: Some(path),
    });
    assert_eq!(draft.source, None);

    replace_opened_document(&app, &state, dir.join("other.docx"), document);
    assert!(!document_is_dirty(&state) && !app.get_document_dirty());
    assert_eq!(protection::unprotected("Exported x".into()), "Exported x");
    let _ = std::fs::remove_dir_all(dir);
}
