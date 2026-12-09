use loom_sheets_core::{evaluate, from_csv, CellRef, NumberFormat, Sheet, Value};

#[test]
fn typed_percentages_currency_dates_times_fractions_and_apostrophe() {
    let mut sheet = Sheet::new("Input");
    sheet.set_user_input(CellRef::parse("A1").unwrap(), "12%");
    sheet.set_user_input(CellRef::parse("A2").unwrap(), "$5");
    sheet.set_user_input(CellRef::parse("A3").unwrap(), "2026-01-02");
    sheet.set_user_input(CellRef::parse("A4").unwrap(), "1/2");
    sheet.set_user_input(CellRef::parse("A5").unwrap(), "'12%");
    sheet.set_user_input(CellRef::parse("A6").unwrap(), "14:30");
    sheet.set_str("B1", "=SUM(A1,A2,A4)");
    sheet.set_str("B2", "=YEAR(A3)");

    let vals = evaluate(&sheet);
    let get = |a1: &str| vals.get(&CellRef::parse(a1).unwrap()).cloned();
    assert_eq!(get("A1"), Some(Value::Number(0.12)));
    assert_eq!(get("A2"), Some(Value::Number(5.0)));
    assert_eq!(get("A4"), Some(Value::Number(0.5)));
    assert_eq!(get("A5"), Some(Value::Text("12%".into())));
    assert_eq!(get("B1"), Some(Value::Number(5.62)));
    assert_eq!(get("B2"), Some(Value::Number(2026.0)));

    assert_eq!(
        sheet
            .cell_style(CellRef::parse("A1").unwrap())
            .number_format,
        NumberFormat::Percentage
    );
    assert_eq!(
        sheet
            .cell_style(CellRef::parse("A2").unwrap())
            .number_format,
        NumberFormat::Currency
    );
    assert_eq!(
        sheet
            .cell_style(CellRef::parse("A3").unwrap())
            .number_format,
        NumberFormat::DateIso
    );
    assert_eq!(
        sheet
            .cell_style(CellRef::parse("A6").unwrap())
            .number_format,
        NumberFormat::Time
    );
}

#[test]
fn slash_dates_are_en_us_but_plain_fractions_stay_fractions() {
    let mut sheet = Sheet::new("Dates");
    sheet.set_user_input(CellRef::parse("A1").unwrap(), "01/02/2026");
    sheet.set_user_input(CellRef::parse("A2").unwrap(), "1/2");
    sheet.set_user_input(CellRef::parse("A3").unwrap(), "13/02/2026");
    sheet.set_user_input(CellRef::parse("A4").unwrap(), "12/31/2026");
    let vals = evaluate(&sheet);
    let get = |a1: &str| vals.get(&CellRef::parse(a1).unwrap()).cloned();
    // en-US M/D/YYYY: Jan 2, 2026.
    assert_eq!(get("A1"), Some(Value::Number(46_024.0)));
    assert_eq!(
        sheet
            .cell_style(CellRef::parse("A1").unwrap())
            .number_format,
        NumberFormat::DateIso
    );
    // No 4-digit year: still the fraction 0.5.
    assert_eq!(get("A2"), Some(Value::Number(0.5)));
    // Month 13 is not a valid en-US date: stays text.
    assert_eq!(get("A3"), Some(Value::Text("13/02/2026".into())));
    assert_eq!(get("A4"), Some(Value::Number(46_387.0)));
}

#[test]
fn gui_range_edit_user_input_converts_typed_values_but_keeps_formulas() {
    use loom_sheets_core::RangeEdit;
    let mut sheet = Sheet::new("Gui");
    // The exact helper the GUI formula-bar commit path uses.
    for (at, draft) in [
        ("A1", "12%"),
        ("A2", "$5"),
        ("A3", "'12%"),
        ("A4", "=SUM(A1:A2)"),
        ("A5", "2026-01-02"),
    ] {
        let cell = CellRef::parse(at).unwrap();
        let edit = RangeEdit::replace_user_input(&sheet, cell, draft);
        edit.apply(&mut sheet);
    }
    let vals = evaluate(&sheet);
    let get = |a1: &str| vals.get(&CellRef::parse(a1).unwrap()).cloned();
    assert_eq!(get("A1"), Some(Value::Number(0.12)));
    assert_eq!(get("A2"), Some(Value::Number(5.0)));
    assert_eq!(get("A3"), Some(Value::Text("12%".into())));
    assert_eq!(get("A4"), Some(Value::Number(5.12)), "=SUM stays a formula");
    assert_eq!(get("A5"), Some(Value::Number(46_024.0)));
}

#[test]
fn csv_import_recognizes_typed_values() {
    let sheet = from_csv("CSV", "Rate,Price,Date\n12%,$5,2026-01-02\n");
    let vals = evaluate(&sheet);
    assert_eq!(
        vals.get(&CellRef::parse("A2").unwrap()),
        Some(&Value::Number(0.12))
    );
    assert_eq!(
        vals.get(&CellRef::parse("B2").unwrap()),
        Some(&Value::Number(5.0))
    );
}
