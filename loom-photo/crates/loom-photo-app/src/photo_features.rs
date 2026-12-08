//! Start Hub, Welcome Guide, color picker, gradient/bucket tools, adjustment copy/paste,
//! tone-curve points, and WebP export wiring for Loom Photo.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use loom_desktop::{FileFilter, SaveFileRequest};
use loom_photo_core::paint_tools::{
    apply_gradient, encode_webp, estimate_export_bytes, flood_fill, tone_lut_from_points,
    GradientKind, GradientSpec,
};
use loom_photo_core::{
    Layer, LayerKind, PhotoCanvas, PhotoDocument, PhotoSession, RgbaImage, ToneCurveLUT,
};
use slint::ComponentHandle;

use crate::{
    canvas_tools, desktop_polish, mark_clean, mark_mutated, refresh_photo_with_state, sample_doc,
    set_status, GuiState, PhotoApp, PhotoColorPickerState, PhotoStartHubState, PhotoStudioState,
    PhotoWelcomeGuideState,
};

pub(crate) const TOOL_GRADIENT: i32 = 10;
pub(crate) const TOOL_BUCKET: i32 = 11;

thread_local! {
    static GRADIENT_START: Cell<Option<(f32, f32)>> = const { Cell::new(None) };
    static COPIED_ADJUSTMENTS: RefCell<Vec<(String, f32)>> = const { RefCell::new(Vec::new()) };
}

fn is_paint_tool(tool: i32) -> bool {
    matches!(tool, 1 | 4 | 5 | 9 | TOOL_GRADIENT | TOOL_BUCKET)
}

/// Applies `op` to the active unlocked pixel layer's raster in layer space, with one checkpoint.
fn edit_active_pixel(
    session: &mut PhotoSession,
    op: impl FnOnce(&mut RgbaImage) -> Result<(), String>,
) -> Result<(), String> {
    let active = session
        .canvas
        .document
        .active_layer()
        .ok_or("no active layer")?;
    if active.locked {
        return Err("Active layer is locked".into());
    }
    if active.kind != LayerKind::Pixel {
        return Err("select a pixel layer first".into());
    }
    let id = active.id.clone();
    let mut image = session
        .canvas
        .layer_image(&id)
        .ok_or("active pixel layer has no raster payload")?
        .clone();
    op(&mut image)?;
    session.checkpoint();
    if let Err(e) = session.canvas.set_layer_image(&id, image) {
        let _ = session.undo();
        return Err(e);
    }
    Ok(())
}

fn warn_non_pixel(app: &PhotoApp, state: &GuiState) {
    let kind = state
        .session
        .borrow()
        .canvas
        .document
        .active_layer()
        .map(|l| format!("{:?}", l.kind))
        .unwrap_or_default();
    desktop_polish::push_toast(
        app,
        format!("{kind} layers can't be painted. Use 'New Pixel Layer' in the tool options bar."),
        "warning",
    );
}

/// Pointer-down hook. Returns true when the event was consumed (gradient start / bucket fill).
pub(crate) fn pointer_down(
    app: &PhotoApp,
    state: &Rc<GuiState>,
    tool: i32,
    dx: f32,
    dy: f32,
) -> bool {
    if is_paint_tool(tool) && !app.get_edit_mask() {
        let non_pixel = state
            .session
            .borrow()
            .canvas
            .document
            .active_layer()
            .is_some_and(|l| l.kind != LayerKind::Pixel);
        if non_pixel {
            warn_non_pixel(app, state);
            return true;
        }
    }
    match tool {
        TOOL_GRADIENT => {
            GRADIENT_START.with(|g| g.set(Some((dx, dy))));
            true
        }
        TOOL_BUCKET => {
            let (fg, tol) = (
                state.interaction.borrow().brush_color,
                app.global::<PhotoStudioState>()
                    .get_fill_tolerance()
                    .clamp(0.0, 128.0) as u8,
            );
            let res = {
                let mut session = state.session.borrow_mut();
                canvas_tools::doc_to_active_layer_point(&session, dx, dy).and_then(|(lx, ly)| {
                    let mut n = 0usize;
                    edit_active_pixel(&mut session, |img| {
                        n = flood_fill(img, lx.round() as i32, ly.round() as i32, fg, tol);
                        Ok(())
                    })
                    .map(|_| n)
                })
            };
            finish(app, state, res.map(|n| format!("Filled {n} px")));
            true
        }
        _ => false,
    }
}

/// Pointer-up hook. Returns true when a gradient drag was completed.
pub(crate) fn pointer_up(app: &PhotoApp, state: &Rc<GuiState>, nx: f32, ny: f32) -> bool {
    if app.get_active_tool() != TOOL_GRADIENT {
        return false;
    }
    let Some((sx, sy)) = GRADIENT_START.with(|g| g.take()) else {
        return false;
    };
    let (ex, ey) = {
        let s = state.session.borrow();
        canvas_tools::norm_to_doc(&s, nx, ny)
    };
    let (fg, bg) = {
        let i = state.interaction.borrow();
        (i.brush_color, i.bg_color)
    };
    let kind = if app.global::<PhotoStudioState>().get_gradient_kind() == 1 {
        GradientKind::Radial
    } else {
        GradientKind::Linear
    };
    let res = {
        let mut session = state.session.borrow_mut();
        let p0 = canvas_tools::doc_to_active_layer_point(&session, sx, sy);
        let p1 = canvas_tools::doc_to_active_layer_point(&session, ex, ey);
        match (p0, p1) {
            (Ok(a), Ok(b)) => edit_active_pixel(&mut session, |img| {
                apply_gradient(
                    img,
                    GradientSpec {
                        from: (a.0.round() as i32, a.1.round() as i32),
                        to: (b.0.round() as i32, b.1.round() as i32),
                        start: fg,
                        end: bg,
                        kind,
                    },
                );
                Ok(())
            })
            .map(|_| "Applied gradient".to_string()),
            (Err(e), _) | (_, Err(e)) => Err(e),
        }
    };
    finish(app, state, res);
    true
}

fn finish(app: &PhotoApp, state: &Rc<GuiState>, res: Result<String, String>) {
    match res {
        Ok(msg) => {
            mark_mutated(state);
            let _ = refresh_photo_with_state(app, state);
            set_status(app, msg);
        }
        Err(e) => desktop_polish::push_toast(app, e, "warning"),
    }
}

fn replace_document(app: &PhotoApp, state: &Rc<GuiState>, canvas: PhotoCanvas, label: &str) {
    *state.session.borrow_mut() = PhotoSession::new(canvas);
    *state.save_path.borrow_mut() = None;
    state.interaction.borrow_mut().wand_mask = None;
    mark_clean(state);
    let _ = refresh_photo_with_state(app, state);
    app.global::<PhotoStartHubState>().set_open(false);
    desktop_polish::push_toast(app, format!("Created {label}"), "success");
}

fn template_canvas(id: &str) -> Result<(PhotoCanvas, String), String> {
    let (w, h, dpi, name) = match id {
        "alpine-golden-hour" => {
            return sample_doc::sample_canvas().map(|c| (c, "Alpine Golden Hour".to_string()))
        }
        "4k-16-9" => (3840, 2160, 144, "4K 16:9"),
        "square-1-1" => (1080, 1080, 144, "Square 1:1"),
        "portrait-4-5" => (1080, 1350, 144, "Portrait 4:5"),
        "print-a4-300dpi" => (2480, 3508, 300, "Print A4 300 DPI"),
        other => return Err(format!("unknown template {other}")),
    };
    let mut doc = PhotoDocument::new("untitled-photo", name, w, h);
    doc.dpi = dpi;
    let mut canvas = PhotoCanvas::new(doc)?;
    canvas.set_layer_image("layer-bg", RgbaImage::solid(w, h, [255, 255, 255, 255])?)?;
    Ok((canvas, format!("{name} ({w}×{h})")))
}

fn encode_and_write_webp(app: &PhotoApp, state: &GuiState) -> Result<bool, String> {
    let request = SaveFileRequest {
        title: "Export Loom Photo WebP".into(),
        initial_directory: None,
        suggested_name: Some("loom-photo-export.webp".to_string()),
        filters: vec![FileFilter::new("WebP image", ["webp"]).map_err(|e| e.to_string())?],
    };
    let Some(mut path) = state
        .dialogs
        .save_file(&request)
        .map_err(|e| e.to_string())?
    else {
        set_status(app, "Export cancelled");
        return Ok(false);
    };
    if path.extension().is_none() {
        path.set_extension("webp");
    }
    let image = state.session.borrow().canvas.composite()?;
    let bytes = encode_webp(&image)?;
    loom_storage::atomic_write(&path, &bytes)
        .map_err(|e| format!("failed to atomic write '{}': {e}", path.display()))?;
    set_status(
        app,
        format!("Exported {} ({} bytes)", path.display(), bytes.len()),
    );
    Ok(true)
}

pub(crate) fn sync_export_estimate(app: &PhotoApp, session: &PhotoSession) {
    let (w, h) = (
        session.canvas.document.width,
        session.canvas.document.height,
    );
    let q = app.get_jpeg_quality();
    let kb = |f: &str| estimate_export_bytes(w, h, f, q) / 1024;
    app.global::<PhotoStudioState>().set_export_estimate(
        format!(
            "Output {w}×{h} px — est. PNG ~{} KB, JPEG ~{} KB, WebP ~{} KB",
            kb("png"),
            kb("jpeg"),
            kb("webp")
        )
        .into(),
    );
}

fn hex_of(c: &str) -> Option<String> {
    canvas_tools::parse_hex_rgba(c).map(|v| format!("#{:02X}{:02X}{:02X}", v[0], v[1], v[2]))
}

pub(crate) fn wire(app: &PhotoApp, state: &Rc<GuiState>) {
    wire_hub_and_guide(app, state);
    wire_color_picker(app);
    wire_studio(app, state);
    sync_export_estimate(app, &state.session.borrow());
}

fn wire_hub_and_guide(app: &PhotoApp, state: &Rc<GuiState>) {
    let hub = app.global::<PhotoStartHubState>();
    let guide = app.global::<PhotoWelcomeGuideState>();
    let studio = app.global::<PhotoStudioState>();
    {
        let app_ref = app.as_weak();
        studio.on_show_start_hub(move || {
            if let Some(app) = app_ref.upgrade() {
                app.global::<PhotoStartHubState>().set_open(true);
            }
        });
        let app_ref = app.as_weak();
        studio.on_show_welcome_guide(move || {
            if let Some(app) = app_ref.upgrade() {
                app.global::<PhotoWelcomeGuideState>().set_open(true);
            }
        });
    }
    {
        let app_ref = app.as_weak();
        hub.on_close_hub(move || {
            if let Some(app) = app_ref.upgrade() {
                app.global::<PhotoStartHubState>().set_open(false);
            }
        });
        let app_ref = app.as_weak();
        hub.on_open_project(move || {
            if let Some(app) = app_ref.upgrade() {
                app.global::<PhotoStartHubState>().set_open(false);
                app.invoke_open_project();
            }
        });
        let app_ref = app.as_weak();
        hub.on_import_image(move || {
            if let Some(app) = app_ref.upgrade() {
                app.global::<PhotoStartHubState>().set_open(false);
                app.invoke_import_image();
            }
        });
        let app_ref = app.as_weak();
        hub.on_open_welcome_guide(move || {
            if let Some(app) = app_ref.upgrade() {
                app.global::<PhotoStartHubState>().set_open(false);
                app.global::<PhotoWelcomeGuideState>().set_open(true);
            }
        });
        let app_ref = app.as_weak();
        let st = state.clone();
        hub.on_create_template(move |id| {
            let Some(app) = app_ref.upgrade() else { return };
            if crate::photo_is_dirty(&st) {
                desktop_polish::push_toast(
                    &app,
                    "Unsaved changes: save or discard them (File ▸ New) before using a template",
                    "warning",
                );
                return;
            }
            match template_canvas(id.as_str()) {
                Ok((canvas, label)) => replace_document(&app, &st, canvas, &label),
                Err(e) => desktop_polish::push_toast(&app, e, "warning"),
            }
        });
        let app_ref = app.as_weak();
        let st = state.clone();
        hub.on_open_recent(move |_path| {
            if let Some(app) = app_ref.upgrade() {
                let _ = &st;
                app.global::<PhotoStartHubState>().set_open(false);
                app.invoke_open_project();
            }
        });
    }
    {
        let app_ref = app.as_weak();
        guide.on_close_guide(move || {
            if let Some(app) = app_ref.upgrade() {
                app.global::<PhotoWelcomeGuideState>().set_open(false);
            }
        });
        let app_ref = app.as_weak();
        guide.on_try_action(move |action| {
            let Some(app) = app_ref.upgrade() else { return };
            app.global::<PhotoWelcomeGuideState>().set_open(false);
            match action.as_str() {
                "start-hub" => app.global::<PhotoStartHubState>().set_open(true),
                "ruby-mask" => app
                    .global::<PhotoStudioState>()
                    .invoke_toggle_mask_overlay(),
                "tool-gradient" => app.invoke_select_tool("gradient".into()),
                "tab-color" => app.set_inspector_tab(1),
                "command-palette" => app.invoke_open_palette(),
                _ => {}
            }
        });
    }
}

fn wire_color_picker(app: &PhotoApp) {
    let picker = app.global::<PhotoColorPickerState>();
    let app_ref = app.as_weak();
    picker.on_select_hex(move |hex| {
        let Some(app) = app_ref.upgrade() else { return };
        match hex_of(hex.as_str()) {
            Some(norm) => {
                let p = app.global::<PhotoColorPickerState>();
                p.set_active_hex(norm.clone().into());
                p.set_hex_input(norm.clone().into());
                app.invoke_brush_color_selected(norm.into());
            }
            None => desktop_polish::push_toast(&app, "Enter a hex color like #RRGGBB", "warning"),
        }
    });
    let app_ref = app.as_weak();
    picker.on_close(move || {
        if let Some(app) = app_ref.upgrade() {
            app.global::<PhotoColorPickerState>().set_open(false);
        }
    });
}

fn wire_studio(app: &PhotoApp, state: &Rc<GuiState>) {
    let studio = app.global::<PhotoStudioState>();
    {
        let (st, app_ref) = (state.clone(), app.as_weak());
        studio.on_export_webp(move || {
            let Some(app) = app_ref.upgrade() else { return };
            if let Err(e) = encode_and_write_webp(&app, &st) {
                desktop_polish::push_toast(&app, format!("WebP export failed: {e}"), "warning");
            }
        });
    }
    {
        let (st, app_ref) = (state.clone(), app.as_weak());
        studio.on_new_pixel_layer(move || {
            let Some(app) = app_ref.upgrade() else { return };
            {
                let mut s = st.session.borrow_mut();
                let _ = crate::layer_ops::add_pixel_layer(&mut s);
            }
            mark_mutated(&st);
            let _ = refresh_photo_with_state(&app, &st);
            set_status(&app, "Added pixel layer — paint away");
        });
    }
    {
        let app_ref = app.as_weak();
        let st = state.clone();
        studio.on_copy_adjustments(move || {
            let Some(app) = app_ref.upgrade() else { return };
            let items: Vec<(String, f32)> = st
                .session
                .borrow()
                .canvas
                .document
                .layers
                .iter()
                .filter(|l| l.kind == LayerKind::Adjustment)
                .filter_map(|l| l.adjustment_type.clone().map(|t| (t, l.adjustment_value)))
                .collect();
            let n = items.len();
            COPIED_ADJUSTMENTS.with(|c| *c.borrow_mut() = items);
            app.global::<PhotoStudioState>()
                .set_has_copied_adjustments(n > 0);
            desktop_polish::push_toast(&app, format!("Copied {n} adjustments"), "info");
        });
    }
    {
        let app_ref = app.as_weak();
        let st = state.clone();
        studio.on_paste_adjustments(move || {
            let Some(app) = app_ref.upgrade() else { return };
            let items = COPIED_ADJUSTMENTS.with(|c| c.borrow().clone());
            if items.is_empty() {
                desktop_polish::push_toast(&app, "Copy adjustments first", "warning");
                return;
            }
            {
                let mut s = st.session.borrow_mut();
                s.checkpoint();
                for (ty, value) in &items {
                    let existing = s.canvas.document.layers.iter().position(|l| {
                        l.kind == LayerKind::Adjustment
                            && l.adjustment_type.as_deref() == Some(ty.as_str())
                    });
                    match existing {
                        Some(i) if !s.canvas.document.layers[i].locked => {
                            s.canvas.document.layers[i].adjustment_value = *value;
                        }
                        Some(_) => {}
                        None => {
                            let id = format!("adjust-paste-{ty}");
                            s.canvas.document.add_layer(Layer::new_adjustment(
                                id,
                                ty.clone(),
                                ty.clone(),
                                *value,
                            ));
                        }
                    }
                }
            }
            mark_mutated(&st);
            let _ = refresh_photo_with_state(&app, &st);
            desktop_polish::push_toast(&app, "Pasted adjustments", "success");
        });
    }
    {
        let app_ref = app.as_weak();
        let st = state.clone();
        studio.on_revert_to_original(move || {
            let Some(app) = app_ref.upgrade() else { return };
            let removed = {
                let mut s = st.session.borrow_mut();
                let before = s.canvas.document.layers.len();
                s.checkpoint();
                s.canvas
                    .document
                    .layers
                    .retain(|l| l.kind != LayerKind::Adjustment || l.locked);
                let n = before - s.canvas.document.layers.len();
                let max = s.canvas.document.layers.len().saturating_sub(1);
                if s.canvas.document.active_layer_index > max {
                    s.canvas.document.select_layer(max);
                }
                n
            };
            mark_mutated(&st);
            let _ = refresh_photo_with_state(&app, &st);
            desktop_polish::push_toast(
                &app,
                format!(
                    "Reverted to original: removed {removed} adjustment layers (undo to restore)"
                ),
                "info",
            );
        });
    }
    {
        let app_ref = app.as_weak();
        let st = state.clone();
        studio.on_apply_tone_points(move |s, m, h| {
            let Some(app) = app_ref.upgrade() else { return };
            let lut = ToneCurveLUT {
                map: tone_lut_from_points(s, m, h),
            };
            let res = edit_active_pixel(&mut st.session.borrow_mut(), |img| {
                img.apply_tone_curve(&lut);
                Ok(())
            });
            finish(
                &app,
                &st,
                res.map(|_| "Applied tone curve points".to_string()),
            );
        });
    }
}

/// Menu / palette entry point for hub, guide, export and adjustment commands.
pub(crate) fn studio_action(app: &PhotoApp, id: &str) {
    let s = app.global::<PhotoStudioState>();
    match id {
        "file.start_hub" => s.invoke_show_start_hub(),
        "file.welcome_guide" => s.invoke_show_welcome_guide(),
        "file.export_webp" => s.invoke_export_webp(),
        "image.copy_adjustments" => s.invoke_copy_adjustments(),
        "image.paste_adjustments" => s.invoke_paste_adjustments(),
        "image.revert_original" => s.invoke_revert_to_original(),
        _ => {}
    }
}

/// Resolve a tool command into `(active_tool, pan_mode)`.
pub(crate) fn photo_tool_state(tool: &str) -> (i32, bool) {
    match tool.trim().to_ascii_lowercase().as_str() {
        "pan" => (0, true),
        "brush" => (1, false),
        "marquee" | "crop" => (6, false),
        "eyedropper" => (3, false),
        "eraser" => (4, false),
        "clone" | "stamp" => (5, false),
        "wand" => (2, false),
        "text" => (7, false),
        "shape" | "vector" => (8, false),
        "repair" => (9, false),
        "gradient" => (10, false),
        "bucket" | "fill" => (11, false),
        _ => (0, false),
    }
}
