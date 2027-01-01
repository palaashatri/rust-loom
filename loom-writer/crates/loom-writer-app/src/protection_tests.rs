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

/// Retire the kept drafts of `file`, as a protection change does.
fn retire_kept_of(root: &std::path::Path, file: &std::path::Path) -> Result<usize, String> {
    let set_aside = recovery_draft::set_aside_kept_of(root, Some(file), Some("doc-1"))?;
    let count = set_aside.len();
    set_aside.commit(|| Ok(()), || {})?;
    Ok(count)
}

#[test]
fn retiring_drafts_removes_only_kept_copies_of_the_protected_file() {
    let dir = std::env::temp_dir().join(format!("loom-protect-kept-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create test directory");
    let root = dir.join("kept");
    let protected = dir.join("secret.docx");
    let other = dir.join("other.docx");
    std::fs::write(&protected, b"file").expect("write protected file");
    std::fs::write(&other, b"file").expect("write other file");

    let package = b"package bytes";
    recovery_draft::keep(
        &root,
        &recovery_draft::encode(Some(&protected), "doc-1", package),
    )
    .expect("keep the protected file's draft");
    recovery_draft::keep(
        &root,
        &recovery_draft::encode(Some(&other), "doc-1", package),
    )
    .expect("keep the other file's draft");
    recovery_draft::keep(&root, &recovery_draft::encode(None, "doc-1", package))
        .expect("keep an untitled draft");

    let removed = retire_kept_of(&root, &protected).expect("retire drafts");
    assert_eq!(removed, 1, "only the protected file's kept copy is retired");

    let remaining: Vec<Option<PathBuf>> = recovery_draft::kept_entries(&root)
        .iter()
        .map(|entry| {
            let payload = recovery_draft::read_kept(entry)
                .expect("read kept draft")
                .expect("kept payload");
            recovery_draft::decode(&payload).expect("decode").0
        })
        .collect();
    assert_eq!(remaining.len(), 2);
    assert!(remaining.contains(&Some(other)));
    assert!(remaining.contains(&None));
    assert!(!remaining.contains(&Some(protected)));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn retiring_drafts_fails_closed_when_the_kept_root_cannot_be_inspected() {
    let dir = std::env::temp_dir().join(format!("loom-protect-inspect-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create test directory");
    // The kept root exists but is a file, so its entries cannot be listed.
    let root = dir.join("kept");
    std::fs::write(&root, b"not a directory").expect("write blocking file");
    let protected = dir.join("secret.docx");

    let error = retire_kept_of(&root, &protected)
        .expect_err("an uninspectable kept root must not report success");
    assert!(error.contains("kept"), "{error}");
    // A kept root that does not exist yet holds nothing to retire.
    let missing = dir.join("never-created");
    assert_eq!(
        retire_kept_of(&missing, &protected).expect("missing root"),
        0
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_refused_retirement_restores_every_draft_it_set_aside() {
    let dir = std::env::temp_dir().join(format!("loom-protect-restore-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create test directory");
    let root = dir.join("kept");
    let protected = dir.join("secret.docx");
    std::fs::write(&protected, b"file").expect("write protected file");
    recovery_draft::keep(
        &root,
        &recovery_draft::encode(Some(&protected), "doc-1", b"only copy"),
    )
    .expect("keep the only copy");

    let set_aside = recovery_draft::set_aside_kept_of(&root, Some(&protected), Some("doc-1"))
        .expect("set aside");
    assert!(
        recovery_draft::kept_entries(&root).is_empty(),
        "the draft is out of the quarantine while the change is decided"
    );
    set_aside.restore().expect("restore");

    let entries = recovery_draft::kept_entries(&root);
    assert_eq!(entries.len(), 1, "the draft is back where it was");
    let payload = recovery_draft::read_kept(&entries[0])
        .expect("read")
        .expect("payload");
    let (source, _, package) = recovery_draft::decode(&payload).expect("decode");
    assert_eq!(source.as_deref(), Some(protected.as_path()));
    assert_eq!(package, b"only copy");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn plaintext_save_never_replaces_a_file_protected_elsewhere() {
    let dir = std::env::temp_dir().join(format!("loom-protect-dest-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("create test directory");
    let path = dir.join("shared.docx");
    let sealed = loom_package::protect::encrypt(b"package", "open sesame").expect("encrypt");
    std::fs::write(&path, &sealed).expect("write protected file");

    protection::forget();
    assert!(protection::check_destination(&path).is_err());
    assert_eq!(std::fs::read(&path).expect("read"), sealed);

    protection::adopt_for_test("open sesame");
    assert!(protection::check_destination(&path).is_ok());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn settings_command_cannot_replace_a_pending_password_prompt() {
    let dir = std::env::temp_dir().join(format!("loom-protect-cmd-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("create test directory");
    let path = dir.join("locked.docx");
    let sealed = loom_package::protect::encrypt(b"package", "open sesame").expect("encrypt");
    std::fs::write(&path, &sealed).expect("write protected file");
    let dialogs: Rc<dyn FileDialogService> =
        Rc::new(loom_desktop::ScriptedFileDialogs::new([], []));
    let (app, state) = test_state(WriterDocument::new("locked", "Locked"), dialogs);
    wire_writer_shared_callbacks(&app, &state, None);

    assert!(protection::prompt_if_encrypted(&app, &path));
    let dialog = app.global::<PasswordState>();
    assert!(dialog.get_open() && !dialog.get_setting());

    assert!(crate::command_dispatch::dispatch_command(
        &app,
        "file.password"
    ));
    assert!(
        dialog.get_open() && !dialog.get_setting(),
        "the open prompt stays in place"
    );
    let _ = std::fs::remove_dir_all(dir);
}
