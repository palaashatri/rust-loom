//! Import of Excel 97-2003 `.xls` workbooks: cell values only.
//!
//! Formulas are not imported: the reader decodes their references wrongly,
//! so each formula cell keeps the result Excel saved for it.

use std::io::Cursor;

use calamine::{Data, ExcelDateTime, Reader, Xls};

use crate::{Cell, CellRef, CellStyle, NumberFormat, Sheet, XlsxImport, XlsxImportWarning};

/// Read every worksheet of an `.xls` file.
pub fn import_xls_sheets(bytes: &[u8]) -> Result<XlsxImport, String> {
    let mut book: Xls<_> = Xls::new(Cursor::new(bytes)).map_err(|e| format!("xls: {e}"))?;
    let mut sheets = Vec::new();
    for name in book.sheet_names() {
        let values = book
            .worksheet_range(&name)
            .map_err(|e| format!("xls sheet {name:?}: {e}"))?;
        let mut sheet = Sheet::new(&name);
        let origin = values.start().unwrap_or_default();
        for (row, col, data) in values.used_cells() {
            let cell = cell_at(origin, row, col)?;
            let Some(content) = content_of(data) else {
                continue;
            };
            if matches!(data, Data::DateTime(date) if date.is_datetime()) {
                sheet.styles.insert(
                    cell,
                    CellStyle {
                        number_format: NumberFormat::DateIso,
                        ..CellStyle::default()
                    },
                );
            }
            sheet.cells.insert(cell, content);
        }
        sheets.push(sheet);
    }
    Ok(XlsxImport {
        sheets,
        warnings: vec![XlsxImportWarning::XlsValuesOnly],
    })
}

fn cell_at(origin: (u32, u32), row: usize, col: usize) -> Result<CellRef, String> {
    let row = origin.0 + u32::try_from(row).map_err(|_| "xls row out of range")?;
    let col = origin.1 + u32::try_from(col).map_err(|_| "xls column out of range")?;
    Ok(CellRef { row, col })
}

/// A saved value as cell input; text stays text even when it looks like input.
fn content_of(data: &Data) -> Option<Cell> {
    Some(match data {
        Data::Empty => return None,
        Data::String(text) | Data::DateTimeIso(text) | Data::DurationIso(text) => {
            Cell::literal(text.clone())
        }
        Data::Float(number) => Cell::new(number.to_string()),
        Data::Int(number) => Cell::new(number.to_string()),
        Data::Bool(flag) => Cell::new(if *flag { "TRUE" } else { "FALSE" }),
        Data::DateTime(date) => Cell::new(serial_1900(date).to_string()),
        Data::Error(error) => Cell::literal(error.to_string()),
    })
}

/// The serial in the 1900 date system; 1904 workbooks count from 1,462 later.
fn serial_1900(date: &ExcelDateTime) -> f64 {
    let serial = date.as_f64();
    let is_1904 = date.is_datetime()
        && date.as_datetime().is_some_and(|actual| {
            // Days from 1970-01-01, which is serial 25,569.
            let since_1900 = actual.and_utc().timestamp() as f64 / 86_400.0 + 25_569.0;
            since_1900 - serial > 1_000.0
        });
    serial + if is_1904 { 1_462.0 } else { 0.0 }
}
