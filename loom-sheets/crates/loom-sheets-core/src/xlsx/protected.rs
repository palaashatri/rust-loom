//! Password-protected XLSX (issue #150).
//!
//! The container is the shared ECMA-376 agile encryption in `loom_package::protect`,
//! the same one Writer uses for `.docx`. This module only pairs the XLSX
//! import and export with it: a protected workbook is decrypted fully before
//! any sheet is built, so a wrong password or damaged file yields no partial load.

use loom_package::protect;

use super::{export_xlsx_sheets_with_warnings, import_xlsx_sheets, XlsxExportWarning, XlsxImport};
use crate::Sheet;

/// Whether `bytes` is an encrypted OOXML container rather than a plain XLSX.
pub fn is_protected_xlsx(bytes: &[u8]) -> bool {
    protect::is_encrypted(bytes)
}

/// Read a protected XLSX with `password`. Any failure returns an error and no sheets.
pub fn import_protected_xlsx(bytes: &[u8], password: &str) -> Result<XlsxImport, String> {
    let package = protect::decrypt(bytes, password).map_err(|error| error.to_string())?;
    import_xlsx_sheets(&package)
}

/// Write `sheets` as an XLSX sealed with `password`. The plain package never
/// leaves this function.
pub fn export_protected_xlsx(
    sheets: &[Sheet],
    password: &str,
) -> Result<(Vec<u8>, Vec<XlsxExportWarning>), String> {
    let (package, warnings) = export_xlsx_sheets_with_warnings(sheets)?;
    let sealed = protect::encrypt(&package, password)
        .map_err(|error| format!("could not encrypt the workbook: {error}"))?;
    Ok((sealed, warnings))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CellRef, Sheet};

    fn workbook() -> Vec<Sheet> {
        let mut sheet = Sheet::new("Budget");
        sheet.set_raw(CellRef::parse("A1").expect("ref"), "Quarterly secret");
        sheet.set_raw(CellRef::parse("B2").expect("ref"), "42");
        vec![sheet]
    }

    #[test]
    fn protected_xlsx_round_trips_only_with_the_right_password() {
        let (sealed, _) = export_protected_xlsx(&workbook(), "pässword").expect("export");
        assert!(is_protected_xlsx(&sealed));
        assert!(!sealed
            .windows(16)
            .any(|window| window == b"Quarterly secret"));

        let imported = import_protected_xlsx(&sealed, "pässword").expect("import");
        assert_eq!(imported.sheets.len(), 1);
        assert_eq!(imported.sheets[0].name, "Budget");
        assert_eq!(
            imported.sheets[0].raw(CellRef::parse("A1").expect("ref")),
            Some("Quarterly secret")
        );
    }

    #[test]
    fn wrong_password_fails_with_a_plain_message_and_no_sheets() {
        let (sealed, _) = export_protected_xlsx(&workbook(), "right").expect("export");
        let error = import_protected_xlsx(&sealed, "wrong").expect_err("wrong password");
        assert_eq!(error, "The password is not correct");
    }

    #[test]
    fn truncated_protected_file_is_refused_without_a_partial_load() {
        let (sealed, _) = export_protected_xlsx(&workbook(), "right").expect("export");
        assert!(import_protected_xlsx(&sealed[..sealed.len() / 2], "right").is_err());
    }

    #[test]
    fn a_plain_xlsx_is_not_treated_as_protected() {
        let (plain, _) = export_xlsx_sheets_with_warnings(&workbook()).expect("export");
        assert!(!is_protected_xlsx(&plain));
    }

    #[test]
    fn an_empty_password_is_refused_on_export() {
        assert!(export_protected_xlsx(&workbook(), "").is_err());
    }
}
