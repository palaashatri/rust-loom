//! Import of Excel 97-2003 `.xls` workbooks: values and formulas.
//!
//! A formula is kept only when Loom computes the result Excel saved for it;
//! otherwise that result is imported, so no number changes unannounced.

use std::collections::BTreeSet;
use std::io::Cursor;

use calamine::{CellErrorType, Data, ExcelDateTime, Reader, Xls, XlsError, XlsOptions};

use crate::{
    CalcError, Cell, CellRef, CellStyle, Expr, NumberFormat, Sheet, Value, XlsxImport,
    XlsxImportWarning,
};

/// Most cells, empty positions included, that an `.xls` import may allocate
/// across the value and formula ranges of every sheet. Calamine builds dense
/// worksheet ranges and clones them, so a sparse sheet that reaches far down or
/// across costs its whole extent; this matches the XLSX dense-grid budget.
pub(crate) const XLS_MAX_CELLS: usize = 10_000_000;

/// Read every worksheet of an `.xls` file.
pub fn import_xls_sheets(bytes: &[u8]) -> Result<XlsxImport, String> {
    import_xls_sheets_within(bytes, XLS_MAX_CELLS)
}

/// [`import_xls_sheets`] with an explicit cell budget. The budget is checked
/// while the workbook opens, before any worksheet range is built.
pub(crate) fn import_xls_sheets_within(
    bytes: &[u8],
    max_cells: usize,
) -> Result<XlsxImport, String> {
    let mut options = XlsOptions::default();
    options.max_cells = max_cells;
    let mut book: Xls<_> =
        Xls::new_with_options(Cursor::new(bytes), options).map_err(|e| match e {
            XlsError::CellLimitExceeded { requested, max } => {
                format!("xls: the workbook needs {requested} cells, over the import limit of {max}")
            }
            other => format!("xls: {other}"),
        })?;
    let mut sheets = Vec::new();
    // Every formula cell with the result Excel saved for it, as Excel stored it.
    let mut formulas: Vec<(usize, CellRef, Option<Data>)> = Vec::new();
    for name in book.sheet_names() {
        let values = book
            .worksheet_range(&name)
            .map_err(|e| format!("xls sheet {name:?}: {e}"))?;
        let formula_text = book
            .worksheet_formula(&name)
            .map_err(|e| format!("xls formulas of {name:?}: {e}"))?;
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
        let origin = formula_text.start().unwrap_or_default();
        for (row, col, text) in formula_text.used_cells() {
            if text.is_empty() {
                continue;
            }
            let cell = cell_at(origin, row, col)?;
            let saved = values.get_value((cell.row, cell.col)).cloned();
            formulas.push((sheets.len(), cell, saved));
            sheet.cells.insert(cell, Cell::new(format!("={text}")));
        }
        sheets.push(sheet);
    }

    let mut warnings = BTreeSet::from([XlsxImportWarning::XlsUnreadContent]);
    // Replacing one formula can change what another computes, so repeat.
    loop {
        let results = crate::workbook::evaluate_workbook(&sheets);
        let before = formulas.len();
        formulas.retain(|(index, cell, saved)| {
            let formula = sheets[*index].cells.get(cell).map(|c| c.raw.clone());
            let result = results[*index].get(cell);
            let kept = matches_saved(result, saved.as_ref())
                || formula.is_some_and(|raw| recalculates(&raw, result));
            if !kept {
                sheets[*index]
                    .cells
                    .insert(*cell, saved_cell(saved.as_ref()));
                warnings.insert(XlsxImportWarning::XlsFormulasAsValues);
            }
            kept
        });
        if formulas.len() == before {
            break;
        }
    }
    Ok(XlsxImport {
        sheets,
        warnings: warnings.into_iter().collect(),
    })
}

/// A working formula whose result is expected to move since it was saved.
/// Only calls in the parsed formula count, so quoted text never does.
fn recalculates(formula: &str, result: Option<&Value>) -> bool {
    let volatile = crate::formula::parse_formula(formula.trim_start_matches('='))
        .is_ok_and(|parsed| calls_volatile(&parsed.root));
    volatile && !matches!(result, None | Some(Value::Error(_)))
}

fn calls_volatile(expr: &Expr) -> bool {
    match expr {
        Expr::Func { name, args } => {
            ["NOW", "TODAY", "RAND", "RANDBETWEEN"]
                .iter()
                .any(|volatile| name.eq_ignore_ascii_case(volatile))
                || args.iter().any(calls_volatile)
        }
        Expr::Unary(inner) => calls_volatile(inner),
        Expr::Binary { lhs, rhs, .. } => calls_volatile(lhs) || calls_volatile(rhs),
        Expr::ArrayConst { rows } => rows.iter().flatten().any(calls_volatile),
        _ => false,
    }
}

/// Whether the value Loom computes is the value Excel saved: the same type
/// and the same text. A saved text `TRUE` or `#N/A` is never a Boolean or an
/// error, and an unsaved cell counts as saved empty text.
fn matches_saved(result: Option<&Value>, saved: Option<&Data>) -> bool {
    let saved = saved.unwrap_or(&Data::Empty);
    match (result, saved) {
        (None | Some(Value::Empty), Data::Empty) => true,
        (None | Some(Value::Empty), Data::String(text)) => text.is_empty(),
        (Some(Value::Number(n)), Data::Float(_) | Data::Int(_) | Data::DateTime(_)) => {
            saved_number(saved).is_some_and(|was| (n - was).abs() <= was.abs().max(1.0) * 1e-9)
        }
        (
            Some(Value::Text(text)),
            Data::String(saved) | Data::DateTimeIso(saved) | Data::DurationIso(saved),
        ) => text == saved,
        (Some(Value::Text(text)), Data::Error(error)) => {
            error_of(error).is_none() && *text == error.to_string()
        }
        (Some(Value::Bool(flag)), Data::Bool(saved)) => flag == saved,
        (Some(Value::Error(error)), Data::Error(saved)) => error_of(saved) == Some(*error),
        _ => false,
    }
}

fn saved_number(saved: &Data) -> Option<f64> {
    match saved {
        Data::Float(number) => Some(*number),
        Data::Int(number) => Some(*number as f64),
        Data::DateTime(date) => Some(serial_1900(date)),
        _ => None,
    }
}

/// The cell that restores a saved value when its formula is not kept.
fn saved_cell(saved: Option<&Data>) -> Cell {
    saved
        .and_then(content_of)
        .unwrap_or_else(|| Cell::literal(""))
}

/// The Loom error an Excel error names. `#GETTING_DATA` is a pending state, not
/// a result, so it returns `None` and imports as its text.
fn error_of(error: &CellErrorType) -> Option<CalcError> {
    Some(match error {
        CellErrorType::Div0 => CalcError::DivZero,
        CellErrorType::NA => CalcError::NA,
        CellErrorType::Name => CalcError::Name,
        CellErrorType::Num => CalcError::Num,
        CellErrorType::Ref => CalcError::Ref,
        CellErrorType::Value => CalcError::Value,
        CellErrorType::Null => CalcError::Null,
        CellErrorType::Spill => CalcError::Spill,
        _ => return None,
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
        // A formula that yields the error literal keeps it an error value.
        Data::Error(error) if error_of(error).is_some() => Cell::new(format!("={error}")),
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CellRef, Sheet, Value};

    const BASIC: &[u8] = include_bytes!("../tests/fixtures/basic.xls");

    #[test]
    fn cell_budget_is_checked_before_the_workbook_opens() {
        let error = import_xls_sheets_within(BASIC, 1).expect_err("over budget");
        assert!(error.contains("import limit of 1"), "{error}");
        // The same file opens once the budget covers it, so the limit is the cause.
        assert!(import_xls_sheets_within(BASIC, usize::MAX).is_ok());
    }

    #[test]
    fn saved_errors_stay_error_values_and_saved_text_stays_text() {
        let mut sheet = Sheet::new("S");
        let at = |cell: &str| CellRef::parse(cell).unwrap();
        for (cell, data) in [
            ("A1", Data::Error(CellErrorType::Div0)),
            ("A2", Data::String("#DIV/0!".to_string())),
        ] {
            sheet.cells.insert(at(cell), content_of(&data).unwrap());
        }
        for (cell, raw) in [
            ("B1", "=ISERROR(A1)"),
            ("B2", "=IFERROR(A1,\"caught\")"),
            ("C1", "=ISTEXT(A2)"),
            ("C2", "=ISERROR(A2)"),
        ] {
            sheet.set_raw(at(cell), raw);
        }
        let results = crate::evaluate(&sheet);
        assert_eq!(results[&at("B1")], Value::Bool(true));
        assert_eq!(results[&at("B2")], Value::Text("caught".to_string()));
        assert_eq!(results[&at("C1")], Value::Bool(true));
        assert_eq!(results[&at("C2")], Value::Bool(false));
    }

    #[test]
    fn saved_null_and_spill_errors_stay_error_values() {
        let mut sheet = Sheet::new("S");
        let at = |cell: &str| CellRef::parse(cell).unwrap();
        for (cell, kind, expected) in [
            ("A1", CellErrorType::Null, CalcError::Null),
            ("A2", CellErrorType::Spill, CalcError::Spill),
        ] {
            let content = content_of(&Data::Error(kind.clone())).unwrap();
            sheet.cells.insert(at(cell), content);
            assert_eq!(crate::evaluate(&sheet)[&at(cell)], Value::Error(expected));
            assert!(matches_saved(
                Some(&Value::Error(expected)),
                Some(&Data::Error(kind))
            ));
        }
    }

    #[test]
    fn saved_value_must_match_in_type_as_well_as_text() {
        let text_true = Some(Data::String("TRUE".to_string()));
        let text_error = Some(Data::String("#N/A".to_string()));
        assert!(!matches_saved(Some(&Value::Bool(true)), text_true.as_ref()));
        assert!(!matches_saved(
            Some(&Value::Error(CalcError::NA)),
            text_error.as_ref()
        ));
        assert!(matches_saved(
            Some(&Value::Bool(true)),
            Some(&Data::Bool(true))
        ));
        assert!(matches_saved(
            Some(&Value::Text("#N/A".to_string())),
            text_error.as_ref()
        ));
    }

    #[test]
    fn volatile_names_inside_quoted_text_do_not_keep_a_formula() {
        let fallback = Value::Text("TODAY(".to_string());
        // The name is quoted text in the parsed formula, so the saved result
        // must still be checked, and a mismatch reverts the cell.
        assert!(!recalculates(
            "=IF(ISERROR(MyName),\"TODAY(\",MyName)",
            Some(&fallback)
        ));
        assert!(recalculates("=NOW()+1", Some(&Value::Number(1.0))));
        assert!(!recalculates(
            "=NOW()+1",
            Some(&Value::Error(CalcError::Value))
        ));
    }
}
