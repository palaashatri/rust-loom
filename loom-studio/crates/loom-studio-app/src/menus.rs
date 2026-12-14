//! Native menu dispatch, in-window menu bindings, and the unsaved-work
//! close guard for Loom Studio.

use std::rc::Rc;

use slint::ComponentHandle as _;

use crate::{GuiState, StudioApp};
use loom_desktop::CommandAction;

/// Commands the Studio menu dispatcher actually handles.
pub(crate) const SUPPORTED_COMMANDS: &[&str] = &[
    "file.new",
    "file.open",
    "file.save",
    "file.save_as",
    "edit.undo",
    "edit.redo",
    "app.palette",
    "help.shortcuts",
    "help.about",
    "file.export_wav",
    "track.new",
    "transport.play_pause",
    "transport.record",
    "transport.metronome",
    "view.zoom_in",
    "view.zoom_out",
    "view.zoom_actual",
];

pub(crate) fn dispatch_studio_command(app: &StudioApp, id: &str) -> bool {
    match id {
        "file.new" => app.invoke_new_song(),
        "file.open" => app.invoke_open_song(),
        "file.save" => app.invoke_save_song(),
        "file.save_as" => app.invoke_save_as_song(),
        "edit.undo" => app.invoke_undo(),
        "edit.redo" => app.invoke_redo(),
        "app.palette" | "help.shortcuts" => app.invoke_open_palette(),
        "help.about" => {
            app.set_about_version(env!("CARGO_PKG_VERSION").into());
            app.set_about_open(true);
        }
        "file.export_wav" => app.invoke_export_mix(app.get_export_path()),
        "track.new" => app.invoke_add_track(),
        "transport.play_pause" => app.invoke_play_pause(),
        "transport.record" => app.invoke_toggle_record(),
        "transport.metronome" => app.invoke_toggle_metronome(),
        "view.zoom_in" => {
            let next = (app.get_timeline_zoom() + 0.25).min(4.0);
            app.set_timeline_zoom(next);
        }
        "view.zoom_out" => {
            let next = (app.get_timeline_zoom() - 0.25).max(0.5);
            app.set_timeline_zoom(next);
        }
        "view.zoom_actual" => app.set_timeline_zoom(1.0),
        _ => return false,
    }
    true
}

pub(crate) fn standard_menu_bar() -> loom_desktop::MenuBar {
    let mut menu_bar = loom_desktop::build_standard_menu_bar(
        "Loom Studio",
        vec![loom_desktop::MenuItem::action_with_shortcut(
            "file.export_wav",
            "Export Mix as WAV...",
            loom_desktop::MenuShortcut::primary("E"),
        )],
        vec![],
        vec![loom_desktop::MenuItem::check(
            "view.inspector",
            "Inspector",
            true,
        )],
        vec![
            loom_desktop::Menu::new(
                "Track",
                vec![
                    loom_desktop::MenuItem::action_with_shortcut(
                        "track.new",
                        "New Audio Track",
                        loom_desktop::MenuShortcut::primary_shift("N"),
                    ),
                    loom_desktop::MenuItem::action("track.duplicate", "Duplicate Track"),
                    loom_desktop::MenuItem::action("track.delete", "Delete Track"),
                ],
            ),
            loom_desktop::Menu::new(
                "Transport",
                vec![
                    loom_desktop::MenuItem::action_with_shortcut(
                        "transport.play_pause",
                        "Play / Pause",
                        loom_desktop::MenuShortcut::primary("Space"),
                    ),
                    loom_desktop::MenuItem::action("transport.record", "Record"),
                    loom_desktop::MenuItem::action("transport.metronome", "Toggle Metronome"),
                ],
            ),
        ],
    );
    if let Some(help) = menu_bar.menus.iter_mut().find(|m| m.title == "Help") {
        if let Some(item) = help
            .items
            .iter_mut()
            .find(|i| i.id() == Some("help.shortcuts"))
        {
            *item = loom_desktop::MenuItem::action_with_shortcut(
                "help.shortcuts",
                "Keyboard Shortcuts",
                loom_desktop::MenuShortcut::primary_shift("P"),
            );
        }
        help.items.push(loom_desktop::MenuItem::Separator);
        help.items.push(loom_desktop::MenuItem::action(
            "help.about",
            "About Loom Studio",
        ));
    }
    menu_bar
}

pub(crate) fn install_studio_menu(
    app: &StudioApp,
    state: &Rc<GuiState>,
) -> Result<std::sync::Arc<loom_desktop::NativeMenuBar>, String> {
    use loom_desktop::{MenuActionSink, MenuBarService as _, NativeMenuBar};
    let mut menu_bar = standard_menu_bar();
    menu_bar.disable_items_except(SUPPORTED_COMMANDS.iter().copied());
    let menu_service = std::sync::Arc::new(NativeMenuBar::new());
    menu_service
        .install_menu_bar(&menu_bar)
        .map_err(|error| error.to_string())?;
    let app_ref = app.as_weak();
    let sink: MenuActionSink =
        std::sync::Arc::new(move |action| schedule_studio_menu_action(&app_ref, action));
    menu_service
        .register_action_sink(sink)
        .map_err(|error| error.to_string())?;
    app.set_local_menu_visible(!cfg!(target_os = "macos"));
    wire_action(app, menu_service.clone());
    let _ = sync(app, &menu_service);
    wire_close_guard(app, state);
    Ok(menu_service)
}

/// Queue an accepted native-menu action on Slint's event-loop thread.
pub(crate) fn schedule_studio_menu_action(
    app_ref: &slint::Weak<StudioApp>,
    action: CommandAction,
) -> Result<(), loom_desktop::DesktopError> {
    let id = action.id;
    let error_id = id.clone();
    app_ref
        .upgrade_in_event_loop(move |app| {
            if !dispatch_studio_command(&app, &id) {
                app.set_status_right(format!("Unsupported menu command: {id}").into());
            }
        })
        .map_err(|error| {
            loom_desktop::DesktopError::InvalidRequest(format!(
                "failed to schedule Studio menu command {error_id}: {error}"
            ))
        })
}

loom_desktop::local_menu_bindings!(StudioApp, SUPPORTED_COMMANDS, set_status_right);

/// Keep the window open with a Save/Discard/Cancel prompt when the session
/// has unsaved edits, mirroring Photo's guard.
pub(crate) fn wire_close_guard(app: &StudioApp, state: &Rc<GuiState>) {
    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.window().on_close_requested(move || {
            if let Some(app) = app_ref.upgrade() {
                if state.is_dirty() {
                    app.set_save_changes_document(
                        state.session.borrow().project.name.clone().into(),
                    );
                    app.invoke_show_save_changes_dialog();
                    return slint::CloseRequestResponse::KeepWindowShown;
                }
            }
            slint::CloseRequestResponse::HideWindow
        });
    }
    {
        let app_ref = app.as_weak();
        app.on_save_changes_cancel(move || {
            if let Some(app) = app_ref.upgrade() {
                app.set_save_changes_open(false);
            }
        });
    }
    {
        let app_ref = app.as_weak();
        app.on_save_changes_discard(move || {
            if let Some(app) = app_ref.upgrade() {
                app.set_save_changes_open(false);
                let _ = slint::quit_event_loop();
            }
        });
    }
    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.on_save_changes_save(move || {
            if let Some(app) = app_ref.upgrade() {
                app.invoke_save_song();
                if state.is_dirty() {
                    app.set_status_right("Save did not complete; session left open".into());
                } else {
                    app.set_save_changes_open(false);
                    let _ = slint::quit_event_loop();
                }
            }
        });
    }
}
