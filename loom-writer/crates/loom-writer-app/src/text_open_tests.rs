use std::path::PathBuf;
use std::rc::Rc;

use super::*;
use crate::actions_tests::{test_state, text_document};
use crate::{GuiState, WriterApp};

fn file(name: &str, contents: &[u8]) -> PathBuf {
    let directory = std::env::temp_dir().join(format!("loom-text-open-{}", std::process::id()));
    std::fs::create_dir_all(&directory).expect("temp dir");
    let path = directory.join(name);
    std::fs::write(&path, contents).expect("write");
    path
}

fn open_through_picker(path: &Path) -> (WriterApp, Rc<GuiState>) {
    let dialogs = Rc::new(loom_desktop::ScriptedFileDialogs::new(
        [Some(path.to_path_buf())],
        [None],
    ));
    let (app, state) = test_state(text_document(""), dialogs);
    crate::wire_writer_shared_callbacks(&app, &state, None);
    crate::apply_state(&app, &state);
    crate::open_document_from_picker(&app, &state, &None);
    (app, state)
}

fn texts(document: &WriterDocument) -> Vec<&str> {
    document.blocks.iter().map(|b| b.text.as_str()).collect()
}

#[test]
fn an_rtf_file_opens_and_save_never_writes_over_it() {
    let source = b"{\\rtf1\\ansi Hello {\\b RTF}\\par}";
    let path = file("open.rtf", source);
    let (app, state) = open_through_picker(&path);
    assert_eq!(texts(&state.current.borrow()), ["Hello RTF"]);
    assert!(!app.get_docx_import_warning_open(), "nothing was dropped");

    // Save has no destination for RTF, so it asks (the scripted user cancels).
    let saved = crate::save_current_document(&app, &state, false).expect("save");
    assert!(!saved);
    assert_eq!(std::fs::read(&path).expect("source"), source);
}

#[test]
fn a_lossy_rtf_import_asks_before_replacing_the_document() {
    let path = file("lossy.rtf", b"{\\rtf1 body{\\header head}\\par}");
    let (app, state) = open_through_picker(&path);
    assert!(app.get_docx_import_warning_open());
    assert!(app
        .get_docx_import_warning_message()
        .contains("headers and footers"));
    assert!(
        texts(&state.current.borrow()).is_empty(),
        "not replaced yet"
    );
    crate::docx_actions::continue_docx_import(&app, &state, &None);
    assert_eq!(texts(&state.current.borrow()), ["body"]);
}

#[test]
fn plain_text_and_markdown_files_open() {
    let path = file("notes.txt", b"# not markdown\nsecond\n");
    let document = crate::load_file(&path).expect("txt");
    assert_eq!(texts(&document), ["# not markdown", "second"]);
    assert_eq!(document.title, "notes");

    let path = file(
        "doc.md",
        b"# Title\n\nSome **bold** [text](http://x)\n\n- item\n\n| A | B |\n|---|---|\n| 1 | 2 |\n\n```\nlet a = *b;\n  indented\n```\n",
    );
    let import = read(&path).expect("markdown");
    let kinds: Vec<&str> = import
        .document
        .blocks
        .iter()
        .map(|b| b.kind.as_str())
        .collect();
    assert_eq!(
        kinds,
        [
            "heading1",
            "paragraph",
            "list-bulleted",
            "table",
            "paragraph",
            "paragraph"
        ]
    );
    assert_eq!(import.document.blocks[1].text.as_str(), "Some bold text");
    assert_eq!(import.document.blocks[4].text.as_str(), "let a = *b;");
    assert_eq!(import.document.blocks[5].text.as_str(), "  indented");
    assert_eq!(import.dropped.len(), 2, "{:?}", import.dropped);
}

#[test]
fn hostile_markdown_is_bounded() {
    // Unclosed marks must not be rescanned once per mark.
    let marks = "[a](".repeat(60_000);
    let started = std::time::Instant::now();
    read(&file("marks.md", marks.as_bytes())).expect("unclosed marks are text");
    assert!(started.elapsed() < std::time::Duration::from_secs(20));

    let wide = format!("{}\n|---|\n{}", "|a".repeat(5_000), "|b|\n".repeat(5_000));
    assert!(read(&file("wide.md", wide.as_bytes()))
        .expect_err("table")
        .contains("table"));
    let long = "a".repeat(MAX_MARKDOWN_PARAGRAPH_BYTES + 1);
    assert!(read(&file("long.md", long.as_bytes())).is_err());
    let huge = vec![b'a'; MAX_TEXT_IMPORT_BYTES + 1];
    assert!(read(&file("huge.txt", &huge))
        .expect_err("limit")
        .contains("limit"));
}
