//! Headless screenshot capture and scripted direct-manipulation journey runner.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use loom_desktop::{FileDialogService, FileFilter, NativeFileDialogs};
use loom_present_core::{export_pdf, load_presentation_session, PresentationDocument};
use loom_test_support::capture::{set_platform, snapshot_component};
use slint::{ComponentHandle, Global, PhysicalSize, SharedString};

use crate::{
    appearance, cli::Args, configure_direction, configure_responsive_layout, deck_guard,
    element_style_ui, initial_session, rebuild_palette, refresh, window_chrome, wire_app_callbacks,
    wire_palette, DragState, GuiState, PresentApp, Theme,
};

pub(crate) fn render_headless(args: &Args, output: &str) -> Result<(), String> {
    set_platform();

    let app = PresentApp::new().map_err(|error| error.to_string())?;
    window_chrome::install(&app);
    configure_direction(&app, args.rtl);
    appearance::apply_id(&app, &args.theme);
    Theme::get(&app).set_text_scale(args.text_scale);
    appearance::apply_ui_font(&app, true);
    let inspector_available = configure_responsive_layout(&app, args.size);
    let initial = initial_session(args)?;
    let state = GuiState {
        last_saved: RefCell::new(initial.document.clone()),
        last_saved_transitions: RefCell::new(initial.transitions.clone()),
        session: RefCell::new(initial),
        selected_element: Cell::new(0),
        inspector_available: Cell::new(inspector_available),
        save_path: RefCell::new(args.open.as_ref().map(PathBuf::from)),
        pending_replacement: Cell::new(None),
        dialogs: Rc::new(NativeFileDialogs),
        deck_filter: FileFilter::new("Loom Present deck", ["loomdeck"])
            .map_err(|error| error.to_string())?,
        pdf_filter: FileFilter::new("PDF document", ["pdf"]).map_err(|error| error.to_string())?,
        menu_service: None,
        drag_state: RefCell::new(DragState::default()),
    };
    element_style_ui::parity_ui::wire_desktop_polish(&app);
    if args.perf_hud {
        element_style_ui::parity_ui::enable_perf_hud(&app);
    }
    refresh(&app, &state);
    if args.palette {
        app.set_palette_query(SharedString::from("ex"));
        rebuild_palette(&app, "ex");
        app.set_palette_selected(1);
        app.set_palette_open(true);
    }
    if args.theme_chooser {
        app.set_theme_chooser_open(true);
    }
    let image = snapshot_component(
        &app,
        args.size.0 as f32,
        args.size.1 as f32,
        args.scale_factor,
    )
    .map_err(|error| error.to_string())?;
    loom_test_support::png::save_png(Path::new(output), &image).map_err(|error| error.to_string())
}

fn capture_present_journey_step(
    app: &PresentApp,
    args: &Args,
    out_dir: &Path,
    name: &str,
) -> Result<String, String> {
    let image = snapshot_component(
        app,
        args.size.0 as f32,
        args.size.1 as f32,
        args.scale_factor,
    )
    .map_err(|error| format!("capture {name}: {error}"))?;
    let file_name = format!("present-manipulation-{name}.png");
    let path = out_dir.join(&file_name);
    loom_test_support::png::save_png(&path, &image)
        .map_err(|error| format!("save {file_name}: {error}"))?;
    let decoded = loom_test_support::png::load_png(&path)
        .map_err(|error| format!("validate {file_name}: {error}"))?;
    if decoded.dimensions() != (args.size.0, args.size.1) {
        return Err(format!(
            "invalid {file_name} dimensions: {:?}",
            decoded.dimensions()
        ));
    }
    Ok(file_name)
}

/// Whether two saved documents are identical, including the slide they open on:
/// used to check that a saved file reopens as the same deck.
pub(crate) fn presentation_documents_match(
    left: &PresentationDocument,
    right: &PresentationDocument,
) -> bool {
    left.active_index == right.active_index && deck_guard::content_matches(left, right)
}

/// Record the controller-backed direct manipulation journey with per-step
/// screenshots and serialized/reopened/exported artifacts.
pub(crate) fn run_journey(args: &Args, out_dir: &str) -> Result<(), String> {
    set_platform();
    let out_dir = Path::new(out_dir);
    std::fs::create_dir_all(out_dir)
        .map_err(|error| format!("create journey output '{}': {error}", out_dir.display()))?;

    let app = PresentApp::new().map_err(|error| error.to_string())?;
    appearance::apply_ui_font(&app, true);
    window_chrome::install(&app);
    configure_direction(&app, args.rtl);
    appearance::apply_id(&app, &args.theme);
    Theme::get(&app).set_text_scale(args.text_scale);
    let inspector_available = configure_responsive_layout(&app, args.size);
    let save_path = out_dir.join("present-manipulation.loomdeck");
    let export_path = out_dir.join("present-manipulation.pdf");
    let dialogs: Rc<dyn FileDialogService> = Rc::new(loom_desktop::ScriptedFileDialogs::new(
        [Some(save_path.clone())],
        [Some(save_path.clone()), Some(export_path.clone())],
    ));
    let initial = initial_session(args)?;
    let state = Rc::new(GuiState {
        last_saved: RefCell::new(initial.document.clone()),
        last_saved_transitions: RefCell::new(initial.transitions.clone()),
        session: RefCell::new(initial),
        pending_replacement: Cell::new(None),
        selected_element: Cell::new(0),
        inspector_available: Cell::new(inspector_available),
        save_path: RefCell::new(None),
        dialogs,
        deck_filter: FileFilter::new("Loom Present deck", ["loomdeck"])
            .map_err(|error| error.to_string())?,
        pdf_filter: FileFilter::new("PDF document", ["pdf"]).map_err(|error| error.to_string())?,
        menu_service: None,
        drag_state: RefCell::new(DragState::default()),
    });

    if args.perf_hud {
        element_style_ui::parity_ui::enable_perf_hud(&app);
    }
    refresh(&app, &state);
    wire_app_callbacks(&app, &state);
    wire_palette(&app);
    rebuild_palette(&app, "");
    app.window()
        .set_size(PhysicalSize::new(args.size.0, args.size.1));

    let mut screenshots = Vec::new();
    screenshots.push(capture_present_journey_step(
        &app, args, out_dir, "initial",
    )?);

    app.invoke_add_shape();
    let shape_index = {
        let session = state.session.borrow();
        let slide = session
            .document
            .active_slide()
            .ok_or("journey has no active slide after adding a shape")?;
        slide
            .elements
            .len()
            .checked_sub(1)
            .ok_or("shape was not added")?
    };
    app.invoke_select_element(shape_index as i32);
    let (shape_id, shape_x, shape_y) = {
        let session = state.session.borrow();
        let slide = session
            .document
            .active_slide()
            .ok_or("journey slide disappeared")?;
        let element = slide
            .elements
            .get(shape_index)
            .ok_or("journey shape index is invalid")?;
        if !session.selected_elements.contains(&element.id) {
            return Err("journey shape was not selected".into());
        }
        (element.id.clone(), element.x, element.y)
    };
    let baseline_document = state.session.borrow().document.clone();
    screenshots.push(capture_present_journey_step(
        &app,
        args,
        out_dir,
        "add-select",
    )?);

    app.invoke_element_pressed(shape_index as i32, false);
    app.invoke_element_moved(
        shape_index as i32,
        90.0 + 3.0 - shape_x,
        230.0 + 1.0 - shape_y,
    );
    if state.drag_state.borrow().guides.is_empty() {
        return Err("journey move did not produce snap guides".into());
    }
    screenshots.push(capture_present_journey_step(
        &app,
        args,
        out_dir,
        "move-snap-guides",
    )?);
    app.invoke_element_released(shape_index as i32);
    let moved = {
        let session = state.session.borrow();
        session
            .document
            .active_slide()
            .and_then(|slide| slide.elements.iter().find(|element| element.id == shape_id))
            .cloned()
            .ok_or("journey moved shape disappeared")?
    };
    if (moved.x - 90.0).abs() > 0.001 || (moved.y - 230.0).abs() > 0.001 {
        return Err(format!(
            "journey snap landed at ({:.3}, {:.3}), expected (90, 230)",
            moved.x, moved.y
        ));
    }

    app.invoke_handle_pressed(shape_index as i32, "se".into(), false);
    app.invoke_handle_moved(shape_index as i32, "se".into(), 60.0, 40.0);
    screenshots.push(capture_present_journey_step(&app, args, out_dir, "resize")?);
    app.invoke_handle_released(shape_index as i32, "se".into());
    let resized = {
        let session = state.session.borrow();
        session
            .document
            .active_slide()
            .and_then(|slide| slide.elements.iter().find(|element| element.id == shape_id))
            .cloned()
            .ok_or("journey resized shape disappeared")?
    };
    if (resized.width - 360.0).abs() > 0.001 || (resized.height - 180.0).abs() > 0.001 {
        return Err(format!(
            "journey resize landed at {:.3}x{:.3}, expected 360x180",
            resized.width, resized.height
        ));
    }

    app.invoke_handle_pressed(shape_index as i32, "rotate".into(), false);
    app.invoke_handle_moved(shape_index as i32, "rotate".into(), 60.0, 0.0);
    screenshots.push(capture_present_journey_step(&app, args, out_dir, "rotate")?);
    app.invoke_handle_released(shape_index as i32, "rotate".into());
    let rotated = {
        let session = state.session.borrow();
        session
            .document
            .active_slide()
            .and_then(|slide| slide.elements.iter().find(|element| element.id == shape_id))
            .cloned()
            .ok_or("journey rotated shape disappeared")?
    };
    if (rotated.rotation_deg - 30.0).abs() > 0.001 {
        return Err(format!(
            "journey rotation landed at {:.3}, expected 30",
            rotated.rotation_deg
        ));
    }

    app.invoke_undo();
    let undone = {
        let session = state.session.borrow();
        session
            .document
            .active_slide()
            .and_then(|slide| slide.elements.iter().find(|element| element.id == shape_id))
            .cloned()
            .ok_or("journey undo removed the shape")?
    };
    if (undone.x - resized.x).abs() > 0.001
        || (undone.y - resized.y).abs() > 0.001
        || (undone.width - resized.width).abs() > 0.001
        || (undone.height - resized.height).abs() > 0.001
        || undone.rotation_deg.abs() > 0.001
    {
        return Err(format!(
            "journey undo did not restore resized geometry: ({:.3}, {:.3}, {:.3}, {:.3}, {:.3})",
            undone.x, undone.y, undone.width, undone.height, undone.rotation_deg
        ));
    }
    screenshots.push(capture_present_journey_step(&app, args, out_dir, "undo")?);

    let saved_document = state.session.borrow().document.clone();
    app.invoke_save_deck();
    if !save_path.is_file() {
        return Err(format!(
            "journey save did not create {}",
            save_path.display()
        ));
    }
    let saved_bytes = std::fs::read(&save_path)
        .map_err(|error| format!("read journey deck '{}': {error}", save_path.display()))?;
    let reopened_from_bytes = load_presentation_session(&saved_bytes)
        .map_err(|error| format!("load journey deck '{}': {error}", save_path.display()))?;
    if !presentation_documents_match(&reopened_from_bytes.document, &saved_document) {
        return Err("journey package bytes did not preserve the saved document".into());
    }
    screenshots.push(capture_present_journey_step(&app, args, out_dir, "save")?);

    app.invoke_open_deck();
    if !presentation_documents_match(&state.session.borrow().document, &saved_document) {
        return Err("journey save/reopen did not preserve document geometry".into());
    }
    screenshots.push(capture_present_journey_step(&app, args, out_dir, "reopen")?);

    app.invoke_toggle_preview_mode();
    if !app.get_is_preview_mode() {
        return Err("journey Present mode toggle was not applied".into());
    }
    screenshots.push(capture_present_journey_step(
        &app,
        args,
        out_dir,
        "present-mode",
    )?);

    app.invoke_export_pdf();
    if !export_path.is_file() {
        return Err(format!(
            "journey export did not create {}",
            export_path.display()
        ));
    }
    let pdf_bytes = std::fs::read(&export_path)
        .map_err(|error| format!("read journey PDF '{}': {error}", export_path.display()))?;
    if !pdf_bytes.starts_with(b"%PDF") {
        return Err("journey export did not produce a PDF payload".into());
    }
    let baseline_pdf = export_pdf(&baseline_document);
    if pdf_bytes == baseline_pdf {
        return Err("journey PDF did not encode edited geometry or rotation".into());
    }
    screenshots.push(capture_present_journey_step(
        &app,
        args,
        out_dir,
        "export-pdf",
    )?);

    for entry in std::fs::read_dir(out_dir)
        .map_err(|error| format!("read journey output '{}': {error}", out_dir.display()))?
    {
        let path = entry
            .map_err(|error| format!("read journey output entry: {error}"))?
            .path();
        if path.extension().and_then(|extension| extension.to_str()) == Some("png") {
            let image = loom_test_support::png::load_png(&path)
                .map_err(|error| format!("validate journey PNG '{}': {error}", path.display()))?;
            if image.dimensions() != args.size {
                return Err(format!(
                    "journey PNG '{}' has dimensions {:?}, expected {:?}",
                    path.display(),
                    image.dimensions(),
                    args.size
                ));
            }
        }
    }

    let step_json = screenshots
        .iter()
        .map(|screenshot| format!("{{\"screenshot\":\"{screenshot}\"}}"))
        .collect::<Vec<_>>()
        .join(",");
    let transcript = format!(
        "{{\n  \"app\": \"present\",\n  \"journey\": \"add-shape-select-move-snap-resize-rotate-undo-save-reopen-present-export\",\n  \"passed\": true,\n  \"size\": [ {}, {} ],\n  \"saved_package\": \"{}\",\n  \"exported_pdf\": \"{}\",\n  \"steps\": [ {} ]\n}}\n",
        args.size.0,
        args.size.1,
        save_path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("present-manipulation.loomdeck"),
        export_path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("present-manipulation.pdf"),
        step_json
    );
    std::fs::write(out_dir.join("present.json"), transcript)
        .map_err(|error| format!("write journey transcript: {error}"))?;
    println!("present journey: PASS ({})", out_dir.display());
    Ok(())
}
