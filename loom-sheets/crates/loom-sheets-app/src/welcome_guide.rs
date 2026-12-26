//! Interactive first-run and on-demand Welcome Guide for Loom Sheets.

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use loom_desktop::first_run;
use loom_desktop::settings_file;
use loom_desktop::NativeMenuBar;
use slint::{ComponentHandle, SharedString};

use crate::appearance::APPLICATION_ID;
use crate::{
    apply_sheet, sync_menu_state, sync_sheet_tabs, sync_window_title, GuiState, SheetsApp,
};

/// The shared first-run key (`loom_desktop::first_run`); kept as a local
/// alias so existing tests keep referring to the one canonical name.
#[cfg(test)]
const WELCOME_SEEN_KEY: &str = first_run::WELCOME_GUIDE_SEEN_KEY;

fn mark_seen_at(path: &Path) {
    let _ = first_run::mark_welcome_guide_seen_at(path);
}

/// Opens the Welcome Guide at Step 1 and moves keyboard focus into it.
pub(crate) fn open(app: &SheetsApp) {
    app.global::<crate::StartHubState>().set_open(false);
    app.set_welcome_step(0);
    app.set_welcome_open(true);
    app.invoke_focus_welcome();
}

/// First-launch startup: shows the guide iff this is the first run.
/// Consuming the shared first-run flag persists `welcome_guide_seen`
/// *before* the guide appears, so closing the window while the guide is
/// open cannot bring it back on the next launch (#88, #91). Returns false
/// on later launches, where startup opens the Start Hub instead (#89).
pub(crate) fn show_on_first_run(app: &SheetsApp) -> bool {
    show_on_first_run_at(app, &settings_file::path_for_application(APPLICATION_ID))
}

fn show_on_first_run_at(app: &SheetsApp, settings_path: &Path) -> bool {
    if first_run::consume_welcome_guide_at(settings_path) {
        open(app);
        true
    } else {
        false
    }
}

/// Wires Welcome Guide close and interactive "Try" callbacks.
pub(crate) fn wire(app: &SheetsApp, state: &Rc<GuiState>, menu_service: &Arc<NativeMenuBar>) {
    wire_with_settings_path(
        app,
        state,
        menu_service,
        settings_file::path_for_application(APPLICATION_ID),
    );
}

fn wire_with_settings_path(
    app: &SheetsApp,
    state: &Rc<GuiState>,
    menu_service: &Arc<NativeMenuBar>,
    settings_path: PathBuf,
) {
    {
        let app_ref = app.as_weak();
        let settings_path = settings_path.clone();
        app.on_welcome_close(move || {
            if let Some(app) = app_ref.upgrade() {
                app.set_welcome_open(false);
                mark_seen_at(&settings_path);
                app.invoke_focus_grid();
            }
        });
    }
    {
        let app_ref = app.as_weak();
        let state = Rc::clone(state);
        let menu_service = Arc::clone(menu_service);
        app.on_welcome_try_action(move |action| {
            let Some(app) = app_ref.upgrade() else {
                return;
            };
            app.set_welcome_open(false);
            mark_seen_at(&settings_path);
            match action.as_str() {
                "templates" => {
                    crate::command_dispatch::dispatch_command(&app, "file.new_template");
                }
                "sample-budget" => {
                    load_practice_sheet(&app, &state, &menu_service);
                }
                "add-sheet" => {
                    app.invoke_add_sheet();
                }
                "inspector" => {
                    if !app.get_show_inspector() {
                        crate::command_dispatch::dispatch_command(&app, "view.inspector");
                    }
                    app.set_status_left(
                        "Format Inspector opened — adjust cell formatting or switch to Organize"
                            .into(),
                    );
                }
                "table-menu" => {
                    app.invoke_open_toolbar_menu(3);
                }
                "export-menu" => {
                    app.invoke_open_toolbar_menu(5);
                }
                "palette" => {
                    app.invoke_open_palette();
                }
                _ => {
                    app.invoke_focus_grid();
                }
            }
        });
    }
}

fn load_practice_sheet(app: &SheetsApp, state: &GuiState, menu_service: &Arc<NativeMenuBar>) {
    if crate::mutation_guard::refused(app, state) {
        return;
    }
    if state.is_dirty() || crate::open_operations::has_formula_draft(app) {
        app.set_status_left(SharedString::from(
            "Current workbook has unsaved edits — use New from Template to try an example",
        ));
        app.invoke_focus_grid();
        return;
    }
    if crate::password_prompt::protection_pending() {
        app.set_status_left("Finish the password change first".into());
        return;
    }
    crate::object_actions::cancel_active_gesture(app, state);
    state.open_operations.borrow_mut().document_replaced();
    let sheet = crate::starter_workbook();
    let protection_changed = crate::password_prompt::unprotect();
    state.install_workbook(vec![sheet], 0);
    *state.save_path.borrow_mut() = None;
    *state.import_stem.borrow_mut() = None;
    apply_sheet(app, state);
    sync_sheet_tabs(app, state);
    state.mark_saved();
    sync_window_title(app, state);
    sync_menu_state(menu_service, app, state);
    if protection_changed {
        if let Err(error) = crate::record_workbook_snapshot(state) {
            app.set_status_left(SharedString::from(format!(
                "Workbook update unavailable: {error}"
            )));
            return;
        }
    }
    app.set_status_left(
        "Loaded practice sheet — try editing B2:B4 or inspecting formulas in B5:B6".into(),
    );
    app.invoke_focus_grid();
}

#[cfg(test)]
mod tests {
    use super::*;
    use loom_desktop::{FileFilter, ScriptedFileDialogs};

    #[test]
    fn first_run_shows_the_guide_once_and_marks_seen_before_any_dismissal() {
        crate::set_platform();
        let app = SheetsApp::new().expect("create SheetsApp");
        let dir =
            std::env::temp_dir().join(format!("loom-welcome-first-run-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let settings_path = dir.join(APPLICATION_ID).join("settings.toml");
        settings_file::write(&settings_path, "theme", "dark").expect("write unrelated setting");

        // First launch: guide appears and seen is already persisted, so a
        // window-close quit with the guide still open cannot reopen it.
        assert!(show_on_first_run_at(&app, &settings_path));
        assert!(app.get_welcome_open());
        assert_eq!(
            settings_file::read(&settings_path, WELCOME_SEEN_KEY).as_deref(),
            Some("true")
        );
        assert_eq!(
            settings_file::read(&settings_path, "theme").as_deref(),
            Some("dark"),
            "consuming first run must keep other settings"
        );

        // Dismissing and relaunching must not show it automatically again.
        app.set_welcome_open(false);
        assert!(!show_on_first_run_at(&app, &settings_path));
        assert!(!app.get_welcome_open());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn welcome_guide_seen_flag_persists_in_settings_file() {
        let dir = std::env::temp_dir().join(format!("loom-welcome-pref-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp config dir");
        let path = dir.join(APPLICATION_ID).join("settings.toml");
        assert_ne!(
            settings_file::read(&path, WELCOME_SEEN_KEY).as_deref(),
            Some("true")
        );
        settings_file::write(&path, WELCOME_SEEN_KEY, "true").expect("write welcome_guide_seen");
        assert_eq!(
            settings_file::read(&path, WELCOME_SEEN_KEY).as_deref(),
            Some("true")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn welcome_guide_opens_steps_and_runs_interactive_try_actions() {
        crate::set_platform();
        let app = SheetsApp::new().expect("create SheetsApp");
        let dialogs = Rc::new(ScriptedFileDialogs::new([], []));
        let state = Rc::new(GuiState::new(
            crate::blank_sheet(),
            None,
            dialogs,
            FileFilter::new("Workbook", ["loomtable"]).expect("filter"),
            FileFilter::new("CSV", ["csv"]).expect("filter"),
            FileFilter::new("CSV", ["csv"]).expect("filter"),
            FileFilter::new("Excel", ["xlsx"]).expect("filter"),
        ));
        let menu_service = Arc::new(NativeMenuBar::new());
        let dir = std::env::temp_dir().join(format!("loom-welcome-ui-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let settings_path = dir.join(APPLICATION_ID).join("settings.toml");
        wire_with_settings_path(&app, &state, &menu_service, settings_path.clone());

        open(&app);
        assert!(app.get_welcome_open());
        assert_eq!(app.get_welcome_step(), 0);

        app.invoke_welcome_try_action("palette".into());
        assert!(!app.get_welcome_open());
        assert!(app.get_palette_open());
        assert_eq!(
            settings_file::read(&settings_path, WELCOME_SEEN_KEY).as_deref(),
            Some("true")
        );

        app.set_palette_open(false);
        open(&app);
        app.invoke_welcome_try_action("templates".into());
        assert!(!app.get_welcome_open());
        assert!(app.get_template_chooser_open());

        app.set_template_chooser_open(false);
        open(&app);
        app.invoke_welcome_try_action("table-menu".into());
        assert!(!app.get_welcome_open());
        assert_eq!(app.get_toolbar_menu(), 3);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sample_budget_protects_formula_draft_and_advances_generation() {
        crate::set_platform();
        let app = SheetsApp::new().expect("create SheetsApp");
        let dialogs = Rc::new(ScriptedFileDialogs::new([], []));
        let state = Rc::new(GuiState::new(
            crate::blank_sheet(),
            None,
            dialogs,
            FileFilter::new("Workbook", ["loomtable"]).expect("filter"),
            FileFilter::new("CSV", ["csv"]).expect("filter"),
            FileFilter::new("CSV", ["csv"]).expect("filter"),
            FileFilter::new("Excel", ["xlsx"]).expect("filter"),
        ));
        let menu_service = Arc::new(NativeMenuBar::new());
        let dir =
            std::env::temp_dir().join(format!("loom-welcome-draft-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let settings_path = dir.join(APPLICATION_ID).join("settings.toml");
        wire_with_settings_path(&app, &state, &menu_service, settings_path);

        let initial_gen = state.open_operations.borrow().document_generation();
        state.mark_saved();
        app.set_selection_formula("=1+1".into());
        app.set_formula_edit_buffer("=1+2".into());
        app.invoke_welcome_try_action("sample-budget".into());
        assert_eq!(
            state.open_operations.borrow().document_generation(),
            initial_gen
        );
        assert!(app.get_status_left().contains("unsaved edits"));

        app.set_formula_edit_buffer("=1+1".into());
        app.invoke_welcome_try_action("sample-budget".into());
        assert_eq!(
            state.open_operations.borrow().document_generation(),
            initial_gen + 1
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// #90: Sheets now uses the shared LoomWelcomeGuide shell. The old
    /// test pinned the removed body-scroll/highlights elements inside the
    /// 680px modal's padded bounds; the equivalent property for the shell
    /// is that its card stays inside the window and its header, scrolling
    /// lesson and footer stay inside the card at every scale/RTL/step.
    #[test]
    fn welcome_guide_shell_stays_within_window_and_card_bounds() {
        use i_slint_backend_testing::ElementHandle;

        crate::set_platform();
        for scale in [1.0f32, 1.5, 2.0] {
            for rtl in [false, true] {
                let app = SheetsApp::new().expect("create SheetsApp");
                app.window().set_size(slint::PhysicalSize::new(1280, 800));
                app.set_template_text_scale(scale);
                crate::configure_direction(&app, rtl);
                app.set_welcome_open(true);
                for step in 0..7 {
                    app.set_welcome_step(step);
                    let _ = crate::snapshot_component(&app, 1280.0, 800.0, 1.0)
                        .expect("render Welcome Guide step");
                    let card = ElementHandle::find_by_element_id(&app, "LoomWelcomeGuide::card")
                        .next()
                        .expect("LoomWelcomeGuide::card");
                    let card_left = card.absolute_position().x;
                    let card_top = card.absolute_position().y;
                    let card_right = card_left + card.size().width;
                    let card_bottom = card_top + card.size().height;
                    assert!(
                        card_left >= -0.5
                            && card_top >= -0.5
                            && card_right <= 1280.5
                            && card_bottom <= 800.5,
                        "step {step} scale {scale} rtl={rtl}: card ({card_left:.1},{card_top:.1})..({card_right:.1},{card_bottom:.1}) escapes the 1280x800 window"
                    );

                    for id in [
                        "LoomWelcomeGuide::header-bar",
                        "LoomWelcomeGuide::lesson-scroll",
                        "LoomWelcomeGuide::footer-bar",
                    ] {
                        let el = ElementHandle::find_by_element_id(&app, id)
                            .next()
                            .unwrap_or_else(|| panic!("missing {id}"));
                        let left = el.absolute_position().x;
                        let top = el.absolute_position().y;
                        let right = left + el.size().width;
                        let bottom = top + el.size().height;
                        assert!(
                            left >= card_left - 0.5
                                && right <= card_right + 0.5
                                && top >= card_top - 0.5
                                && bottom <= card_bottom + 0.5,
                            "step {step} scale {scale} rtl={rtl}: {id} ({left:.1},{top:.1})..({right:.1},{bottom:.1}) escapes card ({card_left:.1},{card_top:.1})..({card_right:.1},{card_bottom:.1})"
                        );
                    }
                }
            }
        }
    }
}
