use super::*;

/// Delete row 3 (index 2) of the sheet holding the formula.
fn row3(formula: &str) -> String {
    delete_in_formula(formula, DeletedLine::Row(2), "Data", "Data")
}

#[test]
fn references_after_the_deleted_row_move_up_and_earlier_ones_stay() {
    assert_eq!(row3("=A5+A2"), "=A4+A2");
    assert_eq!(row3("=$A$5*B$4"), "=$A$4*B$3");
}

#[test]
fn a_reference_to_the_deleted_row_becomes_an_error() {
    assert_eq!(row3("=A3*2"), "=#REF!*2");
    assert_eq!(row3("=SUM(A3:C3)"), "=SUM(#REF!)");
}

#[test]
fn ranges_shrink_around_the_deleted_row() {
    assert_eq!(row3("=SUM(A1:A5)"), "=SUM(A1:A4)");
    assert_eq!(row3("=SUM(A3:A5)"), "=SUM(A3:A4)");
    assert_eq!(row3("=SUM(A1:A3)"), "=SUM(A1:A2)");
    assert_eq!(row3("=SUM(2:4)"), "=SUM(2:3)");
    assert_eq!(row3("=SUM(A:C)"), "=SUM(A:C)");
}

#[test]
fn columns_move_the_same_way() {
    let col_b = |f: &str| delete_in_formula(f, DeletedLine::Col(1), "Data", "Data");
    assert_eq!(col_b("=C1+A1+B1"), "=B1+A1+#REF!");
    assert_eq!(col_b("=SUM(A1:D1)"), "=SUM(A1:C1)");
    assert_eq!(col_b("=SUM(A:C)"), "=SUM(A:B)");
    assert_eq!(col_b("=SUM(1:3)"), "=SUM(1:3)");
}

#[test]
fn only_references_to_the_edited_sheet_change() {
    assert_eq!(row3("=Other!A5+data!A5"), "=Other!A5+data!A4");
    let from_report = |f: &str| delete_in_formula(f, DeletedLine::Row(2), "Report", "My Data");
    assert_eq!(from_report("=A5+'My Data'!A5"), "=A5+'My Data'!A4");
    assert_eq!(
        from_report("=SUM('My Data'!A1:A5)"),
        "=SUM('My Data'!A1:A4)"
    );
    assert_eq!(from_report("='My Data'!A3"), "=#REF!");
}

#[test]
fn text_functions_and_names_are_left_alone() {
    for formula in [
        "=\"A5\"&\"A3\"",
        "=LOG10(100)+1.5E3",
        "=TAX_2024*2",
        "A5 is not a formula",
    ] {
        assert_eq!(row3(formula), formula);
    }
}

#[test]
fn a_function_name_followed_by_space_before_its_parenthesis_is_not_a_reference() {
    assert_eq!(row3("=LOG10 (100)"), "=LOG10 (100)");
    assert_eq!(row3("=LOG10 (A5)"), "=LOG10 (A4)");
    assert_eq!(row3("=LOG10 (A3)"), "=LOG10 (#REF!)");
}

#[test]
fn whitespace_around_the_range_colon_is_part_of_the_range() {
    assert_eq!(row3("=SUM(A3 : A5)"), "=SUM(A3:A4)");
    assert_eq!(row3("=SUM(A1 :A5)"), "=SUM(A1:A4)");
    assert_eq!(row3("=SUM(A1: A2)"), "=SUM(A1: A2)");
    assert_eq!(row3("=SUM(A1: A5)"), "=SUM(A1:A4)");
}

#[test]
fn an_emitted_error_is_a_complete_token_so_division_still_applies() {
    assert_eq!(row3("=IFERROR(A3/2,0)"), "=IFERROR(#REF!/2,0)");
    assert_eq!(
        row3("=SUM(A3:A3)/2"),
        "=SUM(#REF!)/2",
        "the error is followed by a separate division"
    );
}

#[test]
fn a_qualifier_keeps_its_sheet_across_whitespace_after_the_bang() {
    assert_eq!(row3("=Other! A1"), "=Other! A1");
    assert_eq!(row3("=Other! A5"), "=Other! A5");
    assert_eq!(row3("=Data! A5"), "=Data! A4");
    assert_eq!(row3("=Data !A5"), "=Data !A4");
    assert_eq!(row3("='Other Data' !A5"), "='Other Data' !A5");
}

#[test]
fn sheet_identity_matches_the_evaluator_for_quoted_names() {
    // A tab literally named 'Data' (apostrophes included) is distinct from
    // the tab named Data, exactly as the evaluator keeps them.
    let from_report = |f: &str| delete_in_formula(f, DeletedLine::Row(2), "Report", "'Data'");
    assert_eq!(from_report("=Data!A5"), "=Data!A5");
    assert_eq!(from_report("='Data'!A5"), "='Data'!A5");
    assert_eq!(from_report("='''Data'''!A5"), "='''Data'''!A4");
    let on_plain = |f: &str| delete_in_formula(f, DeletedLine::Row(2), "Report", "Data");
    assert_eq!(on_plain("='''Data'''!A5"), "='''Data'''!A5");
    assert_eq!(on_plain("=Data!A5"), "=Data!A4");
}

#[test]
fn names_outside_the_sheet_column_range_are_not_references() {
    assert_eq!(row3("=SUM(ZZZ5)"), "=SUM(ZZZ5)");
    assert_eq!(row3("=YTD2024+A5"), "=YTD2024+A4");
    assert_eq!(row3("=XFD5"), "=XFD4");
    assert_eq!(row3("=XFE5"), "=XFE5");
}
