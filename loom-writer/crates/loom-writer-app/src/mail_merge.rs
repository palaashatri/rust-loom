//! "Mail Merge": pick a CSV, pick a file name, and get one Word document per
//! record beside it. The merge itself lives in `loom_writer_core`.

use std::path::{Path, PathBuf};
use std::rc::Rc;

use loom_command::{CommandInvocation, InvocationSource};
use loom_desktop::{FileFilter, OpenFileRequest, SaveFileRequest};
use loom_writer_core::{export_docx, merge_records, WriterDocument};
use slint::ComponentHandle;

use super::{docx_export, initial_directory, GuiState, WriterApp};

pub(crate) const COMMAND_ID: &str = "file.mail_merge";

/// Writes `name-1.docx`, `name-2.docx`, … next to `base`. Existing files are
/// never replaced: the dialog only confirmed `base` itself.
fn merge_to_files(doc: &WriterDocument, csv: &Path, base: &Path) -> Result<Vec<PathBuf>, String> {
    let data =
        std::fs::read_to_string(csv).map_err(|error| format!("read {}: {error}", csv.display()))?;
    let merged = merge_records(doc, &data)?;
    let stem = base
        .file_stem()
        .ok_or("choose a file name")?
        .to_string_lossy()
        .into_owned();
    let targets: Vec<PathBuf> = (1..=merged.len())
        .map(|number| base.with_file_name(format!("{stem}-{number}.docx")))
        .collect();
    if let Some(taken) = targets.iter().find(|path| path.exists()) {
        return Err(format!("{} already exists", taken.display()));
    }
    let mut outputs = Vec::with_capacity(merged.len());
    for (document, path) in merged.iter().zip(&targets) {
        let export = export_docx(document).map_err(|error| error.to_string())?;
        outputs.push((path.clone(), export.bytes));
    }
    commit_all(&outputs)
}

/// Commits every output as a new file, or none of them. A failure removes the
/// outputs this call already wrote, so a retry under the same name succeeds. Any
/// output that cannot be removed is named in the error, with the protection status
/// of the source.
fn commit_all(outputs: &[(PathBuf, Vec<u8>)]) -> Result<Vec<PathBuf>, String> {
    let mut committed: Vec<PathBuf> = Vec::new();
    for (path, bytes) in outputs {
        if let Err(error) = commit_new(path, bytes) {
            return Err(rollback(&committed, &error));
        }
        committed.push(path.clone());
    }
    Ok(committed)
}

fn rollback(committed: &[PathBuf], error: &str) -> String {
    let kept: Vec<String> = committed
        .iter()
        .filter(|path| std::fs::remove_file(path).is_err() && path.exists())
        .map(|path| path.display().to_string())
        .collect();
    if kept.is_empty() {
        format!("{error}; no merged document was kept")
    } else {
        crate::protection::unprotected(format!(
            "{error}; {} merged document(s) were written before the failure and remain: {}. \
             Move or delete them before merging again",
            kept.len(),
            kept.join(", ")
        ))
    }
}

/// Create `path` with `bytes` only if nothing is there. The bytes go to a
/// temporary sibling first, which is then hard-linked to `path`: the link fails
/// when `path` exists, so a file created since the check is never replaced.
fn commit_new(path: &Path, bytes: &[u8]) -> Result<(), String> {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let sequence = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let name = path
        .file_name()
        .ok_or("choose a file name")?
        .to_string_lossy();
    let staging = path.with_file_name(format!(
        ".{name}.merge-{}-{sequence}.tmp",
        std::process::id()
    ));
    loom_storage::atomic_write(&staging, bytes)
        .map_err(|error| format!("write {}: {error}", staging.display()))?;
    let linked = std::fs::hard_link(&staging, path);
    let _ = std::fs::remove_file(&staging);
    linked.map_err(|error| match error.kind() {
        std::io::ErrorKind::AlreadyExists => format!("{} already exists", path.display()),
        _ => format!("write {}: {error}", path.display()),
    })
}

fn run(state: &GuiState) -> Result<String, String> {
    let directory = initial_directory(state.save_path.borrow().as_deref());
    let data = OpenFileRequest {
        title: "Mail Merge: choose the data file".into(),
        initial_directory: directory.clone(),
        suggested_name: None,
        filters: vec![FileFilter::new("CSV data", ["csv"]).map_err(|e| e.to_string())?],
    };
    let Some(csv) = state.dialogs.open_file(&data).map_err(|e| e.to_string())? else {
        return Ok("Mail merge cancelled".into());
    };
    let title = state.current.borrow().title.clone();
    let save = SaveFileRequest {
        title: "Mail Merge: name the merged documents".into(),
        initial_directory: directory,
        suggested_name: Some(format!("{}.docx", docx_export::file_stem(&title))),
        filters: vec![FileFilter::new("Word document", ["docx"]).map_err(|e| e.to_string())?],
    };
    let Some(base) = state.dialogs.save_file(&save).map_err(|e| e.to_string())? else {
        return Ok("Mail merge cancelled".into());
    };
    let written = merge_to_files(&state.current.borrow(), &csv, &base)?;
    let folder = base.parent().unwrap_or(Path::new("."));
    Ok(crate::protection::unprotected(format!(
        "Merged {} documents into {}",
        written.len(),
        folder.display()
    )))
}

/// Connect the mail-merge callback.
pub(crate) fn wire(app: &WriterApp, state: &Rc<GuiState>) {
    let (state, weak) = (state.clone(), app.as_weak());
    app.on_mail_merge(move || {
        let Some(app) = weak.upgrade() else { return };
        let allowed = state
            .registry
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .invoke(&CommandInvocation::new(COMMAND_ID, InvocationSource::Menu));
        if allowed.is_err() {
            app.set_status_right("Add content before running a mail merge".into());
            return;
        }
        let status = run(&state).unwrap_or_else(|error| format!("Mail merge failed: {error}"));
        app.set_status_left(status.into());
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merged_files_are_numbered_and_never_replace_others() {
        let dir = std::env::temp_dir().join(format!("loom-writer-merge-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let csv = dir.join("people.csv");
        std::fs::write(&csv, "name\nAnn\nBo\n").expect("csv");
        let mut doc = WriterDocument::new("letter", "Letter");
        doc.blocks = vec![loom_writer_core::RichBlock::new(
            1,
            "paragraph",
            "Hi {{name}}",
        )];

        let base = dir.join("letter.docx");
        let written = merge_to_files(&doc, &csv, &base).expect("merge");
        assert_eq!(
            written,
            [dir.join("letter-1.docx"), dir.join("letter-2.docx")]
        );
        assert!(merge_to_files(&doc, &csv, &base).is_err(), "no overwrite");
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn a_file_created_after_the_check_is_never_replaced() {
        let dir = std::env::temp_dir().join(format!("loom-merge-race-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let taken = dir.join("late.docx");
        std::fs::write(&taken, b"someone else's work").expect("existing file");

        let error = commit_new(&taken, b"merged").expect_err("no-replace commit");
        assert!(error.contains("already exists"), "{error}");
        assert_eq!(std::fs::read(&taken).expect("read"), b"someone else's work");
        let leftovers = std::fs::read_dir(&dir).expect("list").count();
        assert_eq!(leftovers, 1, "no staging file is left behind");
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn a_failed_batch_removes_the_outputs_it_wrote() {
        let dir = std::env::temp_dir().join(format!("loom-merge-batch-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let first = dir.join("letter-1.docx");
        let second = dir.join("letter-2.docx");
        std::fs::write(&second, b"taken").expect("collision");
        let outputs = [
            (first.clone(), b"one".to_vec()),
            (second.clone(), b"two".to_vec()),
        ];

        let error = commit_all(&outputs).expect_err("second output collides");
        assert!(error.contains("already exists"), "{error}");
        assert!(error.contains("no merged document was kept"), "{error}");
        assert!(!first.exists(), "the first output was rolled back");
        assert_eq!(std::fs::read(&second).expect("read"), b"taken");

        // With the collision gone, the same names merge cleanly.
        std::fs::remove_file(&second).expect("clear collision");
        assert_eq!(commit_all(&outputs).expect("retry").len(), 2);
        std::fs::remove_dir_all(dir).ok();
    }
}
