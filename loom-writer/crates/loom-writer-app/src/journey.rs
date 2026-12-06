//! Controller-backed headless acceptance journey for Loom Writer.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use loom_desktop::{FileDialogService, FileFilter};
use loom_test_support::capture::{set_platform, snapshot_component};
use loom_test_support::journey::{record_keyboard_palette_journey, PaletteProbe};
use loom_writer_core::{
    floor_grapheme_boundary, grapheme_count, PageStyle, PageViewport, RichBlock, TextSelection,
};
use slint::{ComponentHandle, Model, PhysicalSize, SharedString};

use crate::cli::Args;
use crate::document_formatting::{
    formatting_state_for_selection, set_selection_list_style, DocumentSelection,
};
use crate::history::{EditorHistory, HistoryKind};
use crate::save_flow::load_file;
use crate::templates::template_document;
use crate::toolbar_commands::apply_layout_breakpoints;
use crate::{
    appearance, apply_shortcut_labels, apply_state, apply_theme, apply_with_history,
    build_writer_registry, configure_direction, headless_default, rebuild_palette,
    sync_headless_local_menu, sync_writer_registry_enablement, window_chrome, wire_palette,
    wire_writer_shared_callbacks, writer_render_projection, GuiState, Theme, WriterApp,
    WriterReviewState,
};

fn capture_writer_journey_step(
    app: &WriterApp,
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
    let file_name = format!("writer-selection-{name}.png");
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

fn wire_writer_journey_callbacks(app: &WriterApp, state: &Rc<GuiState>) {
    wire_writer_shared_callbacks(app, state, None);
}

/// Record the controller-backed Writer editing journey with per-step
/// screenshots and serialized/reopened/exported artifacts.
pub(crate) fn run_journey(args: &Args, out_dir: &str) -> Result<(), String> {
    set_platform();
    let out_dir = Path::new(out_dir);
    std::fs::create_dir_all(out_dir)
        .map_err(|error| format!("create journey output '{}': {error}", out_dir.display()))?;
    let app = WriterApp::new().map_err(|e| e.to_string())?;
    appearance::apply_ui_font(&app, true);
    window_chrome::install(&app);
    if args.perf_hud {
        window_chrome::enable_perf_hud(&app);
    }
    configure_direction(&app, args.rtl);
    apply_theme(&app, &args.theme);
    apply_shortcut_labels(&app);
    sync_headless_local_menu(&app);
    app.global::<Theme>().set_text_scale(args.text_scale);
    app.window()
        .set_size(PhysicalSize::new(args.size.0, args.size.1));
    apply_layout_breakpoints(&app, args.size.0);

    let mut initial_document = match &args.open {
        Some(path) => load_file(Path::new(path))?,
        None => args
            .template
            .map(template_document)
            .unwrap_or_else(|| headless_default(args)),
    };
    if initial_document.is_empty() {
        initial_document.push(RichBlock::new(1, "paragraph", "Draft"));
    }
    initial_document.set_selection(TextSelection::caret(0));

    let save_path = out_dir.join("writer-selection.loomdoc");
    let export_path = out_dir.join("writer-selection.pdf");
    let dialogs: Rc<dyn FileDialogService> = Rc::new(loom_desktop::ScriptedFileDialogs::new(
        [Some(save_path.clone()), None],
        [
            Some(save_path.clone()),
            Some(export_path.clone()),
            None,
            Some(PathBuf::new()),
        ],
    ));
    let mut initial_registry = build_writer_registry();
    let initial_history = EditorHistory::new();
    sync_writer_registry_enablement(&mut initial_registry, &initial_document, &initial_history);
    let state = Rc::new(GuiState {
        current: RefCell::new(initial_document.clone()),
        last_saved: RefCell::new(initial_document.clone()),
        viewport: RefCell::new(PageViewport::default()),
        pointer_anchor: Cell::new(None),
        pointer_active: Cell::new(false),
        save_path: RefCell::new(None),
        compatibility_save: Cell::new(false),
        history: RefCell::new(initial_history),
        history_clock: Cell::new(Instant::now()),
        syncing_editor: Cell::new(false),
        pending_replacement: Cell::new(None),
        dialogs,
        document_filter: FileFilter::new("Writer", ["loomdoc"])
            .map_err(|error| error.to_string())?,
        pdf_filter: FileFilter::new("PDF", ["pdf"]).map_err(|error| error.to_string())?,
        registry: Arc::new(Mutex::new(initial_registry)),
        menu_service: RefCell::new(None),
        last_projected_view_width: Cell::new(0.0),
    });

    wire_writer_journey_callbacks(&app, &state);
    wire_palette(&app);
    rebuild_palette(&app, "");
    apply_state(&app, &state);
    let mut screenshots = Vec::new();
    screenshots.push(capture_writer_journey_step(&app, args, out_dir, "initial")?);

    let before_edit = state.current.borrow().clone();
    let typed_text = format!("{} — typed", before_edit.editor_text());
    app.invoke_document_edited(
        SharedString::from(typed_text.as_str()),
        0,
        typed_text.len().min(i32::MAX as usize) as i32,
    );
    if state.current.borrow().editor_text() != typed_text {
        return Err("journey typing did not update the document".into());
    }
    screenshots.push(capture_writer_journey_step(&app, args, out_dir, "typed")?);

    let selection_end = floor_grapheme_boundary(&typed_text, typed_text.len().min(5));
    app.invoke_selection_changed(0, selection_end.min(i32::MAX as usize) as i32);
    if state.current.borrow().selected_text() != typed_text[..selection_end] {
        return Err("journey selection did not update the document".into());
    }
    if app.get_selection_announcement()
        != format!(
            "Selected {} characters",
            grapheme_count(&typed_text[..selection_end])
        )
    {
        return Err("journey selection announcement is not grapheme-aware".into());
    }
    screenshots.push(capture_writer_journey_step(
        &app, args, out_dir, "selected",
    )?);

    let was_bold = state.current.borrow().blocks.first().is_some_and(|b| {
        b.runs
            .iter()
            .any(|r| r.style.weight == loom_text::FontWeight::Bold)
    });
    let was_italic = state
        .current
        .borrow()
        .blocks
        .first()
        .is_some_and(|b| b.runs.iter().any(|r| r.style.italic));
    if !was_bold {
        app.invoke_toggle_bold();
    }
    if !was_italic {
        app.invoke_toggle_italic();
    }
    app.invoke_select_heading(1);
    let formatted_document = state.current.borrow().clone();
    if formatted_document
        .blocks
        .first()
        .map(|block| block.kind.as_str())
        != Some("heading1")
    {
        return Err("journey heading command did not update the selected paragraph".into());
    }
    if !formatted_document.blocks[0]
        .runs
        .iter()
        .any(|run| run.start == 0 && run.end >= selection_end)
    {
        return Err("journey character formatting did not cover the selection".into());
    }
    let formatting = formatting_state_for_selection(
        &formatted_document,
        DocumentSelection::range(0, selection_end),
    );
    if !formatting.bold || !formatting.italic {
        return Err(format!(
            "journey character formatting did not apply bold and italic (bold={}, italic={})",
            formatting.bold, formatting.italic
        ));
    }
    if !app.get_is_bold() || !app.get_is_italic() {
        return Err(format!(
            "journey toolbar formatting state is stale (bold={}, italic={})",
            app.get_is_bold(),
            app.get_is_italic()
        ));
    }
    let render_rows = app.get_render_blocks();
    if render_rows.row_count() < formatted_document.blocks.len() {
        return Err(format!(
            "journey rich preview is missing block rows (rows={}, blocks={})",
            render_rows.row_count(),
            formatted_document.blocks.len()
        ));
    }
    let first_row = render_rows
        .row_data(0)
        .ok_or("journey rich preview has no first row")?;
    if !first_row
        .segments
        .iter()
        .any(|segment| segment.weight >= 700 && segment.italic)
    {
        return Err("journey rich preview did not project bold and italic text".into());
    }
    screenshots.push(capture_writer_journey_step(
        &app,
        args,
        out_dir,
        "formatted",
    )?);

    for _ in 0..4 {
        app.invoke_undo();
    }
    if *state.current.borrow() != before_edit {
        return Err("journey undo did not restore content and selection".into());
    }
    screenshots.push(capture_writer_journey_step(&app, args, out_dir, "undo")?);

    for _ in 0..4 {
        app.invoke_redo();
    }
    if *state.current.borrow() != formatted_document {
        return Err("journey redo did not restore content and selection".into());
    }
    screenshots.push(capture_writer_journey_step(&app, args, out_dir, "redo")?);

    let baseline_layout = state
        .current
        .borrow()
        .layout(&PageStyle::default(), PageViewport::default())
        .map_err(|error| format!("baseline page layout: {error}"))?;
    app.invoke_page_zoom_changed(1.5);
    app.invoke_page_scroll_changed(0.0, 48.0);
    let zoomed_layout = state
        .current
        .borrow()
        .layout(&PageStyle::default(), *state.viewport.borrow())
        .map_err(|error| format!("zoomed page layout: {error}"))?;
    let baseline_width = baseline_layout
        .page_bounds
        .first()
        .map(|bounds| bounds.width);
    let zoomed_width = zoomed_layout.page_bounds.first().map(|bounds| bounds.width);
    if zoomed_width <= baseline_width {
        return Err(format!(
            "journey page zoom did not change rendered geometry (baseline={baseline_width:?}, zoomed={zoomed_width:?}, controller={:?})",
            state.viewport.borrow().zoom
        ));
    }
    if (state.viewport.borrow().scroll_y - 48.0).abs() > f32::EPSILON {
        return Err("journey page scroll did not reach controller state".into());
    }
    screenshots.push(capture_writer_journey_step(
        &app,
        args,
        out_dir,
        "zoom-scroll",
    )?);

    {
        let mut next = state.current.borrow().clone();
        let sel = next.selection();
        set_selection_list_style(
            &mut next,
            DocumentSelection::range(sel.anchor, sel.focus),
            1,
        );
        next.set_selection(sel);
        apply_with_history(&app, &state, next, HistoryKind::DocumentAction);
    }
    {
        let current = state.current.borrow();
        if !current
            .blocks
            .iter()
            .any(|block| block.kind == "list-bulleted")
        {
            return Err("journey list style did not reach document kinds".into());
        }
        let projection = writer_render_projection(&current, *state.viewport.borrow());
        if !projection
            .0
            .iter()
            .any(|row| row.marker.as_str() == "\u{2022}")
        {
            return Err("journey bulleted list did not project markers".into());
        }
    }
    screenshots.push(capture_writer_journey_step(&app, args, out_dir, "lists")?);
    {
        let mut next = state.current.borrow().clone();
        let sel = next.selection();
        set_selection_list_style(
            &mut next,
            DocumentSelection::range(sel.anchor, sel.focus),
            0,
        );
        next.set_selection(sel);
        apply_with_history(&app, &state, next, HistoryKind::DocumentAction);
    }

    let before_comments = state.current.borrow().comments.len();
    let before_ui_comments = app.get_comment_entries().iter().count();
    app.invoke_add_comment(SharedString::from("Review this opening"));
    {
        let current = state.current.borrow();
        if current.comments.len() != before_comments + 1
            || current
                .comments
                .last()
                .map_or(true, |c| c.body != "Review this opening")
        {
            return Err("journey comment was not added".into());
        }
    }
    if app.get_comment_entries().iter().count() != before_ui_comments + 1 {
        return Err("journey comment entry missing from the UI model".into());
    }
    screenshots.push(capture_writer_journey_step(
        &app, args, out_dir, "comments",
    )?);

    app.invoke_insert_table();
    {
        let current = state.current.borrow();
        let Some(table_block) = current
            .blocks
            .iter()
            .find(|block| block.kind == loom_writer_core::TABLE_BLOCK_KIND)
        else {
            return Err("journey table block was not inserted".into());
        };
        let table = current
            .table_from_block(table_block.id)
            .ok_or("journey table markdown did not parse")?;
        if table.rows.len() != loom_writer_core::INSERT_ROWS {
            return Err("journey table row count mismatch".into());
        }
    }
    screenshots.push(capture_writer_journey_step(&app, args, out_dir, "table")?);

    let portrait_style = state.current.borrow().page.page_style();
    app.invoke_select_orientation(1);
    app.invoke_select_paper_size(1);
    let landscape_style = state.current.borrow().page.page_style();
    if (landscape_style.width_pt, landscape_style.height_pt) != (792.0, 612.0) {
        return Err(format!(
            "journey page setup did not switch to landscape Letter ({:?})",
            (landscape_style.width_pt, landscape_style.height_pt)
        ));
    }
    if app.get_page_width_pt() != 792.0 || app.get_page_height_pt() != 612.0 {
        return Err(format!(
            "journey page geometry was not pushed to the UI ({:?})",
            (app.get_page_width_pt(), app.get_page_height_pt())
        ));
    }
    let _ = portrait_style;
    screenshots.push(capture_writer_journey_step(
        &app,
        args,
        out_dir,
        "page-setup",
    )?);

    app.invoke_save_doc();
    if !save_path.is_file() {
        return Err(format!(
            "journey save did not create {}",
            save_path.display()
        ));
    }
    let saved_document = state.current.borrow().clone();
    let saved_bytes = std::fs::read(&save_path)
        .map_err(|error| format!("read journey document '{}': {error}", save_path.display()))?;
    let reopened_from_bytes = loom_writer_core::load_document(&saved_bytes)
        .map_err(|error| format!("load journey document '{}': {error}", save_path.display()))?;
    if reopened_from_bytes != saved_document {
        return Err("journey package did not preserve content and selection".into());
    }
    screenshots.push(capture_writer_journey_step(&app, args, out_dir, "save")?);

    app.invoke_open_doc();
    if *state.current.borrow() != saved_document {
        return Err("journey save/reopen did not preserve content and selection".into());
    }
    screenshots.push(capture_writer_journey_step(&app, args, out_dir, "reopen")?);

    let before_open_cancel = state.current.borrow().clone();
    app.invoke_open_doc();
    if *state.current.borrow() != before_open_cancel {
        return Err("journey open cancellation mutated the document".into());
    }
    if app.get_status_left() != "Open cancelled" {
        return Err(format!(
            "journey open cancellation status was '{}'",
            app.get_status_left()
        ));
    }
    screenshots.push(capture_writer_journey_step(
        &app,
        args,
        out_dir,
        "open-cancelled",
    )?);

    app.invoke_export_pdf();
    {
        let review = app.global::<WriterReviewState>();
        if !review.get_pdf_export_open() {
            return Err("journey PDF export did not open its view dialog".into());
        }
        review.invoke_export_pdf_view(0);
    }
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
    screenshots.push(capture_writer_journey_step(&app, args, out_dir, "export")?);

    let before_cancel_document = state.current.borrow().clone();
    let before_cancel_history = {
        let history = state.history.borrow();
        (history.undo.len(), history.redo.len(), history.total_bytes)
    };
    app.invoke_export_pdf();
    app.global::<WriterReviewState>().invoke_export_pdf_view(0);
    if *state.current.borrow() != before_cancel_document {
        return Err("journey export cancellation mutated the document".into());
    }
    let after_cancel_history = {
        let history = state.history.borrow();
        (history.undo.len(), history.redo.len(), history.total_bytes)
    };
    if after_cancel_history != before_cancel_history {
        return Err("journey export cancellation mutated history".into());
    }
    if app.get_status_left() != "Export cancelled" {
        return Err(format!(
            "journey export cancellation status was '{}'",
            app.get_status_left()
        ));
    }
    screenshots.push(capture_writer_journey_step(
        &app,
        args,
        out_dir,
        "export-cancelled",
    )?);

    let before_failure_document = state.current.borrow().clone();
    let before_failure_history = {
        let history = state.history.borrow();
        (history.undo.len(), history.redo.len(), history.total_bytes)
    };
    app.invoke_export_pdf();
    app.global::<WriterReviewState>().invoke_export_pdf_view(0);
    if *state.current.borrow() != before_failure_document {
        return Err("journey failed export mutated the document".into());
    }
    let after_failure_history = {
        let history = state.history.borrow();
        (history.undo.len(), history.redo.len(), history.total_bytes)
    };
    if after_failure_history != before_failure_history {
        return Err("journey failed export mutated history".into());
    }
    if !app.get_status_left().starts_with("Export failed:") {
        return Err(format!(
            "journey failed export status was '{}'",
            app.get_status_left()
        ));
    }
    screenshots.push(capture_writer_journey_step(
        &app,
        args,
        out_dir,
        "export-failed",
    )?);

    let palette_report = record_keyboard_palette_journey(&app, "writer", out_dir, "ex")
        .map_err(|error| format!("palette journey failed: {error}"))?;
    if !palette_report.passed {
        return Err("keyboard palette journey invariants failed".into());
    }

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
        "{{\n  \"app\": \"writer\",\n  \"journey\": \"type-select-bold-italic-heading-undo-redo-zoom-save-reopen-export\",\n  \"passed\": true,\n  \"size\": [ {}, {} ],\n  \"selection_announcement\": \"{}\",\n  \"saved_package\": \"{}\",\n  \"exported_pdf\": \"{}\",\n  \"steps\": [ {} ]\n}}\n",
        args.size.0,
        args.size.1,
        app.get_selection_announcement(),
        save_path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("writer-selection.loomdoc"),
        export_path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("writer-selection.pdf"),
        step_json
    );
    std::fs::write(out_dir.join("writer.json"), transcript)
        .map_err(|error| format!("write journey transcript: {error}"))?;
    println!("writer workflow journey: PASS ({})", out_dir.display());
    Ok(())
}

impl PaletteProbe for WriterApp {
    fn palette_open(&self) -> bool {
        self.get_palette_open()
    }

    fn palette_commands(&self) -> usize {
        self.get_palette_commands().row_count()
    }

    fn palette_selected(&self) -> i32 {
        self.get_palette_selected()
    }

    fn palette_query(&self) -> String {
        self.get_palette_query().to_string()
    }

    fn open_palette(&self) {
        self.invoke_open_palette();
    }
}
