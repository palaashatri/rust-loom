//! Command palette model, filtering, and invocation for Loom Photo.

use std::rc::Rc;

use slint::{ComponentHandle, Model, SharedString, VecModel};

use crate::{LoomCommandPaletteItem, PaletteAction, PaletteCommand, PhotoApp};

pub(crate) fn palette_action_enabled(app: &PhotoApp, action: &PaletteAction) -> bool {
    match action {
        PaletteAction::Undo => app.get_can_undo(),
        PaletteAction::Redo => app.get_can_redo(),
        PaletteAction::MoveLayer(direction) => {
            if *direction > 0 {
                app.get_can_move_up()
            } else {
                app.get_can_move_down()
            }
        }
        PaletteAction::ToggleInspector => app.get_inspector_available(),
        PaletteAction::RemoveLayer => app.get_layer_labels().row_count() > 1,
        _ => true,
    }
}

pub(crate) fn master_palette(app: &PhotoApp) -> Vec<PaletteCommand> {
    vec![
        PaletteCommand {
            action: PaletteAction::NewProject,
            id: "photo.new",
            label: "New Project",
            shortcut: "Ctrl+N",
        },
        PaletteCommand {
            action: PaletteAction::OpenProject,
            id: "photo.open",
            label: "Open Project",
            shortcut: "Ctrl+O",
        },
        PaletteCommand {
            action: PaletteAction::SaveProject,
            id: "photo.save",
            label: "Save Project",
            shortcut: "Ctrl+S",
        },
        PaletteCommand {
            action: PaletteAction::SaveAsProject,
            id: "photo.save-as",
            label: "Save Project As",
            shortcut: "Ctrl+Shift+S",
        },
        PaletteCommand {
            action: PaletteAction::ImportImage,
            id: "photo.import-image",
            label: "Import PNG or JPEG",
            shortcut: "Ctrl+I",
        },
        PaletteCommand {
            action: PaletteAction::Undo,
            id: "photo.undo",
            label: "Undo",
            shortcut: "Ctrl+Z",
        },
        PaletteCommand {
            action: PaletteAction::Redo,
            id: "photo.redo",
            label: "Redo",
            shortcut: "Ctrl+Shift+Z",
        },
        PaletteCommand {
            action: PaletteAction::AddLayer,
            id: "photo.layer.add",
            label: "Add Pixel Layer",
            shortcut: "",
        },
        PaletteCommand {
            action: PaletteAction::AddAdjustment,
            id: "photo.layer.adjustment",
            label: "Add Adjustment Layer",
            shortcut: "",
        },
        PaletteCommand {
            action: PaletteAction::RemoveLayer,
            id: "photo.layer.remove",
            label: "Remove Selected Layer",
            shortcut: "",
        },
        PaletteCommand {
            action: PaletteAction::MoveLayer(1),
            id: "photo.layer.move-up",
            label: "Move Layer Up",
            shortcut: "",
        },
        PaletteCommand {
            action: PaletteAction::MoveLayer(-1),
            id: "photo.layer.move-down",
            label: "Move Layer Down",
            shortcut: "",
        },
        PaletteCommand {
            action: PaletteAction::SelectTool("Select"),
            id: "photo.tool.select",
            label: "Tool: Select",
            shortcut: "V",
        },
        PaletteCommand {
            action: PaletteAction::SelectTool("Pan"),
            id: "photo.tool.pan",
            label: "Tool: Pan",
            shortcut: "H",
        },
        PaletteCommand {
            action: PaletteAction::Zoom,
            id: "photo.zoom",
            label: "Zoom",
            shortcut: "",
        },
        PaletteCommand {
            action: PaletteAction::ToggleInspector,
            id: "photo.inspector",
            label: "Inspector",
            shortcut: "",
        },
        PaletteCommand {
            action: PaletteAction::ExportPng,
            id: "photo.export-png",
            label: "Export PNG",
            shortcut: "Ctrl+E",
        },
        PaletteCommand {
            action: PaletteAction::ExportJpeg,
            id: "photo.export-jpeg",
            label: "Export JPEG",
            shortcut: "",
        },
        PaletteCommand {
            action: PaletteAction::SelectTool("Brush"),
            id: "photo.tool.brush",
            label: "Tool: Brush",
            shortcut: "B",
        },
        PaletteCommand {
            action: PaletteAction::SelectTool("Eraser"),
            id: "photo.tool.eraser",
            label: "Tool: Eraser",
            shortcut: "E",
        },
        PaletteCommand {
            action: PaletteAction::SelectTool("Clone"),
            id: "photo.tool.clone",
            label: "Tool: Clone Stamp",
            shortcut: "S",
        },
        PaletteCommand {
            action: PaletteAction::SelectTool("Wand"),
            id: "photo.tool.wand",
            label: "Tool: Magic Wand",
            shortcut: "W",
        },
        PaletteCommand {
            action: PaletteAction::SelectTool("Marquee"),
            id: "photo.tool.marquee",
            label: "Tool: Marquee",
            shortcut: "M",
        },
        PaletteCommand {
            action: PaletteAction::SelectTool("Eyedropper"),
            id: "photo.tool.eyedropper",
            label: "Tool: Eyedropper",
            shortcut: "I",
        },
        PaletteCommand {
            action: PaletteAction::SelectTool("Text"),
            id: "photo.tool.text",
            label: "Tool: Text",
            shortcut: "T",
        },
        PaletteCommand {
            action: PaletteAction::SelectTool("Shape"),
            id: "photo.tool.shape",
            label: "Tool: Shape",
            shortcut: "U",
        },
        PaletteCommand {
            action: PaletteAction::SelectTool("Gradient"),
            id: "photo.tool.gradient",
            label: "Tool: Gradient",
            shortcut: "G",
        },
        PaletteCommand {
            action: PaletteAction::SelectTool("Bucket"),
            id: "photo.tool.bucket",
            label: "Tool: Paint Bucket",
            shortcut: "F",
        },
        PaletteCommand {
            action: PaletteAction::Studio("file.start_hub"),
            id: "photo.start-hub",
            label: "Open Start Hub",
            shortcut: "",
        },
        PaletteCommand {
            action: PaletteAction::Studio("file.welcome_guide"),
            id: "photo.welcome-guide",
            label: "Welcome Guide",
            shortcut: "",
        },
        PaletteCommand {
            action: PaletteAction::Studio("file.export_webp"),
            id: "photo.export-webp",
            label: "Export as WebP",
            shortcut: "",
        },
        PaletteCommand {
            action: PaletteAction::Studio("image.copy_adjustments"),
            id: "photo.copy-adjustments",
            label: "Copy Adjustments",
            shortcut: "",
        },
        PaletteCommand {
            action: PaletteAction::Studio("image.paste_adjustments"),
            id: "photo.paste-adjustments",
            label: "Paste Adjustments",
            shortcut: "",
        },
        PaletteCommand {
            action: PaletteAction::Studio("image.revert_original"),
            id: "photo.revert-original",
            label: "Revert to Original",
            shortcut: "",
        },
        PaletteCommand {
            action: PaletteAction::SelectTool("Repair"),
            id: "photo.tool.repair",
            label: "Tool: Repair",
            shortcut: "R",
        },
    ]
    .into_iter()
    .filter(|command| palette_action_enabled(app, &command.action))
    .collect()
}

pub(crate) fn rebuild_palette(app: &PhotoApp, query: &str) {
    let prev_idx = app.get_palette_selected();
    let prev_id = if prev_idx >= 0 {
        app.get_palette_commands()
            .row_data(prev_idx as usize)
            .map(|item| item.id)
    } else {
        None
    };
    let query_lower = query.trim().to_lowercase();
    let items: Vec<LoomCommandPaletteItem> = master_palette(app)
        .into_iter()
        .filter(|c| {
            query_lower.is_empty()
                || c.label.to_lowercase().contains(&query_lower)
                || c.id.to_lowercase().contains(&query_lower)
        })
        .map(|c| LoomCommandPaletteItem {
            id: c.id.into(),
            label: c.label.into(),
            shortcut: c.shortcut.into(),
            enabled: true,
        })
        .collect();
    let next_selected = prev_id
        .and_then(|id| items.iter().position(|item| item.id == id))
        .map(|idx| idx as i32)
        .unwrap_or_else(|| {
            if items.is_empty() {
                0
            } else {
                prev_idx.clamp(0, items.len() as i32 - 1)
            }
        });
    app.set_palette_commands(Rc::new(VecModel::from(items)).into());
    app.set_palette_selected(next_selected);
}

pub(crate) fn wire_palette(app: &PhotoApp) {
    {
        let app_ref = app.as_weak();
        app.on_palette_query_changed(move |query| {
            if let Some(app) = app_ref.upgrade() {
                rebuild_palette(&app, query.as_str());
                app.set_palette_selected(0);
            }
        });
    }
    {
        let app_ref = app.as_weak();
        app.on_palette_move(move |delta| {
            if let Some(app) = app_ref.upgrade() {
                let count = app.get_palette_commands().row_count() as i32;
                if count == 0 {
                    return;
                }
                let next = (app.get_palette_selected() + delta).clamp(0, count - 1);
                app.set_palette_selected(next);
            }
        });
    }
    {
        let app_ref = app.as_weak();
        app.on_palette_key_text(move |text| {
            if let Some(app) = app_ref.upgrade() {
                let mut query = app.get_palette_query().to_string();
                query.push_str(text.as_str());
                let query = SharedString::from(query.as_str());
                app.set_palette_query(query.clone());
                rebuild_palette(&app, query.as_str());
                app.set_palette_selected(0);
            }
        });
    }
    {
        let app_ref = app.as_weak();
        app.on_palette_backspace(move || {
            if let Some(app) = app_ref.upgrade() {
                let mut query = app.get_palette_query().to_string();
                query.pop();
                let query = SharedString::from(query.as_str());
                app.set_palette_query(query.clone());
                rebuild_palette(&app, query.as_str());
                app.set_palette_selected(0);
            }
        });
    }
    {
        let app_ref = app.as_weak();
        app.on_palette_close(move || {
            if let Some(app) = app_ref.upgrade() {
                app.set_palette_open(false);
            }
        });
    }
    {
        let app_ref = app.as_weak();
        app.on_palette_invoked(move |index| {
            if let Some(app) = app_ref.upgrade() {
                let Some(item) = app.get_palette_commands().row_data(index as usize) else {
                    return;
                };
                if !item.enabled {
                    return;
                }
                let command = master_palette(&app)
                    .into_iter()
                    .find(|command| command.id == item.id.as_str())
                    .filter(|command| palette_action_enabled(&app, &command.action));
                if let Some(command) = command {
                    app.set_palette_open(false);
                    match command.action {
                        PaletteAction::NewProject => app.invoke_new_project(),
                        PaletteAction::OpenProject => app.invoke_open_project(),
                        PaletteAction::SaveProject => app.invoke_save_project(),
                        PaletteAction::SaveAsProject => app.invoke_save_as_project(),
                        PaletteAction::ImportImage => app.invoke_import_image(),
                        PaletteAction::Undo => app.invoke_undo(),
                        PaletteAction::Redo => app.invoke_redo(),
                        PaletteAction::AddLayer => app.invoke_add_layer(),
                        PaletteAction::AddAdjustment => app.invoke_add_adjustment(),
                        PaletteAction::RemoveLayer => app.invoke_remove_layer(),
                        PaletteAction::MoveLayer(direction) => app.invoke_move_layer(direction),
                        PaletteAction::SelectTool("Pan") => {
                            let next = !app.get_pan_mode();
                            app.set_pan_mode(next);
                        }
                        PaletteAction::SelectTool(tool) => {
                            app.set_pan_mode(false);
                            app.invoke_select_tool(tool.to_lowercase().into());
                        }
                        PaletteAction::Zoom => {
                            let z = app.get_zoom_value();
                            app.set_zoom_value(if z >= 150.0 { 100.0 } else { z + 25.0 });
                        }
                        PaletteAction::ToggleInspector => app.invoke_toggle_inspector(),
                        PaletteAction::ExportPng => app.invoke_export_png(),
                        PaletteAction::ExportJpeg => app.invoke_export_jpeg(),
                        PaletteAction::Studio(id) => crate::photo_features::studio_action(&app, id),
                    }
                }
            }
        });
    }
}
