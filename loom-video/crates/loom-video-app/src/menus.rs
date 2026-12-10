//! Menu installation/dispatch bindings and the unsaved-work close
//! guard for Loom Video.

use std::sync::Arc;

use slint::ComponentHandle as _;

use crate::{lock, sync_menu_state, AppState, VideoApp};
use loom_desktop::{CommandAction, MenuActionSink, MenuBar, MenuBarService as _, NativeMenuBar};

impl AppState {
    pub(crate) fn is_dirty(&self) -> bool {
        lock(&self.session).project != *lock(&self.saved_project)
    }

    pub(crate) fn mark_saved(&self) {
        *lock(&self.saved_project) = lock(&self.session).project.clone();
    }
}

pub(crate) const SUPPORTED_COMMANDS: &[&str] = &[
    "file.new",
    "file.open",
    "file.save",
    "file.save_as",
    "edit.undo",
    "edit.redo",
    "app.palette",
    "file.export_video",
    "clip.split",
    "clip.delete",
    "view.inspector",
    "view.zoom_in",
    "view.zoom_out",
    "view.zoom_actual",
    "app.quit",
    "window.minimize",
    "window.zoom",
    "window.bring_all_to_front",
    "help.documentation",
    "help.shortcuts",
    "help.feedback",
];

pub(crate) fn install_video_menu(app: &VideoApp, mut menu_bar: MenuBar) -> Arc<NativeMenuBar> {
    menu_bar.disable_items_except(SUPPORTED_COMMANDS.iter().copied());
    let service = Arc::new(NativeMenuBar::new());
    let _ = service.install_menu_bar(&menu_bar);
    let weak = app.as_weak();
    let menu_service = Arc::downgrade(&service);
    let inspector_app = weak.clone();
    let inspector_menu_service = menu_service.clone();
    app.on_inspector_visibility_changed(move |_visible| {
        if let (Some(app), Some(menu_service)) =
            (inspector_app.upgrade(), inspector_menu_service.upgrade())
        {
            sync_menu_state(&menu_service, &app);
        }
    });
    let sink: MenuActionSink = Arc::new(move |action: CommandAction| {
        let Some(app) = weak.upgrade() else {
            return Ok(());
        };
        match action.id.as_str() {
            "file.new" => app.invoke_new_project(),
            "file.open" => app.invoke_open_project(),
            "file.save" => app.invoke_save_project(),
            "file.save_as" => app.invoke_save_as_project(),
            "edit.undo" => app.invoke_undo(),
            "edit.redo" => app.invoke_redo(),
            "app.palette" => app.invoke_open_palette(),
            "file.export_video" => app.invoke_export_timeline(app.get_export_path()),
            "clip.split" => app.invoke_split_clip(),
            "clip.delete" => app.invoke_remove_clip(),
            "view.inspector" => {
                if app.get_inspector_available() {
                    app.set_show_inspector(!app.get_show_inspector());
                }
            }
            // Scroll anchoring for these zoom changes happens in Rust via
            // the timeline zoom-changed callback (single path for slider,
            // buttons, wheel, and menus); ranges come from timeline_viewport.
            "view.zoom_in" => app.set_timeline_zoom(crate::timeline_viewport::clamp_zoom(
                f64::from(app.get_timeline_zoom()) + 0.5,
            ) as f32),
            "view.zoom_out" => app.set_timeline_zoom(crate::timeline_viewport::clamp_zoom(
                f64::from(app.get_timeline_zoom()) - 0.5,
            ) as f32),
            "view.zoom_actual" => app.set_timeline_zoom(crate::timeline_viewport::MIN_ZOOM as f32),
            "app.quit" => {
                app.window()
                    .dispatch_event(slint::platform::WindowEvent::CloseRequested);
            }
            "help.documentation" => app.set_status_left("Loom Video documentation is local".into()),
            "help.shortcuts" => app.set_status_left("Use Ctrl/Cmd+K for commands".into()),
            "help.feedback" => app.set_status_left("Feedback is unavailable offline".into()),
            _ => {}
        }
        if let Some(menu_service) = menu_service.upgrade() {
            sync_menu_state(&menu_service, &app);
        }
        Ok(())
    });
    let _ = service.register_action_sink(sink);
    service
}

loom_desktop::local_menu_bindings!(VideoApp, SUPPORTED_COMMANDS, set_status_left);

/// Keep the window open with a Save/Discard/Cancel prompt when the project
/// has unsaved edits, mirroring Photo's guard.
pub(crate) fn wire_close_guard(app: &VideoApp, state: &Arc<AppState>) {
    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.window().on_close_requested(move || {
            if let Some(app) = app_ref.upgrade() {
                if state.is_dirty() {
                    app.set_save_changes_document(lock(&state.session).project.name.clone().into());
                    app.set_save_changes_open(true);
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
                app.invoke_save_project();
                if state.is_dirty() {
                    app.set_status_left("Save did not complete; project left open".into());
                } else {
                    app.set_save_changes_open(false);
                    let _ = slint::quit_event_loop();
                }
            }
        });
    }
}
