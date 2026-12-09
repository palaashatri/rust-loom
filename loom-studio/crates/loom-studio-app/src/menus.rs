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
    "file.export_wav",
    "track.new",
    "transport.play_pause",
    "transport.record",
    "transport.metronome",
    "view.zoom_in",
    "view.zoom_out",
    "view.zoom_actual",
];

/// Queue an accepted native-menu action on Slint's event-loop thread.  The
/// native adapter may receive callbacks from a platform bridge thread, while
/// every Studio callback and document mutation must stay on the UI thread.
pub(crate) fn schedule_studio_menu_action(
    app_ref: &slint::Weak<StudioApp>,
    action: CommandAction,
) -> Result<(), loom_desktop::DesktopError> {
    let id = action.id;
    let error_id = id.clone();
    app_ref
        .upgrade_in_event_loop(move |app| {
            let handled = match id.as_str() {
                "file.new" => {
                    app.invoke_new_song();
                    true
                }
                "file.open" => {
                    app.invoke_open_song();
                    true
                }
                "file.save" => {
                    app.invoke_save_song();
                    true
                }
                "file.save_as" => {
                    app.invoke_save_as_song();
                    true
                }
                "edit.undo" => {
                    app.invoke_undo();
                    true
                }
                "edit.redo" => {
                    app.invoke_redo();
                    true
                }
                "app.palette" => {
                    app.invoke_open_palette();
                    true
                }
                "file.export_wav" => {
                    app.invoke_export_mix(app.get_export_path());
                    true
                }
                "track.new" => {
                    app.invoke_add_track();
                    true
                }
                "transport.play_pause" => {
                    app.invoke_play_pause();
                    true
                }
                "transport.record" => {
                    app.invoke_toggle_record();
                    true
                }
                "transport.metronome" => {
                    app.invoke_toggle_metronome();
                    true
                }
                "view.zoom_in" => {
                    app.set_timeline_zoom((app.get_timeline_zoom() + 0.25).min(4.0));
                    true
                }
                "view.zoom_out" => {
                    app.set_timeline_zoom((app.get_timeline_zoom() - 0.25).max(0.5));
                    true
                }
                "view.zoom_actual" => {
                    app.set_timeline_zoom(1.0);
                    true
                }
                _ => false,
            };
            if !handled {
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
