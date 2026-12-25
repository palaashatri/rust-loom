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
) -> Result<ExportOutputSummary, String> {
    if last_revision != operation.target_revision {
        return Err(format!(
            "revision {} is unavailable; worker is at revision {last_revision}",
            operation.target_revision
        ));
    }
    match operation.format {
        ExportFormat::Csv => {
            let sheet = sheets
                .get(active_sheet)
                .ok_or_else(|| format!("active sheet {} is unavailable", active_sheet + 1))?;
            let csv = crate::workbook_io::csv_file_bytes(sheet);
            loom_storage::atomic_write(&operation.path, &csv)
                .map_err(|error| format!("CSV write failed: {error}"))?;
            Ok(ExportOutputSummary::Csv {
                sheet_name: sheet.name.clone(),
            })
        }
        ExportFormat::Xlsx => {
            let (bytes, warnings) = loom_sheets_core::export_xlsx_sheets_with_warnings(sheets)
                .map_err(|error| format!("XLSX generation failed: {error}"))?;
            loom_storage::atomic_write(&operation.path, &bytes)
                .map_err(|error| format!("XLSX write failed: {error}"))?;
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
            loom_storage::atomic_write(&operation.path, &bytes)
                .map_err(|error| format!("PDF write failed: {error}"))?;
            Ok(ExportOutputSummary::Pdf {
                sheet_name: sheet.name.clone(),
            })
        }
    }
}
