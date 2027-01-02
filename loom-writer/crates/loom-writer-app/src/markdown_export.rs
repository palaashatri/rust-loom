//! "Export Markdown" and "Export EPUB": the save dialog, the write and the
//! status messages. The conversions live in `loom_writer_core`.

use std::path::{Path, PathBuf};
use std::rc::Rc;

use loom_command::{CommandInvocation, InvocationSource};
use loom_desktop::{FileFilter, SaveFileRequest};
use loom_writer_core::{export_epub, WriterDocument};
use slint::{ComponentHandle, SharedString};

use super::{docx_export, initial_directory, GuiState, WriterApp};

/// Command id shared by the menu, palette and toolbar surfaces.
pub(crate) const COMMAND_ID: &str = "file.export_md";

/// Command id of the EPUB export.
pub(crate) const EPUB_COMMAND_ID: &str = "file.export_epub";

/// The bytes of one export, and what the format left out of the document.
type Rendered = Result<(Vec<u8>, Vec<String>), String>;

/// One plain-text-named export format: everything that differs between them.
struct Format {
    command: &'static str,
    name: &'static str,
    extension: &'static str,
    render: fn(&WriterDocument) -> Rendered,
}

const MARKDOWN: Format = Format {
    command: COMMAND_ID,
    name: "Markdown",
    extension: "md",
    render: |doc| Ok((doc.to_markdown().into_bytes(), Vec::new())),
};

const EPUB: Format = Format {
    command: EPUB_COMMAND_ID,
    name: "EPUB",
    extension: "epub",
    render: |doc| {
        let export = export_epub(doc).map_err(|error| error.to_string())?;
        Ok((export.bytes, export.omitted))
    },
};

/// File name offered by the save dialog: the document title made safe for a
/// file system, with the format's extension.
fn suggested_name(title: &str, format: &Format) -> String {
    format!("{}.{}", docx_export::file_stem(title), format.extension)
}

fn export_request(state: &GuiState, format: &Format) -> Result<SaveFileRequest, String> {
    let filter = FileFilter::new(format.name, [format.extension]).map_err(|e| e.to_string())?;
    Ok(SaveFileRequest {
        title: format!("Export Loom Writer {}", format.name),
        initial_directory: initial_directory(state.save_path.borrow().as_deref()),
        suggested_name: Some(suggested_name(&state.current.borrow().title, format)),
        filters: vec![filter],
    })
}

/// Writes `doc` to `path` (adding the extension when the user typed none) and
/// returns the path written with what the format left out.
fn export_file(
    path: &Path,
    doc: &WriterDocument,
    format: &Format,
) -> Result<(PathBuf, Vec<String>), String> {
    if path.as_os_str().is_empty() || path.file_name().is_none() {
        return Err(format!("{} destination is empty", format.name));
    }
    let path = if path.extension().is_none() {
        path.with_extension(format.extension)
    } else {
        path.to_path_buf()
    };
    let (bytes, omitted) = (format.render)(doc)?;
    loom_storage::atomic_write(&path, &bytes)
        .map_err(|error| format!("atomic write {}: {error}", path.display()))?;
    Ok((path, omitted))
}

fn run(app: &WriterApp, state: &GuiState, format: &Format) {
    let allowed = state
        .registry
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .invoke(&CommandInvocation::new(
            format.command,
            InvocationSource::Toolbar,
        ));
    if allowed.is_err() {
        app.set_status_right(format!("Add content before exporting {}", format.name).into());
        return;
    }
    let request = match export_request(state, format) {
        Ok(request) => request,
        Err(error) => {
            app.set_status_left(SharedString::from(format!("Export failed: {error}")));
            return;
        }
    };
    let status = match state.dialogs.save_file(&request) {
        Ok(Some(path)) => match export_file(&path, &state.current.borrow(), format) {
            Ok((path, omitted)) => {
                let status = format!("Exported {}", path.display());
                crate::protection::unprotected(with_omissions(status, &omitted))
            }
            Err(error) => format!("Export failed: {error}"),
        },
        Ok(None) => "Export cancelled".into(),
        Err(error) => format!("Export dialog failed: {error}"),
    };
    app.set_status_left(status.into());
}

/// The status line with what the export left out, so nothing is lost silently.
fn with_omissions(status: String, omitted: &[String]) -> String {
    if omitted.is_empty() {
        status
    } else {
        format!(
            "{status}. Not carried into this format: {}",
            omitted.join("; ")
        )
    }
}

/// Connect both export callbacks.
pub(crate) fn wire(app: &WriterApp, state: &Rc<GuiState>) {
    let (shared, weak) = (state.clone(), app.as_weak());
    app.on_export_markdown(move || {
        if let Some(app) = weak.upgrade() {
            run(&app, &shared, &MARKDOWN);
        }
    });
    let (shared, weak) = (state.clone(), app.as_weak());
    app.on_export_epub(move || {
        if let Some(app) = weak.upgrade() {
            run(&app, &shared, &EPUB);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_epub_export_names_what_it_could_not_carry() {
        let mut doc = WriterDocument::new("draft", "Draft");
        doc.header_footer.footer_text = "Page footer".into();
        let dir = std::env::temp_dir().join(format!("loom-epub-omit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");

        let (path, omitted) = export_file(&dir.join("draft.epub"), &doc, &EPUB).expect("export");
        assert_eq!(path, dir.join("draft.epub"));
        assert_eq!(omitted, ["headers, footers and watermark text"]);
        let status = with_omissions("Exported draft.epub".into(), &omitted);
        assert_eq!(
            status,
            "Exported draft.epub. Not carried into this format: headers, footers and watermark text"
        );
        assert_eq!(with_omissions("Exported x".into(), &[]), "Exported x");
    }
}
