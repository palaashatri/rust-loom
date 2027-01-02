//! Workbook construction, templates, persistence, and recovery for Sheets.

use std::path::Path;

use loom_package::manifest::{json as pkg_json, Checksum, Manifest, ManifestEntry};
use loom_package::{MimeType, PackageArchive, PackageKind, SchemaVersion};
use loom_sheets_core::{
    from_csv_sniffed, import_xlsx_sheets, sheet_from_json, workbook_from_json, workbook_to_json,
    ChartKind, Sheet, SheetChart, XlsxImportWarning,
};

use crate::assets;

/// The first tab of a new workbook. The document is called "Untitled" in the
/// title bar; the tab is a sheet, so it carries its own name.
pub(crate) const BLANK_SHEET_NAME: &str = "Sheet 1";

pub(crate) fn blank_sheet() -> Sheet {
    Sheet::new(BLANK_SHEET_NAME)
}

/// UTF-8 byte order mark. Excel reads a CSV as the system code page unless the
/// file starts with it, so every CSV export writes it.
const UTF8_BOM: [u8; 3] = [0xEF, 0xBB, 0xBF];

/// True when a stored or recovered workbook is nothing but an untouched starter:
/// the blank first tab (named "Untitled" by earlier builds) or the example.
/// Nothing the user did is in it, so there is nothing to recover.
pub(crate) fn is_untouched_starter(file: &loom_sheets_core::persistence::WorkbookFile) -> bool {
    let [sheet] = file.sheets.as_slice() else {
        return false;
    };
    let mut candidate = sheet.clone();
    if candidate.name == "Untitled" {
        candidate.name = BLANK_SHEET_NAME.to_string();
    }
    let candidate_json = workbook_to_json(std::slice::from_ref(&candidate), 0);
    [blank_sheet(), starter_workbook()]
        .iter()
        .any(|starter| workbook_to_json(std::slice::from_ref(starter), 0) == candidate_json)
}

/// The bytes of a CSV export of the active sheet: the byte order mark, then
/// the formula-preserving text.
pub(crate) fn csv_file_bytes(sheet: &Sheet) -> Vec<u8> {
    let text = loom_sheets_core::to_csv_with_formulas(sheet);
    let mut bytes = Vec::with_capacity(UTF8_BOM.len() + text.len());
    bytes.extend_from_slice(&UTF8_BOM);
    bytes.extend_from_slice(text.as_bytes());
    bytes
}

/// A small, editable budget workbook used by explicit example/smoke captures.
/// Every amount has the same unit so the formulas show a trustworthy result.
pub(crate) fn starter_workbook() -> Sheet {
    let mut sheet = Sheet::new("Example Budget");
    for (c, v) in [
        ("A1", "Item"),
        ("A2", "Rent"),
        ("A3", "Food"),
        ("A4", "Transport"),
        ("A5", "Total"),
        ("A6", "Average"),
        ("B1", "Amount (USD/month)"),
        ("B2", "1200"),
        ("B3", "450"),
        ("B4", "150"),
        ("B5", "=SUM(B2:B4)"),
        ("B6", "=AVERAGE(B2:B4)"),
        ("C1", "Period"),
        ("C2", "Monthly"),
        ("C3", "Monthly"),
        ("C4", "Monthly"),
    ] {
        sheet.set_str(c, v);
    }
    // Keep the example's complete unit label visible without manual resizing.
    sheet.set_col_width(1, 190.0);
    // Real bold formatting, so the header row and totals read as such without
    // the grid guessing that row 1 is always a header.
    for cell in ["A1", "B1", "C1", "A5", "B5"] {
        if let Some(cell) = loom_sheets_core::CellRef::parse(cell) {
            let mut style = sheet.cell_style(cell);
            style.bold = true;
            sheet.set_cell_style(cell, style);
        }
    }
    sheet
}

/// Build the workbook for a template-chooser card index. Every advertised
/// card (0-26) produces its named sheet with live formulas; unknown indices
/// fall back to a blank sheet.
pub(crate) fn template_sheet(idx: i32) -> Sheet {
    if let Some(sheet) = crate::template_catalog::catalog_template_sheet(idx) {
        return sheet;
    }
    match idx {
        // `MonthlyBudgetPreview` leads with a donut; the created sheet
        // must carry that chart over the Projected column (#92).
        1 => {
            let mut sheet = seeded_sheet(
                "Monthly Budget",
                &[
                    ("A1", "Category"),
                    ("B1", "Projected"),
                    ("C1", "Actual"),
                    ("A2", "Housing"),
                    ("B2", "1200"),
                    ("C2", "1200"),
                    ("A3", "Food"),
                    ("B3", "400"),
                    ("C3", "450"),
                    ("A4", "Total"),
                    ("B4", "=SUM(B2:B3)"),
                    ("C4", "=SUM(C2:C3)"),
                ],
            );
            sheet.chart = Some(SheetChart {
                kind: ChartKind::Donut,
                title: "Projected".to_string(),
                cat_col: 0,
                val_col: 1,
                extra_val_cols: Vec::new(),
                start_row: 1,
                end_row: Some(2),
                series_name: "Projected".to_string(),
                show_legend: true,
                x_axis_label: "Category".to_string(),
                y_axis_label: "Projected".to_string(),
                bounds: None,
            });
            sheet
        }
        // `InvoicePreview` shows a total chip under the line items; the
        // created invoice must total its Amount column (#92).
        2 => seeded_sheet(
            "Invoice",
            &[
                ("A1", "Description"),
                ("B1", "Hours"),
                ("C1", "Rate"),
                ("D1", "Amount"),
                ("A2", "Design Work"),
                ("B2", "20"),
                ("C2", "85"),
                ("D2", "=B2*C2"),
                ("A3", "Total"),
                ("D3", "=D2"),
            ],
        ),
        3 => seeded_sheet(
            "Checklist",
            &[
                ("A1", "Task"),
                ("B1", "Done"),
                ("A2", "Review budget"),
                ("B2", "x"),
                ("A3", "Pay rent"),
                ("B3", "x"),
                ("A4", "Book flights"),
                ("B4", ""),
                ("A5", "Call bank"),
                ("B5", ""),
                ("A7", "Done"),
                ("B7", "=COUNTIF(B2:B5, \"x\")"),
                ("A8", "Total"),
                ("B8", "=COUNTA(A2:A5)"),
            ],
        ),
        // `TableChartPreview` draws bars over the table; the created
        // sheet must carry a bar chart over Revenue (#92).
        4 => {
            let mut sheet = seeded_sheet(
                "Table and Chart",
                &[
                    ("A1", "Quarter"),
                    ("B1", "Revenue"),
                    ("C1", "Expenses"),
                    ("A2", "Q1"),
                    ("B2", "15000"),
                    ("C2", "9200"),
                    ("A3", "Q2"),
                    ("B3", "18500"),
                    ("C3", "11000"),
                    ("A4", "Total"),
                    ("B4", "=SUM(B2:B3)"),
                    ("C4", "=SUM(C2:C3)"),
                ],
            );
            sheet.chart = Some(SheetChart {
                kind: ChartKind::Bar,
                title: "Revenue".to_string(),
                cat_col: 0,
                val_col: 1,
                extra_val_cols: Vec::new(),
                start_row: 1,
                end_row: Some(2),
                series_name: "Revenue".to_string(),
                show_legend: true,
                x_axis_label: "Quarter".to_string(),
                y_axis_label: "Revenue".to_string(),
                bounds: None,
            });
            sheet
        }
        // `PivotPreview` promises a headed category summary. The detail
        // table already had Total and Food subtotals; complete the
        // summary for every category with SUMIF subtotals (#92).
        5 => seeded_sheet(
            "Expense Summary",
            &[
                ("A1", "Category"),
                ("B1", "Amount"),
                ("A2", "Food"),
                ("B2", "320"),
                ("A3", "Travel"),
                ("B3", "150"),
                ("A4", "Food"),
                ("B4", "85"),
                ("A5", "Utilities"),
                ("B5", "120"),
                ("A7", "Total"),
                ("B7", "=SUM(B2:B5)"),
                ("A8", "Food total"),
                ("B8", "=SUMIF(A2:A5, \"Food\", B2:B5)"),
                ("A9", "Travel total"),
                ("B9", "=SUMIF(A2:A5, \"Travel\", B2:B5)"),
                ("A10", "Utilities total"),
                ("B10", "=SUMIF(A2:A5, \"Utilities\", B2:B5)"),
            ],
        ),
        // The card preview (`ChartingPreview`) shows a bar chart, so the
        // created sheet must carry one; previously it was a bare table
        // (#92). Rows 1..=4 are the Jan..Apr data rows (0-based).
        6 => {
            let mut sheet = seeded_sheet(
                "Sales Chart",
                &[
                    ("A1", "Month"),
                    ("B1", "Sales"),
                    ("A2", "Jan"),
                    ("B2", "4200"),
                    ("A3", "Feb"),
                    ("B3", "5100"),
                    ("A4", "Mar"),
                    ("B4", "4800"),
                    ("A5", "Apr"),
                    ("B5", "6300"),
                    ("A6", "Total"),
                    ("B6", "=SUM(B2:B5)"),
                ],
            );
            sheet.chart = Some(SheetChart {
                kind: ChartKind::Bar,
                title: "Sales".to_string(),
                cat_col: 0,
                val_col: 1,
                extra_val_cols: Vec::new(),
                start_row: 1,
                end_row: Some(4),
                series_name: "Sales".to_string(),
                show_legend: true,
                x_axis_label: "Month".to_string(),
                y_axis_label: "Sales".to_string(),
                bounds: None,
            });
            sheet
        }
        // `BudgetPreview` leads with a donut; the created sheet must
        // carry that chart over the Budget column (#92).
        7 => {
            let mut sheet = seeded_sheet(
                "Budget",
                &[
                    ("A1", "Category"),
                    ("B1", "Budget"),
                    ("C1", "Spent"),
                    ("A2", "Housing"),
                    ("B2", "1500"),
                    ("C2", "1500"),
                    ("A3", "Food"),
                    ("B3", "600"),
                    ("C3", "520"),
                    ("A4", "Total"),
                    ("B4", "=SUM(B2:B3)"),
                    ("C4", "=SUM(C2:C3)"),
                ],
            );
            sheet.chart = Some(SheetChart {
                kind: ChartKind::Donut,
                title: "Budget".to_string(),
                cat_col: 0,
                val_col: 1,
                extra_val_cols: Vec::new(),
                start_row: 1,
                end_row: Some(2),
                series_name: "Budget".to_string(),
                show_legend: true,
                x_axis_label: "Category".to_string(),
                y_axis_label: "Budget".to_string(),
                bounds: None,
            });
            sheet
        }
        // `MonthlyGoalPreview` draws bars over the goal table; the
        // created sheet must carry a bar chart over Saved (#92).
        8 => {
            let mut sheet = seeded_sheet(
                "Monthly Goal",
                &[
                    ("A1", "Goal"),
                    ("B1", "Target"),
                    ("C1", "Saved"),
                    ("D1", "Progress"),
                    ("A2", "Emergency fund"),
                    ("B2", "5000"),
                    ("C2", "3250"),
                    ("D2", "=C2/B2"),
                    ("A3", "Vacation"),
                    ("B3", "2000"),
                    ("C3", "2000"),
                    ("D3", "=C3/B3"),
                    ("A4", "Totals"),
                    ("B4", "=SUM(B2:B3)"),
                    ("C4", "=SUM(C2:C3)"),
                ],
            );
            sheet.chart = Some(SheetChart {
                kind: ChartKind::Bar,
                title: "Saved".to_string(),
                cat_col: 0,
                val_col: 2,
                extra_val_cols: Vec::new(),
                start_row: 1,
                end_row: Some(2),
                series_name: "Saved".to_string(),
                show_legend: true,
                x_axis_label: "Goal".to_string(),
                y_axis_label: "Saved".to_string(),
                bounds: None,
            });
            sheet
        }
        // `PortfolioPreview` draws an allocation bar over the holdings
        // table; the created sheet must carry that allocation as a pie
        // chart over Value (#92).
        9 => {
            let mut sheet = seeded_sheet(
                "Portfolio",
                &[
                    ("A1", "Holding"),
                    ("B1", "Shares"),
                    ("C1", "Price"),
                    ("D1", "Value"),
                    ("A2", "LOOM"),
                    ("B2", "100"),
                    ("C2", "42.5"),
                    ("D2", "=B2*C2"),
                    ("A3", "ACME"),
                    ("B3", "50"),
                    ("C3", "18"),
                    ("D3", "=B3*C3"),
                    ("A4", "Total"),
                    ("D4", "=SUM(D2:D3)"),
                ],
            );
            sheet.chart = Some(SheetChart {
                kind: ChartKind::Pie,
                title: "Allocation".to_string(),
                cat_col: 0,
                val_col: 3,
                extra_val_cols: Vec::new(),
                start_row: 1,
                end_row: Some(2),
                series_name: "Value".to_string(),
                show_legend: true,
                x_axis_label: "Holding".to_string(),
                y_axis_label: "Value".to_string(),
                bounds: None,
            });
            sheet
        }
        // `NetWorthPreview` leads with two totals cards (assets /
        // liabilities); the created sheet must contain both totals, not
        // only the asset sum and the final net worth (#92).
        10 => seeded_sheet(
            "Net Worth",
            &[
                ("A1", "Item"),
                ("B1", "Amount"),
                ("A2", "Savings"),
                ("B2", "12000"),
                ("A3", "Investments"),
                ("B3", "8500"),
                ("A4", "Total assets"),
                ("B4", "=SUM(B2:B3)"),
                ("A5", "Credit card"),
                ("B5", "1200"),
                ("A6", "Total liabilities"),
                ("B6", "=B5"),
                ("A7", "Net worth"),
                ("B7", "=B4-B6"),
            ],
        ),
        _ => blank_sheet(),
    }
}

/// Fill a named sheet from (cell, raw) pairs.
fn seeded_sheet(name: &str, cells: &[(&str, &str)]) -> Sheet {
    let mut sheet = Sheet::new(name);
    for (cell, raw) in cells {
        sheet.set_str(cell, raw);
    }
    sheet
}

/// Restore a crash-recovery payload. New snapshots use the same validated
/// package as a saved workbook, so embedded image bytes survive a source file
/// disappearing. Older builds wrote plain JSON, which remains a fallback.
pub(crate) fn restore_workbook_from_snapshot(
    payload: &[u8],
) -> Option<loom_sheets_core::persistence::WorkbookFile> {
    use loom_sheets_core::persistence::WorkbookFile;
    if let Ok(archive) = PackageArchive::from_bytes(payload) {
        if let Ok(workbook) = workbook_from_package(&archive) {
            return Some(workbook);
        }
    }
    let json = std::str::from_utf8(payload).ok()?;
    workbook_from_json(json).ok().or_else(|| {
        sheet_from_json(json).ok().map(|sheet| WorkbookFile {
            sheets: vec![sheet],
            active: 0,
        })
    })
}

pub(crate) fn load_sheet(path: &Path) -> Result<Sheet, String> {
    let workbook = load_workbook(path)?;
    Ok(workbook
        .sheets
        .get(workbook.active)
        .cloned()
        .unwrap_or_else(blank_sheet))
}

/// Load a workbook: all tabs plus the active tab index. Legacy single-sheet
/// packages (`content/sheet.json`) load as a one-tab workbook.
pub(crate) struct LoadedWorkbook {
    pub(crate) workbook: loom_sheets_core::persistence::WorkbookFile,
    pub(crate) warnings: Vec<XlsxImportWarning>,
}

pub(crate) fn load_workbook(
    path: &Path,
) -> Result<loom_sheets_core::persistence::WorkbookFile, String> {
    Ok(load_workbook_with_report(path)?.workbook)
}

pub(crate) fn load_workbook_with_report(path: &Path) -> Result<LoadedWorkbook, String> {
    let bytes = std::fs::read(path).map_err(|error| format!("read {}: {error}", path.display()))?;
    load_workbook_bytes(path, &bytes)
}

/// `load_workbook_with_report` for a file already read, so a caller that
/// inspected the bytes does not read it again. `path` names the format.
pub(crate) fn load_workbook_bytes(path: &Path, bytes: &[u8]) -> Result<LoadedWorkbook, String> {
    use loom_sheets_core::persistence::WorkbookFile;
    let extension = path
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if extension == "csv" || extension == "tsv" {
        let text = std::str::from_utf8(bytes).map_err(|e| format!("{extension} utf8: {e}"))?;
        // A .tsv names its delimiter; sniffing could pick a comma from the text.
        let sheet = if extension == "tsv" {
            let text = text.strip_prefix('\u{feff}').unwrap_or(text);
            loom_sheets_core::interop::from_csv_with_dialect("Sheet 1", text, '\t')
        } else {
            from_csv_sniffed("Sheet 1", text)
        };
        // Cells past the grid could not be shown, so the file is refused
        // rather than opened with part of it out of sight.
        if let Some((_, _, col, row)) = sheet.used_range() {
            if loom_sheets_core::CellRef::parse(&loom_sheets_core::CellRef { row, col }.to_a1())
                .is_none()
            {
                return Err(format!(
                    "{extension} has more than 1048576 rows or 16384 columns; nothing was opened"
                ));
            }
        }
        return Ok(LoadedWorkbook {
            workbook: WorkbookFile {
                sheets: vec![sheet],
                active: 0,
            },
            warnings: Vec::new(),
        });
    }
    if extension == "xlsx" || extension == "xlsm" || extension == "xls" {
        if loom_package::protect::is_encrypted(bytes) {
            return Err(format!(
                "{} is password-protected; open it with File > Open to enter its password",
                path.display()
            ));
        }
        let imported = if extension == "xls" {
            loom_sheets_core::import_xls_sheets(bytes)?
        } else {
            import_xlsx_sheets(bytes)?
        };
        if imported.sheets.is_empty() {
            return Err("xlsx workbook has no worksheets".to_string());
        }
        return Ok(LoadedWorkbook {
            workbook: WorkbookFile {
                sheets: imported.sheets,
                active: 0,
            },
            warnings: imported.warnings,
        });
    }
    let arch = PackageArchive::from_bytes(bytes).map_err(|e| format!("archive: {e}"))?;
    Ok(LoadedWorkbook {
        workbook: workbook_from_package(&arch)?,
        warnings: Vec::new(),
    })
}

pub(crate) fn save_sheet(path: &Path, sheet: &Sheet) -> Result<(), String> {
    save_workbook(path, std::slice::from_ref(sheet), 0)
}

/// Save every tab plus the active tab index as `content/workbook.json`.
pub(crate) fn save_workbook(path: &Path, sheets: &[Sheet], active: usize) -> Result<(), String> {
    let bytes = workbook_package_bytes(sheets, active)?;
    loom_storage::atomic_write(path, &bytes)
        .map_err(|error| format!("atomic write {}: {error}", path.display()))
}

/// Build the complete native workbook package in memory. Recovery snapshots
/// use this exact path so package assets, manifest checksums, and workbook
/// JSON cannot drift apart from normal saves.
pub(crate) fn workbook_package_bytes(sheets: &[Sheet], active: usize) -> Result<Vec<u8>, String> {
    if sheets.is_empty() {
        return Err("cannot save an empty workbook".to_string());
    }
    let (persisted_sheets, embedded_assets) = assets::prepare_workbook(sheets)?;
    let mut arch = PackageArchive::new();
    let json = workbook_to_json(&persisted_sheets, active);
    arch.add("content/workbook.json", json.clone().into_bytes())
        .map_err(|e| e.to_string())?;
    let title = persisted_sheets
        .get(active.min(sheets.len() - 1))
        .map(|sheet| sheet.name.clone())
        .unwrap_or_else(|| "Untitled".to_string());
    let mut entries = vec![ManifestEntry {
        path: "content/workbook.json".into(),
        mime: MimeType::parse("application/vnd.loom.sheet-content")
            .map_err(|e| format!("invalid built-in sheets MIME type: {e}"))?,
        size: json.len() as u64,
        sha256: Checksum::from_bytes(loom_package::zip::sha256(json.as_bytes())),
    }];
    for asset in embedded_assets {
        let size = asset.bytes.len() as u64;
        let sha256 = Checksum::from_bytes(loom_package::zip::sha256(&asset.bytes));
        arch.add(&asset.path, asset.bytes)
            .map_err(|e| e.to_string())?;
        entries.push(ManifestEntry {
            path: asset.path,
            mime: MimeType::parse(asset.mime)
                .map_err(|e| format!("invalid image MIME type: {e}"))?,
            size,
            sha256,
        });
    }
    let manifest = Manifest {
        schema: SchemaVersion::CURRENT,
        kind: PackageKind::Sheets,
        id: "sheets-doc".to_string(),
        title,
        app_version: env!("CARGO_PKG_VERSION").to_string(),
        entries,
    };
    let manifest_str = pkg_json::write(&manifest);
    arch.add("manifest.json", manifest_str.into_bytes())
        .map_err(|e| e.to_string())?;
    arch.to_bytes().map_err(|e| e.to_string())
}

/// Decode and validate a native workbook package, including its embedded
/// image assets. This is shared by disk loads and crash-recovery restores.
fn workbook_from_package(
    arch: &PackageArchive,
) -> Result<loom_sheets_core::persistence::WorkbookFile, String> {
    use loom_sheets_core::persistence::WorkbookFile;
    let manifest_bytes = arch
        .get("manifest.json")
        .ok_or_else(|| "missing manifest.json".to_string())?;
    let manifest_str =
        std::str::from_utf8(manifest_bytes).map_err(|_| "manifest not utf8".to_string())?;
    let manifest: Manifest =
        pkg_json::parse_manifest(manifest_str).map_err(|e| format!("manifest: {e}"))?;
    if manifest.kind != PackageKind::Sheets {
        return Err("not a Sheets workbook".to_string());
    }
    arch.validate_manifest(&manifest)
        .map_err(|e| format!("validation: {e}"))?;
    if let Some(content) = arch.get("content/workbook.json") {
        let s = std::str::from_utf8(content).map_err(|_| "workbook not utf8".to_string())?;
        let mut workbook = workbook_from_json(s).map_err(|e| format!("workbook: {e}"))?;
        assets::attach_workbook_assets(&mut workbook, arch)?;
        return Ok(workbook);
    }
    let content = arch
        .get("content/sheet.json")
        .ok_or_else(|| "missing sheet.json".to_string())?;
    let s = std::str::from_utf8(content).map_err(|_| "sheet not utf8".to_string())?;
    let sheet = sheet_from_json(s).map_err(|e| format!("sheet: {e}"))?;
    let mut workbook = WorkbookFile {
        sheets: vec![sheet],
        active: 0,
    };
    assets::attach_workbook_assets(&mut workbook, arch)?;
    Ok(workbook)
}

/// Save As names a Loom workbook with `.loomtable`: the chosen name gets the
/// extension unless it already ends in it (any letter case).
pub(crate) fn with_workbook_extension(path: std::path::PathBuf) -> std::path::PathBuf {
    let Some(name) = path.file_name().map(std::ffi::OsStr::to_os_string) else {
        return path;
    };
    let already = name
        .to_str()
        .is_some_and(|name| name.to_ascii_lowercase().ends_with(".loomtable"));
    if already {
        return path;
    }
    let mut named = name;
    named.push(".loomtable");
    path.with_file_name(named)
}

#[cfg(test)]
mod extension_tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn a_chosen_name_without_the_extension_gets_loomtable() {
        assert_eq!(
            with_workbook_extension(PathBuf::from("/work/budget")),
            PathBuf::from("/work/budget.loomtable")
        );
        assert_eq!(
            with_workbook_extension(PathBuf::from("/work/budget.csv")),
            PathBuf::from("/work/budget.csv.loomtable")
        );
    }

    #[test]
    fn a_name_already_ending_in_loomtable_is_kept_in_any_case() {
        for name in ["budget.loomtable", "Budget.LOOMTABLE"] {
            let path = PathBuf::from("/work").join(name);
            assert_eq!(with_workbook_extension(path.clone()), path);
        }
    }

    #[test]
    fn the_sales_chart_template_creates_the_chart_its_card_previews() {
        // `ChartingPreview` (template_cards.slint index 6) draws a bar
        // chart over the Month/Sales table; the created workbook must
        // contain that chart, not a bare table (#92).
        let sheet = template_sheet(6);
        assert_eq!(sheet.name, "Sales Chart");
        let chart = sheet.chart.as_ref().expect("Sales Chart template chart");
        assert_eq!(chart.kind, ChartKind::Bar);
        assert_eq!(chart.cat_col, 0);
        assert_eq!(chart.val_col, 1);
        assert_eq!(chart.start_row, 1);
        assert_eq!(chart.end_row, Some(4));
    }

    #[test]
    fn the_table_and_chart_template_creates_the_chart_its_card_previews() {
        // `TableChartPreview` (index 4) draws bars over the Quarter table;
        // the created workbook must contain a bar chart over Revenue.
        let sheet = template_sheet(4);
        assert_eq!(sheet.name, "Table and Chart");
        let chart = sheet
            .chart
            .as_ref()
            .expect("Table and Chart template chart");
        assert_eq!(chart.kind, ChartKind::Bar);
        assert_eq!(chart.cat_col, 0);
        assert_eq!(chart.val_col, 1);
        assert_eq!(chart.series_name, "Revenue");
        assert_eq!(chart.start_row, 1);
        assert_eq!(chart.end_row, Some(2));
    }

    #[test]
    fn the_expense_summary_summarizes_every_category_the_preview_promises() {
        // `PivotPreview` (index 5) promises a headed category summary.
        // Every category in the detail rows must have a SUMIF subtotal,
        // and each subtotal must evaluate to the sum of its detail rows.
        let sheet = template_sheet(5);
        assert_eq!(sheet.name, "Expense Summary");
        let raw = |a1: &str| {
            loom_sheets_core::CellRef::parse(a1)
                .and_then(|cell| sheet.raw(cell))
                .map(str::to_string)
        };
        assert_eq!(raw("B8").as_deref(), Some("=SUMIF(A2:A5, \"Food\", B2:B5)"));
        assert_eq!(
            raw("B9").as_deref(),
            Some("=SUMIF(A2:A5, \"Travel\", B2:B5)")
        );
        assert_eq!(
            raw("B10").as_deref(),
            Some("=SUMIF(A2:A5, \"Utilities\", B2:B5)")
        );
        let vals = loom_sheets_core::evaluate(&sheet);
        let display = |a1: &str| {
            vals.get(&loom_sheets_core::CellRef::parse(a1).expect("valid cell"))
                .map(|value| value.display())
        };
        assert_eq!(display("B7").as_deref(), Some("675"));
        assert_eq!(display("B8").as_deref(), Some("405"));
        assert_eq!(display("B9").as_deref(), Some("150"));
        assert_eq!(display("B10").as_deref(), Some("120"));
    }

    #[test]
    fn budget_templates_create_the_donut_charts_their_cards_preview() {
        // `MonthlyBudgetPreview` (1) and `BudgetPreview` (7) both lead
        // with a donut over the first value column.
        for (idx, series) in [(1, "Projected"), (7, "Budget")] {
            let sheet = template_sheet(idx);
            let chart = sheet.chart.as_ref().expect("template donut chart");
            assert_eq!(chart.kind, ChartKind::Donut, "template {idx}");
            assert_eq!(chart.val_col, 1, "template {idx}");
            assert_eq!(chart.series_name, series, "template {idx}");
            assert_eq!(chart.end_row, Some(2), "template {idx}");
        }
    }

    #[test]
    fn monthly_goal_template_creates_the_bars_its_card_previews() {
        // `MonthlyGoalPreview` (8) draws bars; the chart is over Saved.
        let sheet = template_sheet(8);
        let chart = sheet.chart.as_ref().expect("Monthly Goal template chart");
        assert_eq!(chart.kind, ChartKind::Bar);
        assert_eq!(chart.val_col, 2);
        assert_eq!(chart.series_name, "Saved");
        assert_eq!(chart.end_row, Some(2));
    }

    #[test]
    fn portfolio_template_creates_the_allocation_chart_its_card_previews() {
        // `PortfolioPreview` (9) draws an allocation bar over the holdings
        // table; the created sheet must carry a pie chart over Value.
        let sheet = template_sheet(9);
        assert_eq!(sheet.name, "Portfolio");
        let chart = sheet.chart.as_ref().expect("Portfolio template chart");
        assert_eq!(chart.kind, ChartKind::Pie);
        assert_eq!(chart.cat_col, 0);
        assert_eq!(chart.val_col, 3);
        assert_eq!(chart.series_name, "Value");
        assert_eq!(chart.start_row, 1);
        assert_eq!(chart.end_row, Some(2));
    }

    #[test]
    fn net_worth_template_contains_the_totals_its_cards_preview() {
        // `NetWorthPreview` (10) leads with assets/liabilities totals
        // cards; the created sheet must contain both totals and derive
        // net worth from them.
        let sheet = template_sheet(10);
        assert_eq!(sheet.name, "Net Worth");
        let raw = |a1: &str| {
            loom_sheets_core::CellRef::parse(a1)
                .and_then(|cell| sheet.raw(cell))
                .map(str::to_string)
        };
        assert_eq!(raw("A4").as_deref(), Some("Total assets"));
        assert_eq!(raw("B4").as_deref(), Some("=SUM(B2:B3)"));
        assert_eq!(raw("A6").as_deref(), Some("Total liabilities"));
        assert_eq!(raw("B6").as_deref(), Some("=B5"));
        assert_eq!(raw("A7").as_deref(), Some("Net worth"));
        assert_eq!(raw("B7").as_deref(), Some("=B4-B6"));
        let vals = loom_sheets_core::evaluate(&sheet);
        let display = |a1: &str| {
            vals.get(&loom_sheets_core::CellRef::parse(a1).expect("valid cell"))
                .map(|value| value.display())
        };
        assert_eq!(display("B4").as_deref(), Some("20500"));
        assert_eq!(display("B6").as_deref(), Some("1200"));
        assert_eq!(display("B7").as_deref(), Some("19300"));
    }

    #[test]
    fn invoice_template_totals_the_amount_its_preview_shows() {
        // `InvoicePreview` (2) shows a total chip under the line items.
        let sheet = template_sheet(2);
        let cell = |a1: &str| {
            loom_sheets_core::CellRef::parse(a1)
                .and_then(|cell| sheet.raw(cell))
                .map(str::to_string)
        };
        assert_eq!(cell("A3").as_deref(), Some("Total"));
        assert_eq!(cell("D3").as_deref(), Some("=D2"));
    }
}

#[cfg(test)]
#[path = "workbook_io_format_tests.rs"]
mod format_tests;
