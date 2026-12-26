//! Worker-side export writes: the workbook snapshot at the worker's accepted
//! revision, written to the export target. Moved out of `workbook_worker.rs`
//! to keep that file under its size budget.

use loom_sheets_core::Sheet;

use crate::export_operations::{ExportFormat, ExportOperation, ExportOutputSummary};

pub(super) fn export_at_revision(
    sheets: &[Sheet],
    active_sheet: usize,
    last_revision: u64,
    operation: &ExportOperation,
    password: Option<&str>,
) -> Result<ExportOutputSummary, String> {
    if last_revision != operation.target_revision {
        return Err(format!(
            "revision {} is unavailable; worker is at revision {last_revision}",
            operation.target_revision
        ));
    }
    if let Some(password) = password {
        // The sealed write replaces the destination without reading it, so it
        // works on a file the user can write but not read.
        if operation.format != ExportFormat::Xlsx {
            return Err(format!(
                "{} export is off for a password-protected workbook: it would store the contents unencrypted",
                operation.format.label()
            ));
        }
        let (bytes, warnings) = loom_sheets_core::xlsx::export_protected_xlsx(sheets, password)
            .map_err(|error| format!("XLSX generation failed: {error}"))?;
        loom_storage::atomic_write(&operation.path, &bytes)
            .map_err(|error| format!("XLSX write failed: {error}"))?;
        return Ok(ExportOutputSummary::Xlsx {
            sheet_count: sheets.len(),
            warnings: warnings.into_iter().map(|w| w.to_string()).collect(),
        });
    }
    // Plain writes must never replace a password-protected file.
    inspect_plain_target(&operation.path)?;
    match operation.format {
        ExportFormat::Csv => {
            let sheet = sheets
                .get(active_sheet)
                .ok_or_else(|| format!("active sheet {} is unavailable", active_sheet + 1))?;
            let csv = crate::workbook_io::csv_file_bytes(sheet);
            write_plain(&operation.path, &csv, "CSV")?;
            Ok(ExportOutputSummary::Csv {
                sheet_name: sheet.name.clone(),
            })
        }
        ExportFormat::Xlsx => {
            let (bytes, warnings) = loom_sheets_core::export_xlsx_sheets_with_warnings(sheets)
                .map_err(|error| format!("XLSX generation failed: {error}"))?;
            write_plain(&operation.path, &bytes, "XLSX")?;
            Ok(ExportOutputSummary::Xlsx {
                sheet_count: sheets.len(),
                warnings: warnings.into_iter().map(|w| w.to_string()).collect(),
            })
        }
        ExportFormat::Pdf => {
            let sheet = sheets
                .get(active_sheet)
                .ok_or_else(|| format!("active sheet {} is unavailable", active_sheet + 1))?;
            let bytes = loom_sheets_core::export_workbook_sheet_pdf(sheets, active_sheet);
            write_plain(&operation.path, &bytes, "PDF")?;
            Ok(ExportOutputSummary::Pdf {
                sheet_name: sheet.name.clone(),
            })
        }
    }
}

/// A plain export may replace only a missing file or a regular file. The
/// metadata is read without opening the path, so a named pipe cannot block the
/// worker here; the storage layer opens the destination without blocking too.
fn inspect_plain_target(path: &std::path::Path) -> Result<(), String> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() => Ok(()),
        Ok(_) => Err(format!(
            "{} is not a regular file; a plain export cannot replace it",
            path.display()
        )),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(format!(
            "{} could not be inspected before a plain export: {error}",
            path.display()
        )),
    }
}

/// Write a plain export. The storage layer checks the file it is about to
/// replace, after the new contents are written, and refuses a sealed one.
fn write_plain(path: &std::path::Path, bytes: &[u8], label: &str) -> Result<(), String> {
    loom_storage::atomic_write_guarded(path, bytes, |current| match current {
        Some(existing) if loom_package::protect::is_encrypted(existing) => Err(format!(
            "{} is password-protected; choose another name, or open it with its password first",
            path.display()
        )),
        _ => Ok(()),
    })
    .map_err(|error| format!("{label} write failed: {error}"))
}
