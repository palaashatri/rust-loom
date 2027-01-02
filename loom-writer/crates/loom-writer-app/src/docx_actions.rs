//! DOCX import warning dialog and clipboard chart embedding actions.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use loom_writer_core::{import_docx, inspect_docx_unsupported, WriterDocument};
use slint::{ComponentHandle, SharedString};

use crate::{
    apply_with_history, replace_opened_document, sync_writer_menu_if_present, GuiState,
    HistoryKind, NativeMenuBar, WriterApp,
};

#[derive(Clone)]
pub struct PendingDocxImport {
    pub path: PathBuf,
    pub document: WriterDocument,
    pub guard_before_replace: bool,
    password: Option<String>,
}

/// A DOCX that has been read, preflighted, and imported once for a single open flow.
pub(crate) struct PreparedDocxImport {
    pub(crate) path: PathBuf,
    pub(crate) document: WriterDocument,
    pub(crate) warnings: Vec<String>,
    /// Set when the file was encrypted.
    pub(crate) password: Option<String>,
}

/// Reads a DOCX, or a text-like file, once. A DOCX fails closed if unsupported-content inspection cannot complete.
pub(crate) fn prepare_docx_import(path: &Path) -> Result<PreparedDocxImport, String> {
    if crate::text_open::is_text_path(path) {
        let import = crate::text_open::read(path)?;
        return Ok(PreparedDocxImport {
            path: path.to_path_buf(),
            document: import.document,
            warnings: import.dropped,
            password: None,
        });
    }
    let bytes = std::fs::read(path).map_err(|error| format!("read {}: {error}", path.display()))?;
    prepare_docx_bytes(path, &bytes)
}

pub(crate) fn prepare_docx_bytes(path: &Path, bytes: &[u8]) -> Result<PreparedDocxImport, String> {
    prepare_docx_bytes_with(path, bytes, inspect_docx_unsupported, import_docx)
}

fn prepare_docx_bytes_with(
    path: &Path,
    bytes: &[u8],
    inspect: impl FnOnce(&[u8]) -> Result<Vec<String>, String>,
    import: impl FnOnce(&[u8]) -> Result<WriterDocument, String>,
) -> Result<PreparedDocxImport, String> {
    let warnings =
        inspect(bytes).map_err(|error| format!("inspect docx {}: {error}", path.display()))?;
    let document =
        import(bytes).map_err(|error| format!("import docx {}: {error}", path.display()))?;
    Ok(PreparedDocxImport {
        path: path.to_path_buf(),
        document,
        warnings,
        password: None,
    })
}

/// Builds the startup baseline and retains one prepared import for the GUI handoff.
pub(crate) fn startup_documents_with_prepared_docx(
    recovered: Option<crate::recovery_draft::RecoveredDraft>,
    open: Option<&str>,
    template: Option<crate::TemplateId>,
) -> Result<(WriterDocument, WriterDocument, Option<PreparedDocxImport>), String> {
    let baseline = open
        .map(std::path::PathBuf::from)
        .or_else(|| recovered.as_ref().and_then(|draft| draft.source.clone()));
    let mut prepared_docx = None;
    let fresh = match baseline {
        None => template
            .map(crate::template_document)
            .unwrap_or_else(crate::blank_startup_document),
        Some(path) => {
            if crate::save_flow::is_import_path(&path) {
                let prepared = prepare_docx_import(&path)?;
                let fresh = if prepared.warnings.is_empty() {
                    prepared.document.clone()
                } else {
                    template
                        .map(crate::template_document)
                        .unwrap_or_else(crate::blank_startup_document)
                };
                prepared_docx = Some(prepared);
                fresh
            } else {
                match crate::load_file(&path) {
                    Ok(document) => document,
                    // A draft whose file has since disappeared still opens and reads as
                    // unsaved; saving recreates the file.
                    Err(_)
                        if recovered
                            .as_ref()
                            .is_some_and(|draft| draft.source.is_some()) =>
                    {
                        template
                            .map(crate::template_document)
                            .unwrap_or_else(crate::blank_startup_document)
                    }
                    Err(error) => return Err(error),
                }
            }
        }
    };
    let mut fresh = fresh;
    crate::recovery_draft::identify(&mut fresh);
    let (document, saved) = match recovered {
        Some(draft) => (draft.document, fresh),
        None => (fresh.clone(), fresh),
    };
    Ok((document, saved, prepared_docx))
}

/// The documents to show when the file requested at launch cannot be
/// opened: a recovered draft if there is one (it was never saved, so the
/// blank/template baseline stays its "saved" snapshot), otherwise the
/// blank/template document. The window always opens (issue #106); the
/// caller reports the failure in its status line instead of exiting.
pub(crate) fn fallback_startup_documents(
    recovered: Option<crate::recovery_draft::RecoveredDraft>,
    template: Option<crate::TemplateId>,
) -> (WriterDocument, WriterDocument) {
    let mut fresh = template
        .map(crate::template_document)
        .unwrap_or_else(crate::blank_startup_document);
    crate::recovery_draft::identify(&mut fresh);
    match recovered {
        Some(draft) => (draft.document, fresh),
        None => (fresh.clone(), fresh),
    }
}

/// Records a launch-open failure as a persistent status notice and
/// shows it now. Recording it (rather than only setting the status
/// text) is what keeps the explanation visible: the next state
/// projection — the async font catalogue landing, the first settle —
/// recomputes the status line from the document counts, and a bare
/// `set_status_left` was overwritten before the user ever saw it
/// (issue #135). Cleared by `replace_opened_document` when a real
/// document takes the fallback's place.
pub(crate) fn note_startup_open_error(app: &WriterApp, message: &str) {
    crate::status_notice::set_startup_open_error(Some(message.to_string()));
    app.set_status_left(SharedString::from(message));
}

/// The status-line message for a file that could not be opened at launch.
pub(crate) fn startup_open_error_message(open: Option<&str>, error: &str) -> String {
    match open {
        Some(path) => {
            format!("Couldn't open {path}: {error}. Use Open… or New to choose another document.")
        }
        None => error.to_string(),
    }
}

/// Starts or stages an already prepared DOCX import without reading it again.
pub(crate) fn open_prepared_docx_import(
    app: &WriterApp,
    state: &GuiState,
    prepared: PreparedDocxImport,
    menu_service: &Option<Arc<NativeMenuBar>>,
    guard_before_replace: bool,
) -> bool {
    let warning_message = if prepared.warnings.is_empty() {
        None
    } else {
        let source = if crate::save_flow::is_word_path(&prepared.path) {
            "This Word document contains elements that Loom Writer cannot fully edit"
        } else {
            "Loom Writer will not keep these parts of this file"
        };
        Some(format!(
            "{source}:\n\n• {}\n\nDo you want to continue importing?",
            prepared.warnings.join("\n• ")
        ))
    };
    let path = prepared.path.clone();
    PENDING_DOCX_IMPORT.with(|pending| {
        *pending.borrow_mut() = Some(PendingDocxImport {
            path,
            document: prepared.document,
            guard_before_replace,
            password: prepared.password,
        });
    });

    if let Some(message) = warning_message {
        app.set_docx_import_warning_message(SharedString::from(message));
        app.set_docx_import_warning_open(true);
        app.set_status_left("Review the import warning before replacing this document".into());
        false
    } else {
        if guard_before_replace && crate::request_docx_import_replacement(app, state) {
            return false;
        }
        apply_pending_docx_import(app, state, menu_service);
        true
    }
}

/// Applies the staged DOCX after any required unsaved-change decision has completed.
pub(crate) fn apply_pending_docx_import(
    app: &WriterApp,
    state: &GuiState,
    menu_service: &Option<Arc<NativeMenuBar>>,
) {
    app.set_docx_import_warning_open(false);
    let pending = PENDING_DOCX_IMPORT.with(|pending| pending.borrow_mut().take());
    if let Some(pending) = pending {
        replace_opened_document(app, state, pending.path.clone(), pending.document);
        if let Some(password) = pending.password {
            crate::protection::adopt(app, password);
        }
        sync_writer_menu_if_present(menu_service, app, state);
        crate::start_hub::record_recent_document(&pending.path);
        app.set_status_left(SharedString::from(format!(
            "Opened {}",
            pending.path.display()
        )));
        app.invoke_focus_page();
    }
}

pub(crate) fn clear_pending_docx_import() {
    PENDING_DOCX_IMPORT.with(|pending| *pending.borrow_mut() = None);
}

thread_local! {
    pub static PENDING_DOCX_IMPORT: RefCell<Option<PendingDocxImport>> = const { RefCell::new(None) };
}

/// Stages or opens a DOCX document at `path`.
/// If unsupported elements are detected, opens the warning dialog without replacing the current document.
pub fn open_docx_path(
    app: &WriterApp,
    state: &GuiState,
    path: PathBuf,
    menu_service: &Option<Arc<NativeMenuBar>>,
) -> Result<bool, String> {
    let prepared = prepare_docx_import(&path)?;
    Ok(open_prepared_docx_import(
        app,
        state,
        prepared,
        menu_service,
        false,
    ))
}

/// Cancels the pending DOCX import. Leaves current document and recovery untouched.
pub fn cancel_docx_import(app: &WriterApp) {
    app.set_docx_import_warning_open(false);
    clear_pending_docx_import();
    app.set_status_left("Import cancelled".into());
    app.invoke_focus_page();
}

/// Continues the pending DOCX import, replacing the document after any startup recovery guard.
pub fn continue_docx_import(
    app: &WriterApp,
    state: &GuiState,
    menu_service: &Option<Arc<NativeMenuBar>>,
) {
    app.set_docx_import_warning_open(false);
    let guard_before_replace = PENDING_DOCX_IMPORT.with(|pending| {
        pending
            .borrow()
            .as_ref()
            .is_some_and(|pending| pending.guard_before_replace)
    });
    if guard_before_replace && crate::request_docx_import_replacement(app, state) {
        return;
    }
    apply_pending_docx_import(app, state, menu_service);
}

/// Inserts a chart block from the system clipboard into the current document.
pub fn insert_chart_from_clipboard(app: &WriterApp, state: &GuiState) -> bool {
    let clipboard = match loom_clipboard::read_clipboard() {
        Ok(clipboard) => clipboard,
        Err(error) => {
            app.set_status_left(SharedString::from(format!(
                "Clipboard unavailable: {error}"
            )));
            return false;
        }
    };
    let Some(chart) = clipboard.to_chart() else {
        app.set_status_left("Clipboard does not contain a chart".into());
        return false;
    };
    let mut next = state.current.borrow().clone();
    let caret = next.selection().anchor;
    let Some(id) = next.insert_chart_block(caret, chart.clone()) else {
        app.set_status_left("Failed to insert chart".into());
        return false;
    };
    // The caret goes to the start of the paragraph after the chart.
    let mut after = 0usize;
    for block in &next.blocks {
        after += block.text.len_bytes() + 1;
        if block.id == id {
            break;
        }
    }
    next.set_selection(loom_writer_core::TextSelection::caret(
        after.min(next.editor_text().len()),
    ));
    if !apply_with_history(app, state, next, HistoryKind::DocumentAction) {
        return false;
    }
    let title_display = chart.title.as_deref().unwrap_or("Untitled Chart");
    app.set_status_left(SharedString::from(format!(
        "Inserted chart: {title_display}"
    )));
    true
}

/// Wires docx import and chart insertion callbacks.
pub fn wire(app: &WriterApp, state: &Rc<GuiState>, menu_service: &Option<Arc<NativeMenuBar>>) {
    {
        let state = state.clone();
        let app_ref = app.as_weak();
        let menu_service = menu_service.clone();
        app.on_docx_import_continue(move || {
            let Some(app) = app_ref.upgrade() else { return };
            continue_docx_import(&app, &state, &menu_service);
        });
    }
    {
        let app_ref = app.as_weak();
        app.on_docx_import_cancel(move || {
            let Some(app) = app_ref.upgrade() else { return };
            cancel_docx_import(&app);
        });
    }
    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.on_insert_chart(move || {
            let Some(app) = app_ref.upgrade() else { return };
            insert_chart_from_clipboard(&app, &state);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    struct MockClipboardGuard;

    impl MockClipboardGuard {
        fn new() -> Self {
            loom_clipboard::set_mock_clipboard_enabled(true);
            loom_clipboard::set_mock_clipboard_fails(false);
            Self
        }
    }

    impl Drop for MockClipboardGuard {
        fn drop(&mut self) {
            loom_clipboard::set_mock_clipboard_fails(false);
            loom_clipboard::set_mock_clipboard_enabled(false);
        }
    }

    #[test]
    fn startup_fallback_keeps_the_window_document_when_the_launch_file_fails() {
        // Issue #106: an unopenable launch file falls back to a blank
        // baseline (with any recovered draft on top) instead of exiting.
        let (document, saved) = fallback_startup_documents(None, None);
        assert_eq!(document, saved);
        assert!(document.same_content_ignoring_identity(&crate::blank_startup_document()));

        let mut recovered_document = WriterDocument::new("recovered", "Recovered");
        recovered_document.replace_paragraphs("Recovered draft text");
        let recovered = crate::recovery_draft::RecoveredDraft {
            document: recovered_document.clone(),
            source: None,
        };
        let (document, saved) = fallback_startup_documents(Some(recovered), None);
        assert_eq!(document, recovered_document);
        assert!(saved.same_content_ignoring_identity(&crate::blank_startup_document()));

        let message = startup_open_error_message(Some("bad.docx"), "inspect docx bad.docx: junk");
        assert!(
            message.starts_with("Couldn't open bad.docx: inspect docx bad.docx: junk"),
            "{message}"
        );
        assert!(message.contains("Open…"), "{message}");
    }

    #[test]
    fn startup_open_error_survives_state_projection_until_document_replaced() {
        // Issue #135: the launch file failed, the window shows the blank
        // fallback, and the explanation must survive the async font
        // catalogue landing (which reprojects state and rewrites the
        // status line with word counts) until a real document replaces
        // the fallback.
        let dialogs = Rc::new(loom_desktop::ScriptedFileDialogs::new([], [None]));
        let (app, state) =
            crate::actions_tests::test_state(crate::blank_startup_document(), dialogs);
        // Drive the real launch path with a bad .docx: startup import
        // fails, the fallback is the blank document, and the message
        // built from that failure is what the status must keep showing.
        let bad_path = std::env::temp_dir().join("loom-writer-bad-launch.docx");
        std::fs::write(&bad_path, b"this is not a docx").expect("write bad fixture");
        let bad_text = bad_path.to_string_lossy().into_owned();
        let launch_error = match startup_documents_with_prepared_docx(None, Some(&bad_text), None) {
            Ok(_) => panic!("bad launch file must fail startup import"),
            Err(error) => error,
        };
        let _ = std::fs::remove_file(&bad_path);
        let message = startup_open_error_message(Some(&bad_text), &launch_error);
        assert!(
            message.contains("Couldn't open") && message.contains("unreadable docx archive"),
            "{message}"
        );
        note_startup_open_error(&app, &message);
        assert!(
            app.get_status_left().contains("unreadable docx archive"),
            "{}",
            app.get_status_left()
        );
        // Two projections later (catalogue-ready, settle): still shown.
        crate::apply_state(&app, &state);
        crate::apply_state(&app, &state);
        assert!(
            app.get_status_left().contains("unreadable docx archive"),
            "startup error overwritten: {}",
            app.get_status_left()
        );
        assert!(
            app.get_status_left().contains("Couldn't open"),
            "{}",
            app.get_status_left()
        );
        // Opening a real document clears it — and the rejected file is
        // not the save target before that (issue #106 semantics).
        assert_eq!(*state.save_path.borrow(), None);
        crate::replace_opened_document(
            &app,
            &state,
            PathBuf::from("good.docx"),
            crate::actions_tests::text_document("now a real document"),
        );
        assert!(
            !app.get_status_left().contains("unreadable docx archive"),
            "replaced document must clear the startup error: {}",
            app.get_status_left()
        );
    }

    #[test]
    fn inspection_failure_stops_before_import() {
        let import_called = Cell::new(false);
        let error = prepare_docx_bytes_with(
            Path::new("inspection-error.docx"),
            b"inspection fails before import",
            |_| Err("injected inspection failure".to_string()),
            |_| {
                import_called.set(true);
                Ok(WriterDocument::new("imported", "Imported"))
            },
        )
        .err()
        .expect("inspection error should be returned");
        assert_eq!(
            error,
            "inspect docx inspection-error.docx: injected inspection failure"
        );
        assert!(
            !import_called.get(),
            "import must not run after inspection fails"
        );
    }

    #[test]
    fn insert_chart_reports_clipboard_error_detail_without_mutating_document() {
        let _clipboard = MockClipboardGuard::new();
        let dialogs = Rc::new(loom_desktop::ScriptedFileDialogs::new([], [None]));
        let document = crate::actions_tests::text_document("Chart baseline");
        let (app, state) = crate::actions_tests::test_state(document, dialogs);
        let before = state.current.borrow().clone();
        let undo_before = state.history.borrow().undo_len();
        let redo_before = state.history.borrow().redo_len();

        loom_clipboard::set_mock_clipboard_fails(true);
        let inserted = insert_chart_from_clipboard(&app, &state);

        assert!(!inserted);
        assert_eq!(
            app.get_status_left().as_str(),
            "Clipboard unavailable: Clipboard is unavailable"
        );
        assert_eq!(*state.current.borrow(), before);
        assert_eq!(
            (
                state.history.borrow().undo_len(),
                state.history.borrow().redo_len()
            ),
            (undo_before, redo_before)
        );
    }
}
