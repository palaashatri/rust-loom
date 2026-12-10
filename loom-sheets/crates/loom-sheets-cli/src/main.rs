//! Loom Sheets command-line interface (headless).
//!
//! Evaluates workbook fixtures and exports CSV. Used by Docker visual-QA and
//! CI to exercise the formula engine without a display.

use loom_sheets_core::workbook::evaluate_workbook;
use loom_sheets_core::{
    evaluate, export_workbook_sheet_pdf, export_xlsx_sheets_with_warnings, from_csv,
    import_xlsx_sheets, refs::quote_sheet_name, sheet_from_json, to_csv_with_values,
    workbook_from_json, workbook_to_json, CellRange, CellRef, RowOrder, Sheet, Value,
};
use std::collections::BTreeMap;

fn main() {
    if let Err(error) = run() {
        eprintln!("error: {error}");
        std::process::exit(1);
    }
}

/// Write an output file atomically: a same-directory temporary file is
/// synced and renamed over the destination, so a failed write (e.g. a full
/// volume) never truncates a pre-existing output. The underlying I/O error
/// message is surfaced unchanged.
fn write_output(path: &str, bytes: &[u8]) -> Result<(), String> {
    loom_storage::atomic_write(std::path::Path::new(path), bytes).map_err(|error| match error {
        loom_storage::StorageError::Io(message) => message,
        other => other.to_string(),
    })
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
    write_output(path, &bytes)?;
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
    let sheet = sheets.get(active).ok_or("workbook has no active sheet")?;
    // Workbook-wide evaluation so cross-sheet formulas export their computed
    // values instead of the single-sheet `#REF!`.
    let all_vals = evaluate_workbook(&sheets);
    let result = to_csv_with_values(sheet, &all_vals[active]);
    write_output(out, result.as_bytes())?;
    println!("wrote {out}");
    Ok(())
}

fn cmd_recalc(path: &str, cell: &str, raw: &str) -> Result<(), String> {
    let (mut sheets, active) = load_workbook(path)?;
    for line in recalculated_lines(&mut sheets, active, cell, raw)? {
        println!("{line}");
    }
    Ok(())
}

/// Set `raw` at `cell` on the active sheet and report the cells whose
/// workbook-evaluated values changed as a result: the changed cell plus every
/// cell (on any sheet) whose value differs before and after. Lines are
/// `affected: N` followed by `Cell: value` sorted by sheet, row, then column;
/// active-sheet cells stay bare (`A1`) and other sheets are qualified
/// (`Rates!A1`, quoted when the name needs it).
fn recalculated_lines(
    sheets: &mut [Sheet],
    active: usize,
    cell: &str,
    raw: &str,
) -> Result<Vec<String>, String> {
    let changed = CellRef::parse(cell).ok_or("invalid A1 cell reference")?;
    if sheets.get(active).is_none() {
        return Err("workbook has no active sheet".to_string());
    }
    let before = evaluate_workbook(sheets);
    sheets[active].set_raw(changed, raw);
    let after = evaluate_workbook(sheets);
    let mut affected: Vec<(usize, CellRef)> = vec![(active, changed)];
    for (index, (old_vals, new_vals)) in before.iter().zip(after.iter()).enumerate() {
        let mut cells: Vec<CellRef> = old_vals.keys().chain(new_vals.keys()).copied().collect();
        cells.sort();
        cells.dedup();
        for cell_ref in cells {
            if index == active && cell_ref == changed {
                continue;
            }
            let old = old_vals.get(&cell_ref).cloned().unwrap_or(Value::Empty);
            let new = new_vals.get(&cell_ref).cloned().unwrap_or(Value::Empty);
            if !same_value(&old, &new) {
                affected.push((index, cell_ref));
            }
        }
    }
    affected.sort_by_key(|&(index, cell_ref)| (index, cell_ref.row, cell_ref.col));
    affected.dedup();
    let mut lines = vec![format!("affected: {}", affected.len())];
    for (index, cell_ref) in affected {
        let value = after[index].get(&cell_ref).cloned().unwrap_or(Value::Empty);
        let label = if index == active {
            cell_ref.to_a1()
        } else {
            format!(
                "{}!{}",
                quote_sheet_name(&sheets[index].name),
                cell_ref.to_a1()
            )
        };
        lines.push(format!("{label}: {}", value.display()));
    }
    Ok(lines)
}

fn same_value(left: &Value, right: &Value) -> bool {
    match (left, right) {
        (Value::Number(a), Value::Number(b)) => a == b || (a.is_nan() && b.is_nan()),
        _ => left == right,
    }
}

fn cmd_sort(path: &str, range: &str, column_offset: &str, order: &str) -> Result<(), String> {
    let (mut sheets, active) = load_workbook(path)?;
    print!(
        "{}",
        sorted_active_csv(&mut sheets, active, range, column_offset, order)?
    );
    Ok(())
}

/// Sort the active sheet's rows with keys taken from workbook-wide evaluation
/// (so a cross-sheet formula column sorts by its computed values) and render
/// the sorted sheet from a post-sort workbook evaluation.
fn sorted_active_csv(
    sheets: &mut [Sheet],
    active: usize,
    range: &str,
    column_offset: &str,
    order: &str,
) -> Result<String, String> {
    if sheets.get(active).is_none() {
        return Err("workbook has no active sheet".to_string());
    }
    let range = CellRange::parse(range).ok_or("invalid A1 range")?;
    let column_offset = column_offset
        .parse::<u32>()
        .map_err(|_| "column offset must be an integer".to_string())?;
    let ascending = match order {
        "asc" => true,
        "desc" => false,
        _ => return Err("order must be asc or desc".into()),
    };
    let key_values = evaluate_workbook(sheets);
    let row_order = RowOrder::sorted(range, column_offset, ascending, &key_values[active])?;
    row_order.apply(&mut sheets[active]);
    let all_vals = evaluate_workbook(sheets);
    Ok(to_csv_with_values(&sheets[active], &all_vals[active]))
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
    write_output(out, &pdf)?;
    println!("wrote {out}");
    Ok(())
}

fn cmd_toxlsx(path: &str, out: &str) -> Result<(), String> {
    let (sheets, _) = load_workbook(path)?;
    let (bytes, warnings) = export_xlsx_sheets_with_warnings(&sheets)?;
    for warning in &warnings {
        eprintln!("warning: {warning}");
    }
    write_output(out, &bytes)?;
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

    /// Budget/Rates workbook mirroring the gate fixture: `D10` and `D12` are
    /// cross-sheet formulas, column E is a cross-sheet tax per item row.
    fn cross_sheet_fixture() -> Vec<Sheet> {
        fn cell(a1: &str) -> CellRef {
            CellRef::parse(a1).unwrap()
        }
        let mut budget = Sheet::new("Budget");
        budget.set_raw(cell("A1"), "Item");
        budget.set_raw(cell("D1"), "Total");
        budget.set_raw(cell("E1"), "Tax");
        for (row, item, total) in [
            ("3", "Rent", "1200"),
            ("4", "Food", "900"),
            ("5", "Transport", "450"),
            ("6", "Utilities", "300"),
        ] {
            budget.set_raw(cell(&format!("A{row}")), item);
            budget.set_raw(cell(&format!("D{row}")), total);
            budget.set_raw(cell(&format!("E{row}")), format!("=D{row}*Rates!$B$1"));
        }
        budget.set_raw(cell("A7"), "TOTAL");
        budget.set_raw(cell("D7"), "=SUM(D3:D6)");
        budget.set_raw(cell("A10"), "TAX_20PCT");
        budget.set_raw(cell("D10"), "=D7*Rates!$B$1");
        budget.set_raw(cell("A12"), "IF_CROSS");
        budget.set_raw(
            cell("D12"),
            "=IF(D7>Rates!$B$2,\"ABOVE_THRESHOLD\",\"BELOW\")",
        );
        let mut rates = Sheet::new("Rates");
        rates.set_raw(cell("B1"), "0.2");
        rates.set_raw(cell("B2"), "2000");
        vec![budget, rates]
    }

    #[test]
    fn cli_to_csv_resolves_cross_sheet_formulas() {
        let dir =
            std::env::temp_dir().join(format!("loom_sheets_cli_cross_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let s = |p: &std::path::Path| p.to_str().unwrap().to_string();

        let input = dir.join("cross.xlsx");
        let bytes = loom_sheets_core::export_xlsx_sheets(&cross_sheet_fixture()).unwrap();
        std::fs::write(&input, &bytes).unwrap();

        // to-csv exports the active sheet with cross-sheet values computed,
        // not `#REF!`; same-sheet rows keep their existing CSV shape.
        let csv_out = dir.join("cross.csv");
        cmd_tocsv(&s(&input), &s(&csv_out)).unwrap();
        let csv = std::fs::read_to_string(&csv_out).unwrap();
        assert!(csv.contains("TOTAL,,,2850,"), "{csv}");
        assert!(csv.contains("TAX_20PCT,,,570,"), "{csv}");
        assert!(csv.contains("IF_CROSS,,,ABOVE_THRESHOLD,"), "{csv}");
        assert!(!csv.contains("#REF!"), "{csv}");

        // eval/to-xlsx unchanged: the exported workbook still computes the
        // same cross-sheet values when reloaded and evaluated.
        cmd_eval(&s(&input)).unwrap();
        let xlsx_out = dir.join("cross_out.xlsx");
        cmd_toxlsx(&s(&input), &s(&xlsx_out)).unwrap();
        let (exported, _) = load_workbook(&s(&xlsx_out)).unwrap();
        let vals = evaluate_workbook(&exported);
        let display = |a1: &str| {
            vals[0]
                .get(&CellRef::parse(a1).unwrap())
                .map(|value| value.display())
        };
        assert_eq!(display("D10").as_deref(), Some("570"));
        assert_eq!(display("D12").as_deref(), Some("ABOVE_THRESHOLD"));

        // recalc recomputes cross-sheet dependents from the workbook (not a
        // single sheet): D6 300 -> 550 lifts D7, D10 and E6.
        let (mut sheets, active) = load_workbook(&s(&input)).unwrap();
        let lines = recalculated_lines(&mut sheets, active, "D6", "550").unwrap();
        let text = lines.join("\n");
        assert!(text.contains("D7: 3100"), "{text}");
        assert!(text.contains("D10: 620"), "{text}");
        assert!(!text.contains("#REF!"), "{text}");

        // sort orders by the computed cross-sheet Tax column and exports the
        // sorted values: Utilities (60) first, Rent (240) last.
        let (mut sheets, active) = load_workbook(&s(&input)).unwrap();
        let sorted = sorted_active_csv(&mut sheets, active, "A3:E6", "4", "asc").unwrap();
        assert!(sorted.contains("Utilities,,,300,60"), "{sorted}");
        assert!(sorted.contains("Rent,,,1200,240"), "{sorted}");
        assert!(!sorted.contains("#REF!"), "{sorted}");
        assert!(
            sorted.find("Utilities").unwrap() < sorted.find("Rent,,,").unwrap(),
            "{sorted}"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
