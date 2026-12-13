//! Native menu bar dispatch, in-window menu projection, and the
//! unsaved-work close guard for Loom Motion.

use std::rc::Rc;

use slint::ComponentHandle as _;

use crate::{save_current_motion, set_status, GuiState, MotionApp};
use loom_desktop::{MenuBarService as _, NativeMenuBar};

/// Commands with a wired Motion callback. Everything else in the standard
/// menu bar stays disabled rather than pretending to work.
pub(crate) const SUPPORTED_COMMANDS: &[&str] = &[
    "file.new",
    "file.open",
    "file.save",
    "file.save_as",
    "file.export_frame",
    "file.export_png_sequence",
    "file.export_video",
    "edit.undo",
    "edit.redo",
    "app.palette",
    "app.quit",
    "help.shortcuts",
    "help.about",
    "comp.new_layer",
    "comp.new_particle_emitter",
    "comp.generate_audio_keyframes",
    "view.inspector",
    "view.zoom_in",
    "view.zoom_out",
    "view.zoom_actual",
];

pub(crate) fn dispatch_motion_command(app: &MotionApp, id: &str) -> bool {
    match id {
        "file.new" => app.invoke_new_comp(),
        "file.open" => app.invoke_open_comp(),
        "file.save" => app.invoke_save_comp(),
        "file.save_as" => app.invoke_save_as_comp(),
        "file.export_frame" => app.invoke_export_frame(),
        "file.export_png_sequence" => app.invoke_export_png_sequence(),
        "file.export_video" => app.invoke_export_video(),
        "edit.undo" => app.invoke_undo(),
        "edit.redo" => app.invoke_redo(),
        "app.palette" | "help.shortcuts" => app.invoke_open_palette(),
        "help.about" => {
            app.set_about_version(env!("CARGO_PKG_VERSION").into());
            app.set_about_open(true);
        }
        "comp.new_layer" => app.invoke_add_layer(),
        "comp.new_particle_emitter" => app.invoke_add_particle_emitter(),
        "comp.generate_audio_keyframes" => app.invoke_generate_audio_keyframes(),
        "view.inspector" => app.set_inspector_expanded(!app.get_inspector_expanded()),
        "view.zoom_in" => app.set_zoom_value((app.get_zoom_value() + 25.0).min(400.0)),
        "view.zoom_out" => app.set_zoom_value((app.get_zoom_value() - 25.0).max(25.0)),
        "view.zoom_actual" => app.set_zoom_value(100.0),
        "app.quit" => {
            app.window()
                .dispatch_event(slint::platform::WindowEvent::CloseRequested);
        }
        _ => return false,
    }
    true
}

pub(crate) fn standard_menu_bar() -> loom_desktop::MenuBar {
    let mut menu_bar = loom_desktop::build_standard_menu_bar(
        "Loom Motion",
        vec![
            loom_desktop::MenuItem::action_with_shortcut(
                "file.export_frame",
                "Export Frame as SVG...",
                loom_desktop::MenuShortcut::primary("E"),
            ),
            loom_desktop::MenuItem::action("file.export_png_sequence", "Export PNG Sequence..."),
            loom_desktop::MenuItem::action("file.export_video", "Export Video (MP4)..."),
        ],
        vec![],
        vec![loom_desktop::MenuItem::check(
            "view.inspector",
            "Inspector",
            true,
        )],
        vec![loom_desktop::Menu::new(
            "Composition",
            vec![
                loom_desktop::MenuItem::action_with_shortcut(
                    "comp.new_layer",
                    "New Motion Layer",
                    loom_desktop::MenuShortcut::primary_shift("N"),
                ),
                loom_desktop::MenuItem::action(
                    "comp.new_particle_emitter",
                    "New Particle Emitter Layer",
                ),
                loom_desktop::MenuItem::action("comp.duplicate_layer", "Duplicate Layer"),
                loom_desktop::MenuItem::action("comp.delete_layer", "Delete Layer"),
                loom_desktop::MenuItem::action(
                    "comp.generate_audio_keyframes",
                    "Generate Audio-Driven Keyframes...",
                ),
            ],
        )],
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
            "About Loom Motion",
        ));
    }
    menu_bar
}

pub(crate) fn sync_motion_menu_state(app: &MotionApp, service: &NativeMenuBar) {
    if let Some(menu_bar) = service.installed_menu_bar() {
        let mut projection = menu_bar.command_state_projection();
        if let Some(mut item) = projection.get("view.inspector").cloned() {
            item.enabled = true;
            item.checked = Some(app.get_inspector_expanded());
            projection.insert(item);
        }
        let _ = service.sync_command_states(&projection);
    }
    let _ = sync(app, service);
}

/// Keep the window open with a Save/Discard/Cancel prompt when the
/// composition has unsaved edits, mirroring Photo's guard.
pub(crate) fn wire_close_guard(app: &MotionApp, state: &Rc<GuiState>) {
    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.window().on_close_requested(move || {
            if let Some(app) = app_ref.upgrade() {
                if state.is_dirty() {
                    app.set_save_changes_document(state.current.borrow().name.clone().into());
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
                match save_current_motion(&app, &state, false) {
                    Ok(true) => {
                        app.set_save_changes_open(false);
                        let _ = slint::quit_event_loop();
                    }
                    Ok(false) => {
                        set_status(&app, "Save cancelled; composition left open");
                    }
                    Err(error) => {
                        set_status(&app, format!("Save failed: {error}"));
                    }
                }
            }
        });
    }
}

loom_desktop::local_menu_bindings!(MotionApp, SUPPORTED_COMMANDS, set_status_left);
