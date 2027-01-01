use std::rc::Rc;
use std::sync::Arc;

use loom_desktop::{FileFilter, NativeMenuBar};
use loom_sheets_core::{CellRef, Sheet};
use slint::{ComponentHandle, Model};

use crate::command_dispatch::{dispatch_command, dispatch_shortcut};
use crate::local_menu::sheets_menu_bar;
use crate::palette::{dispatch_palette_action, palette_action_for_id, PaletteAction};
use crate::{apply_sheet, register_cell_edit_action, DataToolsState, GuiState, SheetsApp};

fn test_app_and_state() -> (SheetsApp, Rc<GuiState>, Arc<NativeMenuBar>) {
    i_slint_backend_testing::init_no_event_loop();
    let app = SheetsApp::new().expect("create SheetsApp");
    let dialogs = Rc::new(loom_desktop::ScriptedFileDialogs::new([], []));
    let filter = FileFilter::new("Workbook", ["loomtable"]).expect("filter");
    let mut sheet = Sheet::new("Sheet 1");
    sheet.set_str("A1", "Category");
    sheet.set_str("B1", "Amount");
    sheet.set_str("A2", "Alpha");
    sheet.set_str("B2", "10");
    sheet.set_str("A3", "Beta");
    sheet.set_str("B3", "20");
    sheet.set_str("A4", "Alpha");
    sheet.set_str("B4", "30");

    let state = Rc::new(GuiState::new(
        sheet,
        None,
        dialogs,
        filter.clone(),
        filter.clone(),
        filter.clone(),
        filter,
    ));
    let menu = Arc::new(NativeMenuBar::new());
    register_cell_edit_action(&app, &state, &menu);
    super::register_data_tools_actions(&app, &state, &menu);
    apply_sheet(&app, &state);
    (app, state, menu)
}

#[test]
fn find_replace_autofilter_named_ranges_and_validation_wire_through_dispatch_palette_and_menu() {
    let (app, _state, _menu) = test_app_and_state();

    assert!(dispatch_shortcut(&app, "f", false, false));
    assert!(app.global::<DataToolsState>().get_find_open());
    assert!(!app.global::<DataToolsState>().get_find_replace_mode());

    assert!(dispatch_shortcut(&app, "h", false, false));
    assert!(app.global::<DataToolsState>().get_find_open());
    assert!(app.global::<DataToolsState>().get_find_replace_mode());
    app.global::<DataToolsState>().invoke_close_find();
    assert!(!app.global::<DataToolsState>().get_find_open());

    assert_eq!(
        palette_action_for_id("edit.find"),
        Some(PaletteAction::Find)
    );
    assert_eq!(
        palette_action_for_id("edit.replace"),
        Some(PaletteAction::Replace)
    );
    assert_eq!(
        palette_action_for_id("data.toggle_filter"),
        Some(PaletteAction::ToggleAutoFilter)
    );
    assert_eq!(
        palette_action_for_id("data.named_ranges"),
        Some(PaletteAction::NamedRanges)
    );
    assert_eq!(
        palette_action_for_id("data.validation"),
        Some(PaletteAction::DataValidation)
    );
    assert!(dispatch_palette_action(&app, PaletteAction::Find));
    assert!(app.global::<DataToolsState>().get_find_open());

    let bar = sheets_menu_bar();
    let ids: Vec<&str> = bar
        .menus
        .iter()
        .flat_map(|m| m.items.iter())
        .filter_map(|item| match item {
            loom_desktop::MenuItem::Action { id, .. } => Some(id.as_str()),
            _ => None,
        })
        .collect();
    assert!(ids.contains(&"edit.find"));
    assert!(ids.contains(&"edit.replace"));
    assert!(ids.contains(&"data.toggle_filter"));
    assert!(ids.contains(&"data.named_ranges"));
    assert!(ids.contains(&"data.validation"));
}

#[test]
fn find_next_and_replace_all_update_selection_and_cells() {
    let (app, state, _menu) = test_app_and_state();
    let dt = app.global::<DataToolsState>();
    dt.set_find_query("Alpha".into());
    dt.set_replace_text("Gamma".into());
    dt.invoke_find_next();
    assert_eq!(app.get_selected_cell().as_str(), "A2");
    dt.invoke_find_next();
    assert_eq!(app.get_selected_cell().as_str(), "A4");

    dt.invoke_replace_all();
    assert_eq!(
        state.current.borrow().raw(CellRef::parse("A2").unwrap()),
        Some("Gamma")
    );
    assert_eq!(
        state.current.borrow().raw(CellRef::parse("A4").unwrap()),
        Some("Gamma")
    );
}

#[test]
fn autofilter_hides_and_restores_rows_non_destructively() {
    let (app, state, _menu) = test_app_and_state();
    assert!(dispatch_command(&app, "data.toggle_filter"));
    let dt = app.global::<DataToolsState>();
    assert!(dt.get_autofilter_enabled());

    dt.invoke_open_column_filter(0);
    assert!(dt.get_filter_popup_open());
    // Uncheck "Beta" (index 1 in sorted ["Alpha", "Beta"]).
    dt.invoke_toggle_filter_value(1);
    dt.invoke_apply_column_filter();
    assert!(!dt.get_filter_popup_open());
    assert!(state.current.borrow().hidden_rows.contains(&2));
    let materialized_rows: Vec<i32> = app.get_rows().iter().collect();
    assert!(
        !materialized_rows.contains(&2),
        "hidden row 2 must be excluded from materialized rows: {materialized_rows:?}"
    );
    assert!(app.get_grid_row_heights().iter().all(|h| h > 0.0));
    // Data remains intact.
    assert_eq!(
        state.current.borrow().raw(CellRef::parse("A3").unwrap()),
        Some("Beta")
    );

    assert!(dispatch_command(&app, "data.clear_filter"));
    assert!(state.current.borrow().hidden_rows.is_empty());
    assert_eq!(app.get_rows().row_data(2), Some(2));
    assert!(app.get_grid_row_heights().row_data(2).unwrap_or(0.0) > 0.0);
}

#[test]
fn named_ranges_and_data_validation_work_end_to_end() {
    let (app, state, _menu) = test_app_and_state();
    let dt = app.global::<DataToolsState>();

    assert!(dispatch_command(&app, "data.named_ranges"));
    assert!(dt.get_named_ranges_open());
    dt.invoke_save_named_range("Bad Ref A1".into(), "B2:B4".into());
    assert!(!dt.get_named_range_error().is_empty());

    dt.invoke_save_named_range("Amounts".into(), "B2:B4".into());
    assert!(dt.get_named_range_error().is_empty());
    dt.invoke_goto_named_range("Amounts".into());
    assert_eq!(app.get_selection_range().as_str(), "B2:B4");

    // Apply Whole Number 1..=50 validation to B2:B4 and test commit rejection + acceptance.
    dt.set_val_kind(3);
    dt.set_val_min("1".into());
    dt.set_val_max("50".into());
    dt.set_val_error_message("Must be 1..50".into());
    dt.invoke_apply_validation();

    app.set_selected_cell("B2".into());
    app.invoke_commit_selected_cell("999".into());
    assert!(dt.get_val_feedback_error());
    assert!(dt.get_val_feedback().as_str().contains("Must be 1..50"));
    assert_eq!(
        state.current.borrow().raw(CellRef::parse("B2").unwrap()),
        Some("10")
    );

    app.invoke_commit_selected_cell("42".into());
    assert!(!dt.get_val_feedback_error());
    assert_eq!(
        state.current.borrow().raw(CellRef::parse("B2").unwrap()),
        Some("42")
    );
}

#[test]
fn bug_s1_to_s4_regression_tests() {
    let (app, state, menu) = test_app_and_state();
    crate::rich_format_actions::wire(&app, &state, &menu);
    crate::pivot_builder::wire(&app, &state, &menu);
    crate::print_preview::wire_callbacks(&app, &state);
    crate::start_hub::wire(&app, &state, &menu);
    crate::object_actions::register_object_actions(&app, &state, &menu);
    let dt = app.global::<DataToolsState>();

    // BUG-S1: open_find_replace opens Find and increments find_focus_tick.
    let initial_tick = dt.get_find_focus_tick();
    assert!(dispatch_command(&app, "edit.find"));
    assert!(dt.get_find_open());
    assert_eq!(dt.get_find_focus_tick(), initial_tick + 1);

    // BUG-S2 & BUG-S3: dispatch_shortcut for Start Hub vs Conditional Formatting vs worksheet-objects.
    assert!(crate::command_dispatch::dispatch_shortcut(
        &app, "o", true, false
    ));
    assert!(app.global::<crate::StartHubState>().get_open());
    app.global::<crate::StartHubState>().set_open(false);

    let rf = app.global::<crate::CellRichFormat>();
    assert!(crate::command_dispatch::dispatch_shortcut(
        &app, "o", true, true
    ));
    assert!(rf.get_cf_modal_open());

    // ("o", false, true) stays sheets.worksheet-objects (does not open Conditional Formatting or Start Hub).
    rf.set_cf_modal_open(false);
    app.global::<crate::StartHubState>().set_open(false);
    let _ = crate::command_dispatch::dispatch_shortcut(&app, "o", false, true);
    assert!(!rf.get_cf_modal_open());
    assert!(!app.global::<crate::StartHubState>().get_open());

    // macOS Opt+Shift+O ("Ø"/"ø") and Opt+Shift+P ("∏"/"π") when alt == true.
    assert!(crate::command_dispatch::dispatch_shortcut(
        &app, "Ø", true, true
    ));
    assert!(rf.get_cf_modal_open());
    assert!(crate::command_dispatch::dispatch_shortcut(
        &app, "∏", true, true
    ));
    assert!(app.global::<crate::PivotBuilderState>().get_open());

    // BUG-S4: Opening Start Hub / Conditional Formatting / Print Preview / Pivot Builder
    // while Welcome Guide is open closes Welcome Guide.
    app.set_welcome_open(true);
    assert!(crate::command_dispatch::dispatch_shortcut(
        &app, "o", true, false
    ));
    assert!(!app.get_welcome_open());

    app.set_welcome_open(true);
    assert!(crate::command_dispatch::dispatch_shortcut(
        &app, "o", true, true
    ));
    assert!(!app.get_welcome_open());

    app.set_welcome_open(true);
    assert!(dispatch_command(&app, "file.print"));
    assert!(!app.get_welcome_open());
    assert!(app.global::<crate::PrintPreviewState>().get_open());

    app.set_welcome_open(true);
    app.global::<crate::PivotBuilderState>()
        .invoke_open_builder();
    assert!(!app.get_welcome_open());
    assert!(app.global::<crate::PivotBuilderState>().get_open());
}

#[test]
fn form_view_saves_a_record_as_one_undo_step() {
    let (app, state, _menu) = test_app_and_state();
    let raw = |a1: &str| {
        let cell = CellRef::parse(a1).expect("a1");
        state.current.borrow().raw(cell).map(str::to_string)
    };
    dispatch_command(&app, "data.form_view");
    let form = app.global::<crate::FormViewState>();
    assert!(form.get_open());
    assert_eq!((form.get_record(), form.get_total()), (0, 3));
    assert_eq!(
        i_slint_backend_testing::ElementHandle::find_by_accessible_label(&app, "Form view").count(),
        1
    );

    form.invoke_edit(0, "Gamma".into());
    form.invoke_edit(1, "11".into());
    form.invoke_next();
    assert_eq!(
        (raw("A2"), raw("B2")),
        (Some("Gamma".into()), Some("11".into()))
    );
    assert_eq!(form.get_record(), 1);
    assert_eq!(state.undo_stack.borrow().len(), 1);

    form.invoke_add();
    form.invoke_edit(0, "Delta".into());
    form.invoke_done();
    assert_eq!(raw("A5"), Some("Delta".into()));
    assert!(!form.get_open());

    // Escape from the focused field discards the draft.
    dispatch_command(&app, "data.form_view");
    form.invoke_edit(0, "Discarded".into());
    let escape: slint::SharedString = slint::platform::Key::Escape.into();
    app.window()
        .dispatch_event(slint::platform::WindowEvent::KeyPressed { text: escape });
    assert!(!form.get_open());
    assert_eq!(raw("A2"), Some("Gamma".into()));
}

#[test]
fn form_view_blocks_commands_and_closes_when_the_workbook_is_replaced() {
    let (app, state, menu) = test_app_and_state();
    dispatch_command(&app, "data.form_view");
    let form = app.global::<crate::FormViewState>();
    form.invoke_edit(0, "Draft".into());

    // A repeat from the native menu must not reset the drafts or act on the sheet.
    assert!(!dispatch_command(&app, "data.form_view"));
    assert!(!dispatch_command(&app, "file.new"));
    assert_eq!(form.get_fields().row_data(0).unwrap().value, "Draft");

    crate::open_operations::begin_new_workbook(&app, &state, &menu);
    assert!(!form.get_open());
}

#[test]
fn form_view_keeps_a_newer_cell_and_closing_finishes_the_record() {
    let (app, state, _menu) = test_app_and_state();
    let a2 = CellRef { row: 1, col: 0 };
    let form = app.global::<crate::FormViewState>();
    dispatch_command(&app, "data.form_view");
    // The cell changes under the form, as a Save committing a draft does.
    state.current.borrow_mut().set_raw(a2, "Bea");
    form.invoke_done();
    assert_eq!(state.current.borrow().raw(a2), Some("Bea"));

    dispatch_command(&app, "data.form_view");
    form.invoke_edit(0, "Cy".into());
    crate::close_operations::wire_window_close_handler(&app, &state);
    app.window()
        .dispatch_event(slint::platform::WindowEvent::CloseRequested);
    assert!(!form.get_open());
    assert_eq!(state.current.borrow().raw(a2), Some("Cy"));
}

#[test]
fn form_view_save_keeps_the_record_open_and_commits_a_value_changed_back() {
    let (app, state, menu) = test_app_and_state();
    let a2 = CellRef { row: 1, col: 0 };
    let form = app.global::<crate::FormViewState>();
    dispatch_command(&app, "data.form_view");
    form.invoke_edit(0, "Gamma".into());
    crate::data_tools::form_view::commit_before_save(&app, &state, &menu).expect("Gamma commits");
    assert_eq!(state.current.borrow().raw(a2), Some("Gamma"));
    assert!(form.get_open());

    // Back to the value the record showed before the first save.
    form.invoke_edit(0, "Alpha".into());
    crate::data_tools::form_view::commit_before_save(&app, &state, &menu).expect("Alpha commits");
    assert_eq!(state.current.borrow().raw(a2), Some("Alpha"));
    assert!(form.get_open());
}

#[test]
fn form_view_clears_a_refusal_once_the_record_passes() {
    let (app, state, menu) = test_app_and_state();
    listed_a2(&state);
    let form = app.global::<crate::FormViewState>();
    dispatch_command(&app, "data.form_view");
    form.invoke_edit(0, "Zeta".into());
    assert!(crate::data_tools::form_view::commit_before_save(&app, &state, &menu).is_err());
    assert!(!form.get_message().is_empty());

    // Restoring the listed value leaves nothing to commit, and the record passes.
    form.invoke_edit(0, "Alpha".into());
    crate::data_tools::form_view::commit_before_save(&app, &state, &menu).expect("record passes");
    assert!(form.get_message().is_empty());
}

/// A2 must be one of the values in B2:B4, and B2 currently offers it.
fn listed_a2(state: &GuiState) {
    let mut sheet = state.current.borrow_mut();
    sheet.set_str("B2", "Alpha");
    let list =
        loom_sheets_core::CellRange::new(CellRef { row: 1, col: 1 }, CellRef { row: 3, col: 1 });
    let rule = loom_sheets_core::DataValidationRule::new(
        loom_sheets_core::ValidationCriteria::RangeList(list),
        "not in the list",
    );
    let a2 = CellRef { row: 1, col: 0 };
    sheet.set_validation(loom_sheets_core::CellRange::new(a2, a2), rule);
}

#[test]
fn form_view_refuses_a_record_that_breaks_its_own_list_rule() {
    let (app, state, _menu) = test_app_and_state();
    listed_a2(&state);
    let raw = |a1: &str| {
        let cell = CellRef::parse(a1).expect("a1");
        state.current.borrow().raw(cell).map(str::to_string)
    };
    let form = app.global::<crate::FormViewState>();
    // "alpha" passes against the sheet as it is; only the whole record fails.
    // Then the same with A2 left untouched.
    for typed in [Some("alpha"), None] {
        dispatch_command(&app, "data.form_view");
        if let Some(typed) = typed {
            form.invoke_edit(0, typed.into());
        }
        form.invoke_edit(1, "Gamma".into());
        form.invoke_done();
        assert!(form.get_open(), "{typed:?} is no longer listed");
        assert_eq!(
            (raw("A2"), raw("B2")),
            (Some("Alpha".into()), Some("Alpha".into()))
        );
        assert!(state.undo_stack.borrow().is_empty());
        form.set_open(false);
    }
}

#[test]
fn form_view_drafts_are_committed_before_a_workbook_save() {
    let (app, state, menu) = test_app_and_state();
    let a2 = CellRef::parse("A2").expect("a1");
    dispatch_command(&app, "data.form_view");
    app.global::<crate::FormViewState>()
        .invoke_edit(0, "Gamma".into());
    crate::data_tools::form_view::commit_before_save(&app, &state, &menu)
        .expect("a valid draft commits");
    assert_eq!(state.current.borrow().raw(a2), Some("Gamma"));
    assert_eq!(state.undo_stack.borrow().len(), 1);
    // Without an open form there is nothing to commit.
    assert!(crate::data_tools::form_view::commit_before_save(&app, &state, &menu).is_ok());
}

#[test]
fn form_view_save_request_commits_the_draft_first() {
    let (app, state, _menu) = test_app_and_state();
    let a2 = CellRef::parse("A2").expect("a1");
    dispatch_command(&app, "data.form_view");
    app.global::<crate::FormViewState>()
        .invoke_edit(0, "Gamma".into());
    // Save with no file target reports its error; the draft must already be in.
    app.global::<crate::FormViewState>().invoke_save(false);
    assert_eq!(state.current.borrow().raw(a2), Some("Gamma"));
}

#[test]
fn form_view_draft_that_breaks_a_list_rule_stays_unsaved_and_is_reported() {
    let (app, state, menu) = test_app_and_state();
    listed_a2(&state);
    let a2 = CellRef::parse("A2").expect("a1");
    dispatch_command(&app, "data.form_view");
    let form = app.global::<crate::FormViewState>();
    form.invoke_edit(0, "Zeta".into());
    let error = crate::data_tools::form_view::commit_before_save(&app, &state, &menu)
        .expect_err("a draft outside the list must not be saved");
    assert!(error.contains("remains unsaved"), "{error}");
    assert!(form.get_open());
    assert_eq!(form.get_fields().row_data(0).unwrap().value, "Zeta");
    assert_eq!(state.current.borrow().raw(a2), Some("Alpha"));
}

#[test]
fn form_view_accepts_a_list_read_from_another_sheet() {
    let (app, state, _menu) = test_app_and_state();
    listed_a2(&state);
    let mut lookup = Sheet::new("Lookup");
    lookup.set_str("A1", "Delta");
    state.current.borrow_mut().set_str("B3", "=Lookup!A1");
    let current = state.current.borrow().clone();
    *state.sheets.borrow_mut() = vec![current, lookup];

    let form = app.global::<crate::FormViewState>();
    dispatch_command(&app, "data.form_view");
    form.invoke_edit(0, "Delta".into());
    form.invoke_done();
    assert!(!form.get_open(), "{}", form.get_message());
}

#[test]
fn form_view_waits_for_an_unfinished_cell_edit() {
    let (app, state, _menu) = test_app_and_state();
    crate::project_current(&app, &state);
    app.set_formula_edit_buffer("half typed".into());
    dispatch_command(&app, "data.form_view");
    assert!(!app.global::<crate::FormViewState>().get_open());
    assert_eq!(app.get_formula_edit_buffer(), "half typed");
}

#[test]
fn form_view_offers_retry_recovery_when_recovery_was_already_paused_at_opening() {
    let (app, _state, _menu) = test_app_and_state();
    app.set_recovery_paused(true);
    dispatch_command(&app, "data.form_view");
    let form = app.global::<crate::FormViewState>();
    assert!(form.get_open());
    assert!(
        form.get_recovery_paused(),
        "Retry recovery must show when recovery is already paused on opening the form"
    );
}
