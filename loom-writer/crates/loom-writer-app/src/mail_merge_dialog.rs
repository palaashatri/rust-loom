//! The Mail Merge dialog: choose a CSV data file, insert its field names into the
//! document, preview each merged record, and write one Word document per record.
//! The merge itself is in `mail_merge` and `loom_writer_core`.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use loom_command::{CommandInvocation, InvocationSource};
use loom_desktop::{FileFilter, OpenFileRequest, SaveFileRequest};
use loom_writer_core::{describe_data, merged_record_text, MergeData};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use crate::mail_merge::{self, COMMAND_ID};
use crate::{
    apply_with_history, clipboard_actions, docx_export, initial_directory, GuiState, HistoryKind,
    MailMergeState, WriterApp,
};

/// The data file the dialog has chosen and the record it previews.
#[derive(Default)]
struct Session {
    source: Option<Source>,
    /// Zero-based index of the record in the preview.
    record: usize,
}

struct Source {
    path: PathBuf,
    text: String,
    data: MergeData,
}

type Shared = Rc<RefCell<Session>>;

/// Connects the dialog and the Mail Merge command to the document.
pub(crate) fn register(app: &WriterApp, state: &Rc<GuiState>) {
    let session: Shared = Rc::new(RefCell::new(Session::default()));
    {
        let (state, session, weak) = (state.clone(), session.clone(), app.as_weak());
        app.on_mail_merge(move || {
            if let Some(app) = weak.upgrade() {
                open_dialog(&app, &state, &session);
            }
        });
    }
    let global = app.global::<MailMergeState>();
    {
        let (state, session, weak) = (state.clone(), session.clone(), app.as_weak());
        global.on_open_dialog(move || {
            if let Some(app) = weak.upgrade() {
                open_dialog(&app, &state, &session);
            }
        });
    }
    {
        let (state, session, weak) = (state.clone(), session.clone(), app.as_weak());
        global.on_choose_source(move || {
            if let Some(app) = weak.upgrade() {
                choose_source(&app, &state, &session);
            }
        });
    }
    {
        let (state, session, weak) = (state.clone(), session.clone(), app.as_weak());
        global.on_insert_field(move |name| {
            if let Some(app) = weak.upgrade() {
                insert_field(&app, &state, &session, name.as_str());
            }
        });
    }
    {
        let (state, session, weak) = (state.clone(), session.clone(), app.as_weak());
        global.on_previous_record(move || {
            if let Some(app) = weak.upgrade() {
                step_record(&app, &state, &session, false);
            }
        });
    }
    {
        let (state, session, weak) = (state.clone(), session.clone(), app.as_weak());
        global.on_next_record(move || {
            if let Some(app) = weak.upgrade() {
                step_record(&app, &state, &session, true);
            }
        });
    }
    {
        let (state, session, weak) = (state.clone(), session.clone(), app.as_weak());
        global.on_create_documents(move || {
            if let Some(app) = weak.upgrade() {
                create_documents(&app, &state, &session);
            }
        });
    }
    {
        let weak = app.as_weak();
        global.on_close_dialog(move || {
            if let Some(app) = weak.upgrade() {
                close(&app);
            }
        });
    }
}

fn open_dialog(app: &WriterApp, state: &GuiState, session: &Shared) {
    let allowed = state
        .registry
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .invoke(&CommandInvocation::new(COMMAND_ID, InvocationSource::Menu));
    if allowed.is_err() {
        app.set_status_right("Add content before running a mail merge".into());
        return;
    }
    let global = app.global::<MailMergeState>();
    global.set_error(SharedString::new());
    show(app, state, session, None);
    global.set_open(true);
}

/// Copies the session into the dialog properties. `error` overrides the error line
/// for a failure that this refresh reports.
fn show(app: &WriterApp, state: &GuiState, session: &Shared, error: Option<String>) {
    let global = app.global::<MailMergeState>();
    let session = session.borrow();
    let mut preview = String::new();
    let mut position = 0;
    let mut problem = error.unwrap_or_default();
    match &session.source {
        None => {
            global.set_source_name(SharedString::new());
            global.set_record_count(0);
            global.set_fields(ModelRc::new(VecModel::from(Vec::<SharedString>::new())));
        }
        Some(source) => {
            global.set_source_name(
                source
                    .path
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_default()
                    .into(),
            );
            global.set_record_count(source.data.records.min(i32::MAX as usize) as i32);
            let fields: Vec<SharedString> = source.data.fields.iter().map(Into::into).collect();
            global.set_fields(ModelRc::new(VecModel::from(fields)));
            if source.data.records > 0 {
                position = (session.record + 1).min(i32::MAX as usize) as i32;
                match merged_record_text(&state.current.borrow(), &source.text, session.record) {
                    Ok(text) => preview = text,
                    Err(error) => problem = error,
                }
            }
        }
    }
    global.set_record_position(position);
    global.set_preview(preview.into());
    global.set_error(problem.into());
}

fn choose_source(app: &WriterApp, state: &GuiState, session: &Shared) {
    let request = match open_request(state) {
        Ok(request) => request,
        Err(error) => return show(app, state, session, Some(error)),
    };
    let path = match state.dialogs.open_file(&request) {
        Ok(Some(path)) => path,
        Ok(None) => return,
        Err(error) => {
            return show(
                app,
                state,
                session,
                Some(format!("Choose a data file: {error}")),
            )
        }
    };
    let loaded = std::fs::read_to_string(&path)
        .map_err(|error| format!("read {}: {error}", path.display()))
        .and_then(|text| {
            let data = describe_data(&text)?;
            Ok(Source { path, text, data })
        });
    match loaded {
        Ok(source) => {
            {
                let mut guard = session.borrow_mut();
                guard.source = Some(source);
                guard.record = 0;
            }
            show(app, state, session, None);
        }
        Err(error) => show(app, state, session, Some(error)),
    }
}

fn open_request(state: &GuiState) -> Result<OpenFileRequest, String> {
    Ok(OpenFileRequest {
        title: "Mail Merge: choose the data file".into(),
        initial_directory: initial_directory(state.save_path.borrow().as_deref()),
        suggested_name: None,
        filters: vec![FileFilter::new("CSV data", ["csv"]).map_err(|e| e.to_string())?],
    })
}

/// Inserts `{{name}}` at the caret as one undoable edit.
fn insert_field(app: &WriterApp, state: &GuiState, session: &Shared, name: &str) {
    let token = format!("{{{{{name}}}}}");
    let mut next = state.current.borrow().clone();
    if !clipboard_actions::replace_selection(&mut next, &token) {
        return show(
            app,
            state,
            session,
            Some(format!("{token} cannot be inserted at this position")),
        );
    }
    if !apply_with_history(app, state, next, HistoryKind::DocumentAction) {
        let error = app.get_status_left().to_string();
        return show(app, state, session, Some(error));
    }
    app.set_status_right(format!("Inserted {token}").into());
    show(app, state, session, None);
}

fn step_record(app: &WriterApp, state: &GuiState, session: &Shared, forward: bool) {
    {
        let mut session = session.borrow_mut();
        let Some(source) = &session.source else {
            return;
        };
        let last = source.data.records.saturating_sub(1);
        if forward && session.record < last {
            session.record += 1;
        } else if !forward && session.record > 0 {
            session.record -= 1;
        }
    }
    show(app, state, session, None);
}

fn create_documents(app: &WriterApp, state: &GuiState, session: &Shared) {
    let Some(csv) = session
        .borrow()
        .source
        .as_ref()
        .map(|source| source.path.clone())
    else {
        return show(app, state, session, Some("Choose a data file first".into()));
    };
    let title = state.current.borrow().title.clone();
    let save = SaveFileRequest {
        title: "Mail Merge: name the merged documents".into(),
        initial_directory: initial_directory(state.save_path.borrow().as_deref()),
        suggested_name: Some(format!("{}.docx", docx_export::file_stem(&title))),
        filters: match FileFilter::new("Word document", ["docx"]) {
            Ok(filter) => vec![filter],
            Err(error) => {
                return show(app, state, session, Some(error.to_string()));
            }
        },
    };
    let base = match state.dialogs.save_file(&save) {
        Ok(Some(base)) => base,
        Ok(None) => return,
        Err(error) => {
            return show(
                app,
                state,
                session,
                Some(format!("Save dialog failed: {error}")),
            )
        }
    };
    match mail_merge::merge_to_files(&state.current.borrow(), &csv, &base) {
        Ok(merged) => {
            app.set_status_left(mail_merge::merged_status(&merged, &base).into());
            close(app);
        }
        Err(error) => show(app, state, session, Some(error)),
    }
}

fn close(app: &WriterApp) {
    let global = app.global::<MailMergeState>();
    global.set_error(SharedString::new());
    global.set_open(false);
    app.invoke_focus_page();
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use loom_desktop::ScriptedFileDialogs;
    use loom_writer_core::{RichBlock, TextSelection};
    use slint::{ComponentHandle, Model};

    use crate::{actions_tests::test_state, mail_merge_dialog, MailMergeState, WriterDocument};

    /// A letter whose one paragraph merges `{{name}}` from a two-record CSV.
    fn letter_with_csv(name: &str) -> (std::path::PathBuf, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        let csv = dir.join("people.csv");
        std::fs::write(&csv, "name\nAnn\nBo\n").expect("csv");
        (dir, csv)
    }

    fn letter(text: &str) -> WriterDocument {
        let mut doc = WriterDocument::new("letter", "Letter");
        doc.blocks = vec![RichBlock::new(1, "paragraph", text)];
        doc
    }

    #[test]
    fn choosing_a_data_file_lists_its_fields_and_previews_the_first_record() {
        let (_dir, csv) = letter_with_csv("loom-mail-merge-choose");
        let dialogs = Rc::new(ScriptedFileDialogs::new([Some(csv)], []));
        let (app, state) = test_state(letter("Hi {{name}}"), dialogs);
        mail_merge_dialog::register(&app, &state);
        let global = app.global::<MailMergeState>();
        global.invoke_open_dialog();
        assert!(global.get_open());
        global.invoke_choose_source();

        assert_eq!(global.get_source_name(), "people.csv");
        assert_eq!(global.get_record_count(), 2);
        assert_eq!(global.get_fields().row_count(), 1);
        assert_eq!(global.get_record_position(), 1);
        assert_eq!(global.get_preview(), "Hi Ann");
        assert!(global.get_error().is_empty());
    }

    #[test]
    fn next_and_previous_move_through_records_and_stop_at_the_ends() {
        let (_dir, csv) = letter_with_csv("loom-mail-merge-step");
        let dialogs = Rc::new(ScriptedFileDialogs::new([Some(csv)], []));
        let (app, state) = test_state(letter("Hi {{name}}"), dialogs);
        mail_merge_dialog::register(&app, &state);
        let global = app.global::<MailMergeState>();
        global.invoke_open_dialog();
        global.invoke_choose_source();

        global.invoke_previous_record();
        assert_eq!(
            global.get_record_position(),
            1,
            "no record before the first"
        );
        global.invoke_next_record();
        assert_eq!(global.get_preview(), "Hi Bo");
        assert_eq!(global.get_record_position(), 2);
        global.invoke_next_record();
        assert_eq!(global.get_record_position(), 2, "no record after the last");
        global.invoke_previous_record();
        assert_eq!(global.get_preview(), "Hi Ann");
    }

    #[test]
    fn inserting_a_field_is_one_undoable_edit_at_the_caret() {
        let mut doc = letter("Dear ");
        doc.set_selection(TextSelection::caret("Dear ".len()));
        let (app, state) = test_state(doc, Rc::new(ScriptedFileDialogs::new([], [])));
        mail_merge_dialog::register(&app, &state);
        let global = app.global::<MailMergeState>();
        global.invoke_open_dialog();
        global.invoke_insert_field("name".into());

        assert_eq!(state.current.borrow().editor_text(), "Dear {{name}}");
        assert_eq!(state.history.borrow().undo_len(), 1);
        assert!(global.get_error().is_empty());
    }

    #[test]
    fn a_data_file_without_records_shows_the_reason_and_keeps_the_dialog_open() {
        let dir = std::env::temp_dir().join(format!("loom-mail-merge-bad-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        let csv = dir.join("empty.csv");
        std::fs::write(&csv, "name\n").expect("csv");
        let dialogs = Rc::new(ScriptedFileDialogs::new([Some(csv)], []));
        let (app, state) = test_state(letter("Hi {{name}}"), dialogs);
        mail_merge_dialog::register(&app, &state);
        let global = app.global::<MailMergeState>();
        global.invoke_open_dialog();
        global.invoke_choose_source();

        assert!(global.get_open());
        assert!(
            global.get_error().contains("at least one record"),
            "{}",
            global.get_error()
        );
        assert_eq!(global.get_record_count(), 0);
    }

    #[test]
    fn creating_documents_writes_one_file_per_record_and_closes_the_dialog() {
        let (dir, csv) = letter_with_csv("loom-mail-merge-create");
        let base = dir.join("letter.docx");
        let dialogs = Rc::new(ScriptedFileDialogs::new([Some(csv)], [Some(base)]));
        let (app, state) = test_state(letter("Hi {{name}}"), dialogs);
        mail_merge_dialog::register(&app, &state);
        let global = app.global::<MailMergeState>();
        global.invoke_open_dialog();
        global.invoke_choose_source();
        global.invoke_create_documents();

        assert!(dir.join("letter-1.docx").exists());
        assert!(dir.join("letter-2.docx").exists());
        assert!(!global.get_open());
        assert!(app
            .get_status_left()
            .to_string()
            .starts_with("Merged 2 documents"));
    }

    #[test]
    fn cancelling_the_save_keeps_the_dialog_and_writes_nothing() {
        let (dir, csv) = letter_with_csv("loom-mail-merge-cancel");
        let dialogs = Rc::new(ScriptedFileDialogs::new([Some(csv)], [None]));
        let (app, state) = test_state(letter("Hi {{name}}"), dialogs);
        mail_merge_dialog::register(&app, &state);
        let global = app.global::<MailMergeState>();
        global.invoke_open_dialog();
        global.invoke_choose_source();
        global.invoke_create_documents();

        assert!(global.get_open());
        assert!(!dir.join("letter-1.docx").exists());
        assert!(global.get_error().is_empty());
    }
}
