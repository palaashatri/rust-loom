
use super::*;

fn temp_root(name: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!("loom-runtime-{name}-{}", now_millis()));
    fs::create_dir_all(&root).expect("create temp root");
    root
}

#[test]
fn settings_roundtrip_preserves_escaped_values() {
    let root = temp_root("settings");
    let path = root.join("settings.conf");
    let mut settings = Settings::default();
    settings.set("editor.theme", "graphite=copper\n高 contrast");
    settings.set("recent path", "/tmp/A B.loomdoc");
    settings.save(&path).expect("save");
    assert_eq!(Settings::load(&path).expect("load"), settings);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn recovery_store_roundtrip_and_retention() {
    let root = temp_root("recovery");
    let store = RecoveryStore::open(&root)
        .expect("open")
        .with_limits(2, 1024);
    let first = store
        .save_snapshot(
            "doc-1",
            "Draft",
            Some(Path::new("/tmp/draft.loomdoc")),
            b"one",
        )
        .expect("save first");
    store
        .save_snapshot("doc-1", "Draft", None, b"two")
        .expect("save second");
    let last = store
        .save_snapshot("doc-1", "Draft", None, b"three")
        .expect("save third");
    let entries = store.list().expect("list");
    assert_eq!(entries.len(), 2);
    assert_eq!(store.read(&last).expect("read"), b"three");
    assert!(!first.snapshot_path.exists());
    store.discard(&last).expect("discard");
    assert_eq!(store.list().expect("list after discard").len(), 1);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn diagnostic_log_is_bounded_and_redacted() {
    let mut log = DiagnosticLog::new(2);
    log.add_redaction("/home/alice", "$HOME");
    log.push(LogLevel::Info, "runtime", "opened /home/alice/file");
    log.push(LogLevel::Warn, "runtime", "second");
    log.push(LogLevel::Error, "runtime", "third");
    let entries: Vec<_> = log.entries().collect();
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].message, "second");
    assert!(!entries.iter().any(|entry| entry.message.contains("alice")));
}

#[test]
fn shortcut_registry_normalizes_and_rejects_conflicts() {
    let mut shortcuts = ShortcutRegistry::default();
    assert_eq!(
        shortcuts
            .bind("file.save", "shift + ctrl + s")
            .expect("bind"),
        "Ctrl+Shift+S"
    );
    assert_eq!(shortcuts.resolve("CTRL+SHIFT+s"), Some("file.save"));
    let conflict = shortcuts
        .bind("file.save_as", "Ctrl+Shift+S")
        .expect_err("conflict");
    assert_eq!(conflict.existing_command, "file.save");
}

#[test]
fn clipboard_enforces_mime_and_size() {
    let mut payload = ClipboardPayload::with_limit(8);
    payload
        .insert("text/plain", b"hello".to_vec())
        .expect("insert");
    assert_eq!(payload.get("TEXT/PLAIN"), Some(&b"hello"[..]));
    assert!(matches!(
        payload.insert("bad", vec![1]),
        Err(RuntimeError::InvalidData(_))
    ));
    assert!(matches!(
        payload.insert("application/x-loom", vec![0; 9]),
        Err(RuntimeError::LimitExceeded(_))
    ));
}

#[test]
fn recent_files_deduplicate_and_bound() {
    let mut recent = RecentFiles::new(2);
    recent.touch("a");
    recent.touch("b");
    recent.touch("a");
    recent.touch("c");
    let entries: Vec<_> = recent.iter().collect();
    assert_eq!(entries, vec![Path::new("c"), Path::new("a")]);
}

#[test]
fn autosave_due_handles_clock_skew() {
    let start = UNIX_EPOCH + Duration::from_secs(100);
    assert!(autosave_due(
        start,
        Duration::from_secs(30),
        start + Duration::from_secs(30)
    ));
    assert!(!autosave_due(
        start,
        Duration::from_secs(30),
        start - Duration::from_secs(1)
    ));
}

#[test]
fn cross_app_clipboard_provenance_and_fallbacks() {
    // Native MIME must carry the source-app namespace
    let mut entry =
        CrossAppClipboard::new(LoomApp::Sheets, "wb-42", "text/x-loom-sheets-range", 1_000)
            .unwrap();
    assert!(CrossAppClipboard::new(LoomApp::Writer, "doc", "text/plain", 1).is_err());
    assert!(CrossAppClipboard::new(LoomApp::Writer, "doc", "text/x-loom-sheets-range", 1).is_err());

    // Native payload round-trips; fallbacks stay separate
    entry.set_native(b"A1\tB1".to_vec()).unwrap();
    entry.set_fallback("text/plain", b"A1 B1".to_vec()).unwrap();
    entry
        .set_fallback("text/html", b"<table><tr><td>A1</td></tr></table>".to_vec())
        .unwrap();

    assert_eq!(entry.native().unwrap(), b"A1\tB1");
    assert_eq!(entry.fallback("text/plain").unwrap(), b"A1 B1");
    assert_eq!(entry.native_mime(), "text/x-loom-sheets-range");

    // fallback() never leaks the native representation
    assert!(entry.fallback("text/x-loom-sheets-range").is_none());
    assert!(entry
        .set_fallback("TEXT/X-LOOM-SHEETS-RANGE", vec![])
        .is_err());
    assert!(!entry.has_required_fallbacks(&["text/csv"]));
    assert!(entry.has_required_fallbacks(&["text/plain", "text/html"]));

    // Provenance checks
    assert!(entry.is_from_same_document(LoomApp::Sheets, "wb-42"));
    assert!(!entry.is_from_same_document(LoomApp::Sheets, "other"));
    assert!(!entry.is_from_same_document(LoomApp::Present, "wb-42"));
    assert_eq!(entry.created_at_unix_ms(), 1_000);

    // Size cap still enforced through the underlying payload
    let result = entry.set_native(vec![0u8; 200 * 1024 * 1024]);
    assert!(matches!(result, Err(RuntimeError::LimitExceeded(_))));
}
