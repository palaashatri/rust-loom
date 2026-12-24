//! Native menu bar construction/dispatch, in-window menu bindings, the
//! unsaved-work close guard, and dirty-baseline tracking for Loom Encode.

use std::sync::Arc;

use slint::ComponentHandle as _;

use crate::{snapshot, AppState, EncodeApp};
use loom_desktop::{
    build_standard_menu_bar, CommandAction, DesktopError, Menu, MenuActionSink,
    MenuBarService as _, MenuItem, MenuShortcut, NativeMenuBar,
};

impl AppState {
    pub(crate) fn is_dirty(&self) -> bool {
        self.differs_from_saved(&snapshot(self))
    }

    pub(crate) fn differs_from_saved(&self, queue: &loom_encode_core::EncodeQueue) -> bool {
        *queue
            != *self
                .saved_queue
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub(crate) fn mark_saved(&self) {
        *self
            .saved_queue
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = snapshot(self);
    }
}

/// Commands the Encode menu dispatcher actually handles. The standard
/// inspector check stays disabled because Encode has no inspector toggle.
pub(crate) const SUPPORTED_COMMANDS: &[&str] = &[
    "file.new",
    "file.open",
    "file.save",
    "file.save_as",
    "edit.undo",
    "edit.redo",
    "app.palette",
    "app.quit",
    "help.shortcuts",
    "help.about",
    "queue.add_job",
    "queue.remove_job",
    "queue.start",
    "queue.cancel",
];

pub(crate) fn dispatch_encode_command(app: &EncodeApp, id: &str) -> bool {
    match id {
        "file.new" => app.invoke_new_queue(),
        "file.open" => app.invoke_open_queue(),
        "file.save" => app.invoke_save_queue(),
        "file.save_as" => app.invoke_save_as_queue(),
        "edit.undo" => app.invoke_undo(),
        "edit.redo" => app.invoke_redo(),
        "app.palette" | "help.shortcuts" => app.invoke_open_palette(),
        "help.about" => {
            app.set_about_version(env!("CARGO_PKG_VERSION").into());
            app.set_about_open(true);
        }
        "queue.add_job" => app.invoke_add_job(),
        "queue.remove_job" => app.invoke_remove_job(),
        "queue.start" => app.invoke_start_queue(),
        "queue.cancel" => app.invoke_cancel_queue(),
        "app.quit" => {
            app.window()
                .dispatch_event(slint::platform::WindowEvent::CloseRequested);
        }
        _ => return false,
    }
    true
}

loom_desktop::local_menu_bindings!(EncodeApp, SUPPORTED_COMMANDS, set_status_left);

/// Keep the window open with a Save/Discard/Cancel prompt when the queue
/// has unsaved edits, mirroring Photo's guard.
pub(crate) fn wire_close_guard(app: &EncodeApp, state: &Arc<AppState>) {
    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.window().on_close_requested(move || {
            if let Some(app) = app_ref.upgrade() {
                if state.is_dirty() {
                    app.set_save_changes_document(snapshot(&state).name.clone().into());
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
                app.invoke_save_queue();
                if state.is_dirty() {
                    app.set_status_left("Save did not complete; queue left open".into());
                } else {
                    app.set_save_changes_open(false);
                    let _ = slint::quit_event_loop();
                }
            }
        });
    }
}

/// The standard Encode menu bar shared by the interactive and journey
/// entry points.
pub(crate) fn standard_menu_bar() -> loom_desktop::MenuBar {
    let mut menu_bar = build_standard_menu_bar(
        "Loom Encode",
        vec![],
        vec![],
        vec![MenuItem::check("view.inspector", "Inspector", true)],
        vec![Menu::new(
            "Queue",
            vec![
                MenuItem::action_with_shortcut(
                    "queue.add_job",
                    "Add Transcode Job",
                    MenuShortcut::primary_shift("N"),
                ),
                MenuItem::action("queue.remove_job", "Remove Selected Job"),
                MenuItem::action_with_shortcut(
                    "queue.start",
                    "Start Queue",
                    MenuShortcut::primary("R"),
                ),
                MenuItem::action("queue.cancel", "Cancel Queue"),
            ],
        )],
    );
    if let Some(help) = menu_bar.menus.iter_mut().find(|m| m.title == "Help") {
        if let Some(item) = help
            .items
            .iter_mut()
            .find(|i| i.id() == Some("help.shortcuts"))
        {
            *item = MenuItem::action_with_shortcut(
                "help.shortcuts",
                "Keyboard Shortcuts",
                MenuShortcut::primary_shift("P"),
            );
        }
        help.items.push(MenuItem::Separator);
        help.items
            .push(MenuItem::action("help.about", "About Loom Encode"));
    }
    menu_bar
}

/// Build and install the standard menu bar, register the action sink,
/// show the in-window menu where there is no native one, and wire the
/// unsaved-work close guard. Returns the menu service so the caller
/// keeps it alive for the window's lifetime.
pub(crate) fn install_encode_menu(app: &EncodeApp, state: &Arc<AppState>) -> Arc<NativeMenuBar> {
    let mut menu_bar = standard_menu_bar();
    menu_bar.disable_items_except(SUPPORTED_COMMANDS.iter().copied());
    let menu_service = Arc::new(NativeMenuBar::new());
    let _ = menu_service.install_menu_bar(&menu_bar);
    app.set_local_menu_visible(!cfg!(target_os = "macos"));
    {
        let weak = app.as_weak();
        let sink: MenuActionSink = Arc::new(move |action: CommandAction| {
            let id = action.id;
            let error_id = id.clone();
            weak.upgrade_in_event_loop(move |app| {
                if !dispatch_encode_command(&app, &id) {
                    app.set_status_left(format!("Unsupported menu command: {id}").into());
                }
            })
            .map_err(|error| {
                DesktopError::InvalidRequest(format!(
                    "failed to schedule Encode menu command {error_id}: {error}"
                ))
            })
        });
        let _ = menu_service.register_action_sink(sink);
    }
    wire_action(app, menu_service.clone());
    let _ = sync(app, &menu_service);
    wire_close_guard(app, state);
    menu_service
}
