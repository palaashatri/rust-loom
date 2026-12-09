//! Loom Sheets command-line interface (headless).
//!
//! Evaluates workbook fixtures and exports CSV. Used by Docker visual-QA and
//! CI to exercise the formula engine without a display.

use loom_sheets_core::workbook::evaluate_workbook;
use loom_sheets_core::{
    evaluate, export_workbook_sheet_pdf, export_xlsx_sheets_with_warnings, from_csv,
    import_xlsx_sheets, sheet_from_json, to_csv, workbook_from_json, workbook_to_json,
    CalculationCache, CellRange, CellRef, Sheet, SheetModel,
};
use std::collections::BTreeMap;

fn main() {
    if let Err(error) = run() {
        eprintln!("error: {error}");
        std::process::exit(1);
    }
}

fn print_usage() {
    eprintln!("usage: loom-sheets <command> [args]");
    eprintln!("  demo (prints an evaluated example)");
    eprintln!("  eval <file> (evaluates a CSV, .loomtable, .loomsheet, or .xlsx; format detected by content)");
    eprintln!("  to-csv <file> <output.csv> (exports the active sheet of a CSV/.loomtable/.loomsheet/.xlsx to CSV)");
    eprintln!("  to-pdf <file> <output.pdf> (exports active sheet as paginated PDF)");
    eprintln!("  to-xlsx <file> <output.xlsx> (exports workbook as XLSX)");
    eprintln!("  create <file.loomtable> <name> (creates an empty native .loomtable workbook)");
    eprintln!(
        "  recalc <file> <cell> <raw-value> (active sheet of a CSV/.loomtable/.loomsheet/.xlsx)"
    );
    eprintln!("  sort <file> <range> <column-offset> <asc|desc> (active sheet of a CSV/.loomtable/.loomsheet/.xlsx; prints sorted CSV)");
}

fn run() -> Result<(), String> {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 2 {
        print_usage();
        std::process::exit(2);
    }
    match args[1].as_str() {
        "-h" | "--help" | "help" => {
            print_usage();
            Ok(())
        }
        "demo" => cmd_demo(),
        "eval" => cmd_eval(args.get(2).ok_or("eval requires <input-file>")?),
        "to-csv" => cmd_tocsv(
            args.get(2).ok_or("to-csv requires <input-file>")?,
            args.get(3).ok_or("to-csv requires <output.csv>")?,
        ),
        "to-pdf" => cmd_topdf(
            args.get(2).ok_or("to-pdf requires <input-file>")?,
            args.get(3).ok_or("to-pdf requires <output.pdf>")?,
        ),
        "to-xlsx" => cmd_toxlsx(
            args.get(2).ok_or("to-xlsx requires <input-file>")?,
            args.get(3).ok_or("to-xlsx requires <output.xlsx>")?,
        ),
        "create" => cmd_create(
            args.get(2).ok_or("create requires <file.loomtable>")?,
            args.get(3).ok_or("create requires <name>")?,
        ),
        "recalc" => cmd_recalc(
            args.get(2).ok_or("recalc requires <input-file>")?,
            args.get(3).ok_or("recalc requires <cell>")?,
            args.get(4).ok_or("recalc requires <raw-value>")?,
        ),
        "sort" => cmd_sort(
            args.get(2).ok_or("sort requires <input-file>")?,
            args.get(3).ok_or("sort requires <range>")?,
            args.get(4).ok_or("sort requires <column-offset>")?,
            args.get(5).ok_or("sort requires <asc|desc>")?,
        ),
        other => Err(format!("unknown command: {other}")),
    }
}

fn cmd_demo() -> Result<(), String> {
    let mut sheet = Sheet::new("Budget");
    sheet.set_str("A1", "Item");
    sheet.set_str("A2", "Rent");
    sheet.set_str("A3", "Food");
    sheet.set_str("A4", "Transport");
    sheet.set_str("B2", "1200");
    sheet.set_str("B3", "450");
    sheet.set_str("B4", "150");
    sheet.set_str("B5", "=SUM(B2:B4)");
    sheet.set_str("B6", "=AVERAGE(B2:B4)");
    let vals = evaluate(&sheet);
    let mut rows: BTreeMap<(u32, u32), String> = BTreeMap::new();
    for (r, c) in &sheet.cells {
        let v = vals
            .get(r)
            .cloned()
            .unwrap_or(loom_sheets_core::Value::Empty);
        rows.insert((r.row, r.col), format!("{} = {}", c.raw, v.display()));
    }
    for ((row, col), line) in rows {
        println!("{}: {}", CellRef { row, col }.to_a1(), line);
    }
    Ok(())
}

fn cmd_create(path: &str, name: &str) -> Result<(), String> {
    use loom_package::manifest::{
        Checksum, Manifest, ManifestEntry, MimeType, PackageKind, SchemaVersion,
    };
    use loom_package::zip::{self, PackageArchive};

    let sheet = Sheet::new(name);
    let content_json = workbook_to_json(&[sheet], 0);
    let mut arch = PackageArchive::new();
    arch.add("content/workbook.json", content_json.clone().into_bytes())
        .map_err(|e| e.to_string())?;

    let mime = MimeType::parse("application/vnd.loom.sheet-content")
        .map_err(|e| format!("invalid built-in sheet MIME type: {e}"))?;
    let manifest = Manifest {
        schema: SchemaVersion::CURRENT,
        kind: PackageKind::Sheets,
        id: "sheets-doc".into(),
        title: name.to_string(),
        app_version: env!("CARGO_PKG_VERSION").to_string(),
        entries: vec![ManifestEntry {
            path: "content/workbook.json".into(),
            mime,
            size: content_json.len() as u64,
            sha256: Checksum::from_bytes(zip::sha256(content_json.as_bytes())),
        }],
    };
    let manifest_str = loom_package::manifest::json::write(&manifest);
    arch.add("manifest.json", manifest_str.into_bytes())
        .map_err(|e| e.to_string())?;

    let bytes = arch.to_bytes().map_err(|e| e.to_string())?;
    std::fs::write(path, bytes).map_err(|e| e.to_string())?;
    println!("wrote {path}");
    Ok(())
}

fn cmd_eval(path: &str) -> Result<(), String> {
    let (sheets, _) = load_workbook(path)?;
    let all_vals = evaluate_workbook(&sheets);
    for (sheet, vals) in sheets.iter().zip(all_vals.iter()) {
        if sheets.len() > 1 {
            println!("sheet: {}", sheet.name);
        }
        let mut rows: BTreeMap<(u32, u32), String> = BTreeMap::new();
        for r in sheet.cells.keys() {
            let v = vals
                .get(r)
                .cloned()
                .unwrap_or(loom_sheets_core::Value::Empty);
            rows.insert((r.row, r.col), v.display());
        }
        for ((row, col), value) in rows {
            println!("{}: {}", CellRef { row, col }.to_a1(), value);
        }
    }
    Ok(())
}

fn cmd_tocsv(path: &str, out: &str) -> Result<(), String> {
    let (sheets, active) = load_workbook(path)?;
    let result = to_csv(&sheets[active]);
    std::fs::write(out, result).map_err(|e| e.to_string())?;
    println!("wrote {out}");
    Ok(())
}

fn cmd_recalc(path: &str, cell: &str, raw: &str) -> Result<(), String> {
    let (sheets, active) = load_workbook(path)?;
    let mut sheet = sheets
        .into_iter()
        .nth(active)
        .ok_or("workbook has no active sheet")?;
    let changed = CellRef::parse(cell).ok_or("invalid A1 cell reference")?;
    let mut cache = CalculationCache::default();
    cache.rebuild(&sheet);
    sheet.set_raw(changed, raw);
    let affected = cache.recalculate(&sheet, &[changed]);
    let mut cells = affected.into_iter().collect::<Vec<_>>();
    cells.sort_by_key(|cell| (cell.row, cell.col));
    println!("affected: {}", cells.len());
    for cell in cells {
        let value = cache
            .values
            .get(&cell)
            .cloned()
            .unwrap_or(loom_sheets_core::Value::Empty);
        println!("{}: {}", cell.to_a1(), value.display());
    }
    Ok(())
}

fn cmd_sort(path: &str, range: &str, column_offset: &str, order: &str) -> Result<(), String> {
    let (sheets, active) = load_workbook(path)?;
    let sheet = sheets
        .into_iter()
        .nth(active)
        .ok_or("workbook has no active sheet")?;
    let range = CellRange::parse(range).ok_or("invalid A1 range")?;
    let column_offset = column_offset
        .parse::<u32>()
        .map_err(|_| "column offset must be an integer".to_string())?;
    let ascending = match order {
        "asc" => true,
        "desc" => false,
        _ => return Err("order must be asc or desc".into()),
    };
    let mut model = SheetModel::new(sheet);
    model.sort_rows(range, column_offset, ascending)?;
    print!("{}", to_csv(&model.sheet));
    Ok(())
}

/// Load a workbook from CSV, `.loomtable`/`.loomsheet` (zip packages), or
/// `.xlsx`, detected by content (PK zip signature), not extension. Returns
/// the sheets and the active sheet index (0 for CSV/XLSX).
fn load_workbook(path: &str) -> Result<(Vec<Sheet>, usize), String> {
    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    if bytes.starts_with(b"PK\x03\x04") {
        let arch =
            loom_package::zip::PackageArchive::from_bytes(&bytes).map_err(|e| e.to_string())?;
        if let Some(content) = arch.get("content/workbook.json") {
            let json = std::str::from_utf8(content).map_err(|e| e.to_string())?;
            let wb = workbook_from_json(json)?;
            if wb.sheets.is_empty() || wb.active >= wb.sheets.len() {
                return Err("workbook has no active sheet".to_string());
            }
            return Ok((wb.sheets, wb.active));
        }
        if let Some(content) = arch.get("content/sheet.json") {
            let json = std::str::from_utf8(content).map_err(|e| e.to_string())?;
            if let Ok(wb) = workbook_from_json(json) {
                if wb.sheets.is_empty() || wb.active >= wb.sheets.len() {
                    return Err("workbook has no active sheet".to_string());
                }
                return Ok((wb.sheets, wb.active));
            }
            return Ok((vec![sheet_from_json(json)?], 0));
        }
        if arch.get("xl/workbook.xml").is_some() || arch.get("xl/worksheets/sheet1.xml").is_some() {
            let imported = import_xlsx_sheets(&bytes)?;
            return Ok((imported.sheets, 0));
        }
        return Err("unrecognized zip workbook format".to_string());
    }
    let csv = String::from_utf8(bytes).map_err(|e| e.to_string())?;
    let name = std::path::Path::new(path)
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("Sheet");
    Ok((vec![from_csv(name, &csv)], 0))
}

fn cmd_topdf(path: &str, out: &str) -> Result<(), String> {
    let (sheets, active) = load_workbook(path)?;
    let pdf = export_workbook_sheet_pdf(&sheets, active);
    std::fs::write(out, pdf).map_err(|e| e.to_string())?;
    println!("wrote {out}");
    Ok(())
}

fn cmd_toxlsx(path: &str, out: &str) -> Result<(), String> {
    let (sheets, _) = load_workbook(path)?;
    let (bytes, warnings) = export_xlsx_sheets_with_warnings(&sheets)?;
    for warning in &warnings {
        eprintln!("warning: {warning}");
    }
    std::fs::write(out, bytes).map_err(|e| e.to_string())?;
    println!("wrote {out}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cli_exports_csv_and_loomsheet_to_valid_pdf() {
        let dir = std::env::temp_dir().join(format!("loom_sheets_cli_pdf_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let csv_path = dir.join("sample.csv");
        let pdf_from_csv = dir.join("from_csv.pdf");
        std::fs::write(&csv_path, "Item,Amount\nRent,1200\nFood,450\n").unwrap();
        cmd_topdf(csv_path.to_str().unwrap(), pdf_from_csv.to_str().unwrap()).unwrap();
        let bytes = std::fs::read(&pdf_from_csv).unwrap();
        assert!(bytes.starts_with(b"%PDF-1.4"));

        let pkg_path = dir.join("sample.loomsheet");
        let pdf_from_pkg = dir.join("from_pkg.pdf");
        cmd_create(pkg_path.to_str().unwrap(), "Budget").unwrap();
        cmd_topdf(pkg_path.to_str().unwrap(), pdf_from_pkg.to_str().unwrap()).unwrap();
        let pkg_bytes = std::fs::read(&pdf_from_pkg).unwrap();
        assert!(pkg_bytes.starts_with(b"%PDF-1.4"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cli_all_commands_read_loomtable_and_xlsx_by_content() {
        let dir = std::env::temp_dir().join(format!("loom_sheets_cli_all_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let s = |p: &std::path::Path| p.to_str().unwrap().to_string();

        // CSV with data -> XLSX (loader path used by every command).
        let csv_path = dir.join("data.csv");
        std::fs::write(&csv_path, "Item,Amount\nRent,1200\nFood,450\n").unwrap();
        let xlsx_path = dir.join("data.xlsx");
        cmd_toxlsx(&s(&csv_path), &s(&xlsx_path)).unwrap();

        // Native .loomtable via create; every command must accept it.
        let table_path = dir.join("book.loomtable");
        cmd_create(&s(&table_path), "Budget").unwrap();
        for input in [&table_path, &xlsx_path] {
            let name = input.file_stem().unwrap().to_str().unwrap().to_string();
            cmd_eval(&s(input)).unwrap();
            let csv_out = dir.join(format!("{name}_out.csv"));
            cmd_tocsv(&s(input), &s(&csv_out)).unwrap();
            assert!(csv_out.exists());
            cmd_recalc(&s(input), "A1", "5").unwrap();
            cmd_sort(&s(input), "A1:A2", "0", "asc").unwrap();
            let pdf_out = dir.join(format!("{name}_out.pdf"));
            cmd_topdf(&s(input), &s(&pdf_out)).unwrap();
            assert!(std::fs::read(&pdf_out).unwrap().starts_with(b"%PDF-1.4"));
            let xlsx_out = dir.join(format!("{name}_out.xlsx"));
            cmd_toxlsx(&s(input), &s(&xlsx_out)).unwrap();
            assert!(std::fs::read(&xlsx_out).unwrap().starts_with(b"PK\x03\x04"));
        }

        let _ = std::fs::remove_dir_all(&dir);
    }
}
