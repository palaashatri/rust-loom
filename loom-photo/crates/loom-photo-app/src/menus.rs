//! Native menu bar construction, command state projection, and dispatch for Loom Photo.

use slint::ComponentHandle;

use crate::{rebuild_palette, set_status, GuiState, PhotoApp};
use loom_desktop::{
    build_standard_menu_bar, CommandAction, CommandState, CommandStateProjection, DesktopError,
    Menu, MenuBar, MenuBarService, MenuItem, MenuShortcut, NativeMenuBar,
};

pub(crate) const SUPPORTED_COMMANDS: &[&str] = &[
    "file.new",
    "file.open",
    "file.save",
    "file.save_as",
    "file.import_image",
    "file.export_png",
    "file.export_jpeg",
    "file.export_ora",
    "file.start_hub",
    "file.welcome_guide",
    "file.export_webp",
    "image.copy_adjustments",
    "image.paste_adjustments",
    "image.revert_original",
    "edit.undo",
    "edit.redo",
    "edit.select_all",
    "edit.deselect",
    "edit.invert_selection",
    "edit.delete_selection",
    "image.auto_enhance",
    "image.auto_levels",
    "image.flip_h",
    "image.flip_v",
    "image.rotate_90",
    "image.flatten",
    "layer.new",
    "layer.adjustment",
    "layer.duplicate",
    "layer.duplicate_selection",
    "layer.rename",
    "layer.lock",
    "layer.merge_down",
    "layer.delete",
    "layer.move_up",
    "layer.move_down",
    "filter.blur",
    "filter.sharpen",
    "filter.high_pass",
    "filter.vignette",
    "filter.grain",
    "filter.split_toning",
    "view.inspector",
    "view.layers",
    "view.compare",
    "view.split_compare",
    "view.grid",
    "view.perf_hud",
    "view.zoom_in",
    "view.zoom_out",
    "view.zoom_actual",
    "view.zoom_fit",
    "app.quit",
    "loom photo.quit",
    "theme.dark",
    "theme.light",
    "theme.high-contrast",
    "theme.high-contrast-light",
    "theme.nord",
    "theme.catppuccin-mocha",
    "theme.catppuccin-latte",
    "theme.monokai-dark",
    "theme.monokai-light",
    "theme.solarized-dark",
    "theme.solarized-light",
    "theme.system",
    "app.palette",
    "help.welcome_guide",
    "help.shortcuts",
    "help.about",
];

pub(crate) fn build_photo_menu_bar(app: &PhotoApp) -> MenuBar {
    let mut menu_bar = build_standard_menu_bar(
        "Loom Photo",
        vec![
            MenuItem::action_with_shortcut(
                "file.import_image",
                "Import Image...",
                MenuShortcut::primary("I"),
            ),
            MenuItem::action_with_shortcut(
                "file.export_png",
                "Export as PNG...",
                MenuShortcut::primary("E"),
            ),
            MenuItem::action("file.export_jpeg", "Export as JPEG..."),
            MenuItem::action("file.export_ora", "Export OpenRaster (.ora)..."),
            MenuItem::action("file.export_webp", "Export as WebP..."),
            MenuItem::Separator,
            MenuItem::action("file.start_hub", "Start Hub..."),
            MenuItem::action("file.welcome_guide", "Welcome Guide"),
        ],
        vec![
            MenuItem::action("edit.deselect", "Deselect"),
            MenuItem::action_with_shortcut(
                "edit.invert_selection",
                "Invert Selection",
                MenuShortcut::primary_shift("I"),
            ),
            MenuItem::action("edit.delete_selection", "Clear Selection Pixels"),
        ],
        vec![
            MenuItem::check("view.inspector", "Inspector", app.get_show_inspector()),
            MenuItem::check("view.layers", "Layers Sidebar", app.get_show_layers()),
            MenuItem::check(
                "view.compare",
                "Compare Original",
                app.get_compare_original(),
            ),
            MenuItem::check(
                "view.split_compare",
                "Split Screen Compare",
                app.global::<crate::PhotoStudioState>().get_split_compare(),
            ),
            MenuItem::check("view.grid", "Canvas Grid", app.get_show_grid()),
            MenuItem::check("view.perf_hud", "Performance HUD", false),
            MenuItem::Separator,
            MenuItem::action("theme.dark", "Theme: Dark"),
            MenuItem::action("theme.light", "Theme: Light"),
            MenuItem::action("theme.high-contrast", "Theme: High Contrast Dark"),
            MenuItem::action("theme.high-contrast-light", "Theme: High Contrast Light"),
            MenuItem::action("theme.nord", "Theme: Nord"),
            MenuItem::action("theme.catppuccin-mocha", "Theme: Catppuccin Mocha"),
            MenuItem::action("theme.catppuccin-latte", "Theme: Catppuccin Latte"),
            MenuItem::action("theme.monokai-dark", "Theme: Monokai Dark"),
            MenuItem::action("theme.monokai-light", "Theme: Monokai Light"),
            MenuItem::action("theme.solarized-dark", "Theme: Solarized Dark"),
            MenuItem::action("theme.solarized-light", "Theme: Solarized Light"),
            MenuItem::action("theme.system", "Theme: System"),
        ],
        vec![
            Menu::new(
                "Image",
                vec![
                    MenuItem::action("image.auto_enhance", "Auto Enhance"),
                    MenuItem::action("image.auto_levels", "Auto Levels"),
                    MenuItem::action("image.copy_adjustments", "Copy Adjustments"),
                    MenuItem::action("image.paste_adjustments", "Paste Adjustments"),
                    MenuItem::action("image.revert_original", "Revert to Original"),
                    MenuItem::Separator,
                    MenuItem::action("image.flip_h", "Flip Horizontal"),
                    MenuItem::action("image.flip_v", "Flip Vertical"),
                    MenuItem::action("image.rotate_90", "Rotate 90° CW"),
                    MenuItem::Separator,
                    MenuItem::action("image.flatten", "Flatten Image"),
                ],
            ),
            Menu::new(
                "Layer",
                vec![
                    MenuItem::action_with_shortcut(
                        "layer.new",
                        "New Layer",
                        MenuShortcut::primary_shift("N"),
                    ),
                    MenuItem::action("layer.adjustment", "New Adjustment Layer"),
                    MenuItem::action("layer.duplicate", "Duplicate Layer"),
                    MenuItem::action_with_shortcut(
                        "layer.duplicate_selection",
                        "Duplicate Selection to Layer",
                        MenuShortcut::primary("J"),
                    ),
                    MenuItem::action("layer.rename", "Rename Layer..."),
                    MenuItem::action("layer.lock", "Lock / Unlock Layer"),
                    MenuItem::action("layer.merge_down", "Merge Down"),
                    MenuItem::action("layer.delete", "Delete Layer"),
                    MenuItem::Separator,
                    MenuItem::action("layer.move_up", "Move Layer Up"),
                    MenuItem::action("layer.move_down", "Move Layer Down"),
                ],
            ),
            Menu::new(
                "Filter",
                vec![
                    MenuItem::action("filter.blur", "Gaussian Blur"),
                    MenuItem::action("filter.sharpen", "Unsharp Mask"),
                    MenuItem::action("filter.high_pass", "High Pass"),
                    MenuItem::action("filter.vignette", "Vignette"),
                    MenuItem::action("filter.grain", "Film Grain"),
                    MenuItem::action("filter.split_toning", "Split Toning"),
                ],
            ),
        ],
    );
    // Help menu: Welcome Guide, Keyboard Shortcuts (opens the command
    // palette), and About are wired end-to-end; the standard documentation
    // and feedback entries stay disabled, as in Sheets/Writer.
    menu_bar.apply_command_state(
        &CommandState::action("help.shortcuts", "Keyboard Shortcuts")
            .with_shortcut(MenuShortcut::primary_shift("P")),
    );
    if let Some(help) = menu_bar.menus.iter_mut().find(|menu| menu.title == "Help") {
        help.items.insert(
            0,
            MenuItem::action_with_shortcut(
                "help.welcome_guide",
                "Welcome Guide",
                MenuShortcut::primary_shift("/"),
            ),
        );
        help.items
            .push(MenuItem::action("help.about", "About Loom Photo"));
    }
    menu_bar.disable_items_except(SUPPORTED_COMMANDS.iter().copied());
    for menu in &mut menu_bar.menus {
        for item in &mut menu.items {
            if let MenuItem::Action { id, label, .. } = item {
                if id == "view.zoom_actual" {
                    *label = "Fit to Window".into();
                }
            }
        }
    }
    menu_bar
}

pub(crate) fn menu_projection(
    menu_service: &NativeMenuBar,
    app: &PhotoApp,
    state: &GuiState,
) -> Result<CommandStateProjection, DesktopError> {
    let menu_bar = menu_service
        .installed_menu_bar()
        .ok_or_else(|| DesktopError::InvalidRequest("Photo menu bar is not installed".into()))?;
    let mut projection = menu_bar.command_state_projection();
    let session = state.session.borrow();
    let layer_count = session.canvas.document.layers.len();
    let active_layer_index = session.canvas.document.active_layer_index;

    let mut undo = projection
        .get("edit.undo")
        .cloned()
        .ok_or_else(|| DesktopError::InvalidRequest("Photo menu is missing edit.undo".into()))?;
    undo.enabled = session.can_undo();
    projection.insert(undo);

    let mut redo = projection
        .get("edit.redo")
        .cloned()
        .ok_or_else(|| DesktopError::InvalidRequest("Photo menu is missing edit.redo".into()))?;
    redo.enabled = session.can_redo();
    projection.insert(redo);

    let mut inspector = projection.get("view.inspector").cloned().ok_or_else(|| {
        DesktopError::InvalidRequest("Photo menu is missing view.inspector".into())
    })?;
    inspector.enabled = app.get_inspector_available();
    inspector.checked = Some(app.get_show_inspector());
    projection.insert(inspector);

    let mut delete = projection
        .get("layer.delete")
        .cloned()
        .ok_or_else(|| DesktopError::InvalidRequest("Photo menu is missing layer.delete".into()))?;
    delete.enabled = layer_count > 1;
    projection.insert(delete);

    let mut move_up = projection.get("layer.move_up").cloned().ok_or_else(|| {
        DesktopError::InvalidRequest("Photo menu is missing layer.move_up".into())
    })?;
    move_up.enabled = active_layer_index < layer_count.saturating_sub(1);
    projection.insert(move_up);

    let mut move_down = projection.get("layer.move_down").cloned().ok_or_else(|| {
        DesktopError::InvalidRequest("Photo menu is missing layer.move_down".into())
    })?;
    move_down.enabled = active_layer_index > 0;
    projection.insert(move_down);

    for (id, enabled, checked) in [
        ("view.layers", true, Some(app.get_show_layers())),
        ("view.compare", true, Some(app.get_compare_original())),
        (
            "view.split_compare",
            true,
            Some(app.global::<crate::PhotoStudioState>().get_split_compare()),
        ),
        ("view.grid", true, Some(app.get_show_grid())),
        (
            "view.perf_hud",
            true,
            Some(app.global::<crate::LoomPerfHudState>().get_enabled()),
        ),
        ("layer.merge_down", active_layer_index > 0, None),
        ("image.flatten", layer_count > 1, None),
        ("edit.deselect", app.get_has_selection(), None),
        ("edit.invert_selection", app.get_has_selection(), None),
        ("edit.delete_selection", app.get_has_selection(), None),
    ] {
        if let Some(mut item) = projection.get(id).cloned() {
            item.enabled = enabled;
            if let Some(c) = checked {
                item.checked = Some(c);
            }
            projection.insert(item);
        }
    }

    Ok(projection)
}

pub(crate) fn sync_menu_state_result(
    menu_service: &NativeMenuBar,
    app: &PhotoApp,
    state: &GuiState,
) -> Result<(), DesktopError> {
    rebuild_palette(app, app.get_palette_query().as_str());
    let projection = menu_projection(menu_service, app, state)?;
    menu_service.sync_command_states(&projection)?;
    let _ = sync(app, menu_service);
    Ok(())
}

pub(crate) fn sync_menu_state(menu_service: &NativeMenuBar, app: &PhotoApp, state: &GuiState) {
    if let Err(error) = sync_menu_state_result(menu_service, app, state) {
        set_status(app, format!("Menu update failed: {error}"));
    }
}

pub(crate) fn dispatch_command(app: &PhotoApp, id: &str) -> bool {
    match id {
        "file.new" => app.invoke_new_project(),
        "file.open" => app.invoke_open_project(),
        "file.save" => app.invoke_save_project(),
        "file.save_as" => app.invoke_save_as_project(),
        "file.import_image" => app.invoke_import_image(),
        "file.export_png" => app.invoke_export_png(),
        "file.export_jpeg" => app.invoke_export_jpeg(),
        "file.export_ora" => app.invoke_export_ora(),
        "file.start_hub"
        | "file.welcome_guide"
        | "file.export_webp"
        | "image.copy_adjustments"
        | "image.paste_adjustments"
        | "image.revert_original" => crate::photo_features::studio_action(app, id),
        "edit.undo" => app.invoke_undo(),
        "edit.redo" => app.invoke_redo(),
        "edit.select_all" => app.invoke_select_all_canvas(),
        "edit.deselect" => app.invoke_clear_selection(),
        "edit.invert_selection" => app
            .global::<crate::PhotoStudioState>()
            .invoke_invert_selection(),
        "edit.delete_selection" => app.invoke_delete_selection(),
        "image.auto_enhance" => app.invoke_auto_enhance(),
        "image.auto_levels" => app.invoke_auto_levels(),
        "image.flip_h" => app.invoke_flip_horizontal(),
        "image.flip_v" => app.invoke_flip_vertical(),
        "image.rotate_90" => app.invoke_rotate_90_cw(),
        "image.flatten" => app.invoke_flatten_image(),
        "layer.new" => app.invoke_add_layer(),
        "layer.adjustment" => app.invoke_add_adjustment(),
        "layer.duplicate" => app.invoke_duplicate_layer(),
        "layer.duplicate_selection" => app
            .global::<crate::PhotoStudioState>()
            .invoke_duplicate_selection_to_layer(),
        "layer.rename" => app.set_rename_layer_open(true),
        "layer.lock" => app.invoke_toggle_layer_lock(),
        "layer.merge_down" => app.invoke_merge_down(),
        "layer.delete" => app.invoke_remove_layer(),
        "layer.move_up" => app.invoke_move_layer(1),
        "layer.move_down" => app.invoke_move_layer(-1),
        "filter.blur" => app.invoke_apply_blur(2),
        "filter.sharpen" => app.invoke_apply_sharpen(1.0),
        "filter.high_pass" => app.invoke_apply_high_pass(2),
        "filter.vignette" => app.invoke_apply_vignette(0.45),
        "filter.grain" => app.invoke_apply_grain(0.25, false),
        "filter.split_toning" => app.invoke_apply_split_toning("warm-cool".into()),
        "view.inspector" => app.invoke_toggle_inspector(),
        "view.layers" => app.invoke_toggle_layers(),
        "view.compare" => app.invoke_toggle_compare(),
        "view.split_compare" => app
            .global::<crate::PhotoStudioState>()
            .invoke_toggle_split_compare(),
        "view.grid" => app.invoke_toggle_grid(),
        "view.perf_hud" => app.invoke_toggle_perf_hud(),
        "view.zoom_in" => {
            let z = app.get_zoom_value();
            app.set_zoom_value((z + 25.0).min(400.0));
        }
        "view.zoom_out" => {
            let z = app.get_zoom_value();
            app.set_zoom_value((z - 25.0).max(25.0));
        }
        "view.zoom_actual" => app.set_zoom_value(100.0),
        "view.zoom_fit" => {
            app.set_zoom_value(72.0);
            app.set_viewport_pan_x(0.0);
            app.set_viewport_pan_y(0.0);
        }
        "app.quit" | "loom photo.quit" => app.invoke_request_quit(),
        id if id.starts_with("theme.") => {
            app.invoke_apply_theme((&id["theme.".len()..]).into());
        }
        "app.palette" | "help.shortcuts" => app.invoke_open_palette(),
        "help.welcome_guide" => app.global::<crate::PhotoWelcomeGuideState>().set_open(true),
        "help.about" => {
            let about = app.global::<crate::PhotoAboutState>();
            about.set_version(env!("CARGO_PKG_VERSION").into());
            about.set_open(true);
        }
        _ => return false,
    }
    true
}

pub(crate) fn is_photo_menu_command(id: &str) -> bool {
    matches!(
        id,
        "file.new"
            | "file.open"
            | "file.save"
            | "file.save_as"
            | "file.import_image"
            | "file.export_png"
            | "file.export_jpeg"
            | "file.export_ora"
            | "file.start_hub"
            | "file.welcome_guide"
            | "file.export_webp"
            | "image.copy_adjustments"
            | "image.paste_adjustments"
            | "image.revert_original"
            | "edit.undo"
            | "edit.redo"
            | "edit.select_all"
            | "edit.deselect"
            | "edit.invert_selection"
            | "edit.delete_selection"
            | "image.auto_enhance"
            | "image.auto_levels"
            | "image.flip_h"
            | "image.flip_v"
            | "image.rotate_90"
            | "image.flatten"
            | "layer.new"
            | "layer.adjustment"
            | "layer.duplicate"
            | "layer.duplicate_selection"
            | "layer.rename"
            | "layer.lock"
            | "layer.merge_down"
            | "layer.delete"
            | "layer.move_up"
            | "layer.move_down"
            | "filter.blur"
            | "filter.sharpen"
            | "filter.high_pass"
            | "filter.vignette"
            | "filter.grain"
            | "filter.split_toning"
            | "view.inspector"
            | "view.layers"
            | "view.compare"
            | "view.split_compare"
            | "view.grid"
            | "view.perf_hud"
            | "view.zoom_in"
            | "view.zoom_out"
            | "view.zoom_actual"
            | "view.zoom_fit"
            | "app.quit"
            | "loom photo.quit"
            | "theme.dark"
            | "theme.light"
            | "theme.high-contrast"
            | "theme.high-contrast-light"
            | "theme.nord"
            | "theme.catppuccin-mocha"
            | "theme.catppuccin-latte"
            | "theme.monokai-dark"
            | "theme.monokai-light"
            | "theme.solarized-dark"
            | "theme.solarized-light"
            | "theme.system"
            | "app.palette"
            | "help.welcome_guide"
            | "help.shortcuts"
            | "help.about"
    )
}

pub(crate) fn schedule_menu_action(
    app_ref: &slint::Weak<PhotoApp>,
    action: CommandAction,
) -> Result<(), DesktopError> {
    if !is_photo_menu_command(&action.id) {
        return Err(DesktopError::InvalidRequest(format!(
            "unsupported Photo menu command {}",
            action.id
        )));
    }
    let id = action.id;
    let error_id = id.clone();
    app_ref
        .upgrade_in_event_loop(move |app| {
            if !dispatch_command(&app, &id) {
                set_status(&app, format!("Unsupported menu command: {id}"));
            }
        })
        .map_err(|error| {
            DesktopError::InvalidRequest(format!(
                "failed to schedule Photo menu command {error_id}: {error}"
            ))
        })
}

loom_desktop::local_menu_bindings!(PhotoApp, SUPPORTED_COMMANDS, set_status_right);
