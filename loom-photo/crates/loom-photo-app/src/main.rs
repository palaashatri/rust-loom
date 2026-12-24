//! Loom Photo desktop application.
#![cfg_attr(
    all(windows, not(test), not(debug_assertions)),
    windows_subsystem = "windows"
)]
use loom_desktop::{
    CommandAction, FileDialogService, FileFilter, MenuBarService, NativeFileDialogs, NativeMenuBar,
    OpenFileRequest, SaveFileRequest, ScriptedFileDialogs,
};
use loom_photo_core::{
    decode_raster, encode_jpeg, encode_png, load_photo_canvas, resize_bilinear,
    resize_fast_preview, save_photo_canvas, AffineTransform2D, BlendMode, ImageHistogram, Layer,
    LayerKind, PhotoCanvas, PhotoDocument, PhotoSession, Rect, RgbaImage, ToneCurveLUT,
};
use loom_test_support::capture::{set_platform, snapshot_component};
use loom_test_support::journey::{record_keyboard_palette_journey, PaletteProbe};
use slint::{ComponentHandle, Model, ModelRc, PhysicalSize, SharedString, VecModel};
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
slint::include_modules!();
mod canvas_tools;
mod desktop_polish;
mod effects;
mod histogram;
mod journey;
mod layer_ops;
mod lifecycle;
mod macos_chrome;
mod menus;
mod palette;
mod photo_features;
mod window_chrome;
use photo_features::photo_tool_state;
mod pixelmator_callbacks;
mod pro_callbacks;
mod sample_doc;
use journey::run_journey;
use menus::*;
use palette::*;
use sample_doc::{
    blank_canvas, initial_canvas, load_project, load_raster_canvas, sample_raster_payload,
};
const DEFAULT_SIZE: (u32, u32) = (1280, 800);
const SAVE_FILENAME: &str = "untitled-photo.loomphoto";
const PNG_EXPORT_FILENAME: &str = "loom-photo-export.png";
const JPEG_EXPORT_FILENAME: &str = "loom-photo-export.jpg";
// Recovery state is owned thread-safely in desktop_polish::PHOTO_RECOVERY.
struct Args {
    screenshot: Option<String>,
    smoke: bool,
    palette: bool,
    journey: Option<String>,
    size: (u32, u32),
    theme: String,
    rtl: bool,
    open: Option<String>,
    tab: Option<String>,
    compare: bool,
    modal: Option<String>,
    perf_hud: bool,
    text_scale: Option<f32>,
}
fn parse_args() -> Result<Args, String> {
    let mut args = Args {
        screenshot: None,
        smoke: false,
        palette: false,
        journey: None,
        size: DEFAULT_SIZE,
        theme: "dark".to_string(),
        rtl: false,
        open: None,
        tab: None,
        compare: false,
        modal: None,
        perf_hud: false,
        text_scale: None,
    };
    let mut it = std::env::args().skip(1);
    while let Some(argument) = it.next() {
        match argument.as_str() {
            "--screenshot" => args.screenshot = Some(it.next().ok_or("--screenshot needs a path")?),
            "--smoke" => args.smoke = true,
            "--palette" => args.palette = true,
            "--journey" => {
                args.journey = Some(it.next().ok_or("--journey needs an output directory")?);
            }
            "--size" => {
                let value = it.next().ok_or("--size needs WxH")?;
                let (width, height) = value.split_once('x').ok_or("--size must be WxH")?;
                args.size = (
                    width.parse().map_err(|_| "bad width")?,
                    height.parse().map_err(|_| "bad height")?,
                );
            }
            "--theme" => args.theme = it.next().ok_or("--theme needs a name")?,
            "--rtl" => args.rtl = true,
            "--open" => args.open = Some(it.next().ok_or("--open needs a path")?),
            "--tab" => args.tab = Some(it.next().ok_or("--tab needs a name")?),
            "--compare" => args.compare = true,
            "--modal" => args.modal = Some(it.next().ok_or("--modal needs a name")?),
            "--perf-hud" => args.perf_hud = true,
            "--text-scale" => {
                let val = it.next().ok_or("--text-scale needs a float")?;
                let parsed: f32 = val.parse().map_err(|_| "bad text-scale")?;
                if !parsed.is_finite() || parsed <= 0.0 {
                    return Err("bad text-scale".into());
                }
                args.text_scale = Some(parsed);
            }
            other if !other.starts_with('-') && args.open.is_none() => {
                args.open = Some(other.to_string());
            }
            other => return Err(format!("unknown argument: {other}")),
        }
    }
    Ok(args)
}
// Document creation and loading live in `sample_doc.rs`.
fn adjustment_value(document: &PhotoDocument, kind: &str) -> f32 {
    document
        .active_layer()
        .filter(|layer| {
            layer.kind == loom_photo_core::LayerKind::Adjustment
                && layer.adjustment_type.as_deref() == Some(kind)
        })
        .map(|layer| layer.adjustment_value)
        .unwrap_or(0.0)
}
fn adjustment_enabled(document: &PhotoDocument, kind: &str) -> bool {
    document.active_layer().is_some_and(|layer| {
        layer.kind == loom_photo_core::LayerKind::Adjustment
            && layer.adjustment_type.as_deref() == Some(kind)
    })
}
fn transform_components(transform: AffineTransform2D) -> (f32, f32, f32, f32, f32) {
    let scale_x = (transform.a * transform.a + transform.b * transform.b)
        .sqrt()
        .max(0.01);
    let scale_y = (transform.c * transform.c + transform.d * transform.d)
        .sqrt()
        .max(0.01);
    let rotation = transform.b.atan2(transform.a).to_degrees();
    (
        transform.tx,
        transform.ty,
        scale_x * 100.0,
        scale_y * 100.0,
        rotation,
    )
}
fn transform_from_components(
    x: f32,
    y: f32,
    scale_x_percent: f32,
    scale_y_percent: f32,
    rotation_degrees: f32,
) -> AffineTransform2D {
    let (sin, cos) = rotation_degrees.to_radians().sin_cos();
    let scale_x = (scale_x_percent / 100.0).clamp(0.01, 8.0);
    let scale_y = (scale_y_percent / 100.0).clamp(0.01, 8.0);
    AffineTransform2D {
        a: cos * scale_x,
        b: sin * scale_x,
        c: -sin * scale_y,
        d: cos * scale_y,
        tx: x,
        ty: y,
    }
}
fn format_rect(rect: Option<Rect>) -> String {
    rect.map(|rect| {
        format!(
            "x {:.1}, y {:.1}, {:.1} × {:.1}",
            rect.x, rect.y, rect.width, rect.height
        )
    })
    .unwrap_or_else(|| "None".to_string())
}
fn layer_kind_label(layer: &Layer) -> &'static str {
    match layer.kind {
        loom_photo_core::LayerKind::Pixel => "Pixel",
        loom_photo_core::LayerKind::Adjustment => "Adjustment",
        loom_photo_core::LayerKind::Filter => "Filter",
        loom_photo_core::LayerKind::Text => "Text",
        loom_photo_core::LayerKind::Vector => "Vector",
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RefreshMode {
    SelectionOnly,
    InteractiveCanvas,
    Full,
}
fn refresh_photo(app: &PhotoApp, session: &PhotoSession) -> Result<(), String> {
    refresh_photo_with_cache(app, session, None, RefreshMode::Full)
}
fn refresh_photo_with_cache(
    app: &PhotoApp,
    session: &PhotoSession,
    hist_cache: Option<&RefCell<Option<ImageHistogram>>>,
    mode: RefreshMode,
) -> Result<(), String> {
    let document = &session.canvas.document;
    let w = document.width.max(1) as f32;
    let h = document.height.max(1) as f32;
    let (sx, sy, sw, sh) = document
        .selection
        .map(|r| (r.x / w, r.y / h, r.width / w, r.height / h))
        .unwrap_or((0.0, 0.0, 0.0, 0.0));
    app.set_selection_geometry(SharedString::from(format_rect(document.selection)));
    app.set_has_selection(document.selection.is_some());
    app.set_selection_norm_x(sx);
    app.set_selection_norm_y(sy);
    app.set_selection_norm_w(sw);
    app.set_selection_norm_h(sh);
    if mode == RefreshMode::SelectionOnly {
        return Ok(());
    }
    if mode == RefreshMode::Full {
        app.set_project_name(document.name.as_str().into());
        app.set_document_width(document.width as f32);
        app.set_document_height(document.height as f32);
        app.set_resize_width_text(SharedString::from(document.width.to_string()));
        app.set_resize_height_text(SharedString::from(document.height.to_string()));
        app.set_dimensions_text(SharedString::from(format!(
            "{} × {} · {} DPI · {}",
            document.width, document.height, document.dpi, document.color_space
        )));
        let labels: Vec<SharedString> = document
            .layers
            .iter()
            .map(|layer| SharedString::from(format!("{} · {:?}", layer.name, layer.kind)))
            .collect();
        let visibilities: Vec<bool> = document.layers.iter().map(|layer| layer.visible).collect();
        app.set_layer_labels(ModelRc::new(VecModel::from(labels)));
        app.set_layer_visibilities(ModelRc::new(VecModel::from(visibilities)));
        let items: Vec<PhotoLayerItem> = document
            .layers
            .iter()
            .map(|layer| {
                let thumb = layer_ops::render_layer_thumbnail(
                    layer,
                    session.canvas.layer_image(&layer.id),
                    document.width,
                    document.height,
                    Theme::get(app).get_is_dark(),
                );
                PhotoLayerItem {
                    id: layer.id.as_str().into(),
                    name: layer.name.as_str().into(),
                    kind_label: effects::layer_row_kind_label(layer).into(),
                    visible: layer.visible,
                    locked: layer.locked,
                    has_mask: session.canvas.layer_mask(&layer.id).is_some(),
                    opacity_text: SharedString::from(format!(
                        "{}%",
                        (layer.opacity * 100.0).round()
                    )),
                    blend_mode: match layer.blend_mode {
                        BlendMode::Normal => "Normal",
                        BlendMode::Multiply => "Multiply",
                        BlendMode::Screen => "Screen",
                        BlendMode::Overlay => "Overlay",
                        BlendMode::Darken => "Darken",
                        BlendMode::Lighten => "Lighten",
                        BlendMode::Difference => "Difference",
                        BlendMode::HardLight => "Hard Light",
                    }
                    .into(),
                    thumbnail: thumb,
                    has_thumbnail: true,
                }
            })
            .collect();
        app.set_layer_items(ModelRc::new(VecModel::from(items)));
        app.set_active_layer_index(document.active_layer_index as i32);
        let last_layer_index = document.layers.len().saturating_sub(1);
        app.set_can_move_up(document.active_layer_index < last_layer_index);
        app.set_can_move_down(document.active_layer_index > 0);
        app.set_can_undo(session.can_undo());
        app.set_can_redo(session.can_redo());
        app.set_brightness_value(adjustment_value(document, "brightness") * 100.0);
        app.set_contrast_value(adjustment_value(document, "contrast") * 100.0);
        app.set_saturation_value(adjustment_value(document, "saturation") * 100.0);
        app.set_brightness_enabled(adjustment_enabled(document, "brightness"));
        app.set_contrast_enabled(adjustment_enabled(document, "contrast"));
        app.set_saturation_enabled(adjustment_enabled(document, "saturation"));
        if let Some(active) = document.active_layer() {
            app.set_rename_layer_text(active.name.as_str().into());
            let adj_kind = active.adjustment_type.as_deref().unwrap_or("");
            match adj_kind {
                "exposure" => {
                    app.set_active_adj_enabled(true);
                    app.set_active_adj_label("Exposure".into());
                    app.set_active_adj_unit(" EV".into());
                    app.set_active_adj_min(-4.0);
                    app.set_active_adj_max(4.0);
                    app.set_active_adj_value(active.adjustment_value);
                }
                "temperature" => {
                    app.set_active_adj_enabled(true);
                    app.set_active_adj_label("Temperature".into());
                    app.set_active_adj_unit("%".into());
                    app.set_active_adj_min(-100.0);
                    app.set_active_adj_max(100.0);
                    app.set_active_adj_value(active.adjustment_value * 100.0);
                }
                "tint" => {
                    app.set_active_adj_enabled(true);
                    app.set_active_adj_label("Tint".into());
                    app.set_active_adj_unit("%".into());
                    app.set_active_adj_min(-100.0);
                    app.set_active_adj_max(100.0);
                    app.set_active_adj_value(active.adjustment_value * 100.0);
                }
                "gamma" => {
                    app.set_active_adj_enabled(true);
                    app.set_active_adj_label("Gamma".into());
                    app.set_active_adj_unit("%".into());
                    app.set_active_adj_min(20.0);
                    app.set_active_adj_max(300.0);
                    app.set_active_adj_value(active.adjustment_value * 100.0);
                }
                "sepia" => {
                    app.set_active_adj_enabled(true);
                    app.set_active_adj_label("Sepia".into());
                    app.set_active_adj_unit("%".into());
                    app.set_active_adj_min(0.0);
                    app.set_active_adj_max(100.0);
                    app.set_active_adj_value(active.adjustment_value * 100.0);
                }
                "invert" => {
                    app.set_active_adj_enabled(true);
                    app.set_active_adj_label("Invert".into());
                    app.set_active_adj_unit("%".into());
                    app.set_active_adj_min(0.0);
                    app.set_active_adj_max(100.0);
                    app.set_active_adj_value(active.adjustment_value * 100.0);
                }
                _ => app.set_active_adj_enabled(false),
            }
        } else {
            app.set_active_adj_enabled(false);
        }
        app.set_crop_geometry(SharedString::from(format_rect(document.crop)));
        app.set_has_crop(document.crop.is_some());
        let active_mask = document
            .active_layer()
            .is_some_and(|l| session.canvas.layer_mask(&l.id).is_some());
        app.set_active_has_mask(active_mask);
        if !active_mask {
            app.set_edit_mask(false);
        }
    }
    let layers_len = document.layers.len();
    let pixel_payloads = session.canvas.pixel_payload_count();
    if let Some(active) = document.layers.get(document.active_layer_index) {
        let (x, y, scale_x, scale_y, rotation) = transform_components(active.transform);
        if mode == RefreshMode::Full {
            app.set_active_layer_id(active.id.as_str().into());
            app.set_active_layer_kind(layer_kind_label(active).into());
            app.set_active_layer_locked(active.locked);
            app.set_active_layer_transform_enabled(matches!(
                active.kind,
                loom_photo_core::LayerKind::Pixel
            ));
            app.set_active_layer_crop_enabled(matches!(
                active.kind,
                loom_photo_core::LayerKind::Pixel
            ));
            app.set_active_layer_crop_geometry(SharedString::from(format_rect(active.crop)));
            app.set_has_active_layer_crop(active.crop.is_some());
            app.set_active_blend_mode(
                match active.blend_mode {
                    BlendMode::Normal => "Normal",
                    BlendMode::Multiply => "Multiply",
                    BlendMode::Screen => "Screen",
                    BlendMode::Overlay => "Overlay",
                    BlendMode::Darken => "Darken",
                    BlendMode::Lighten => "Lighten",
                    BlendMode::Difference => "Difference",
                    BlendMode::HardLight => "Hard Light",
                }
                .into(),
            );
            app.set_active_layer_opacity(active.opacity * 100.0);
        }
        app.set_active_layer_x(x);
        app.set_active_layer_y(y);
        app.set_active_layer_scale_x(scale_x);
        app.set_active_layer_scale_y(scale_y);
        app.set_active_layer_rotation(rotation);
        app.set_active_layer_x_text(SharedString::from(format!("{:.0}", x.round())));
        app.set_active_layer_y_text(SharedString::from(format!("{:.0}", y.round())));
        app.set_active_layer_rot_text(SharedString::from(format!("{:.0}", rotation.round())));
        let bounds = session.canvas.active_layer_bounds();
        app.set_active_layer_bounds(SharedString::from(format_rect(bounds)));
        app.set_has_selected_layer_bounds(bounds.is_some());
        if let Some(bounds) = bounds {
            app.set_selected_layer_bounds_x(bounds.x / w);
            app.set_selected_layer_bounds_y(bounds.y / h);
            app.set_selected_layer_bounds_width(bounds.width / w);
            app.set_selected_layer_bounds_height(bounds.height / h);
        } else {
            app.set_selected_layer_bounds_x(0.0);
            app.set_selected_layer_bounds_y(0.0);
            app.set_selected_layer_bounds_width(1.0);
            app.set_selected_layer_bounds_height(1.0);
        }
    } else if mode == RefreshMode::Full {
        app.set_active_layer_id("".into());
        app.set_active_layer_kind("None".into());
        app.set_active_layer_locked(false);
        app.set_active_layer_transform_enabled(false);
        app.set_active_layer_crop_enabled(false);
        app.set_active_layer_bounds("—".into());
        app.set_active_layer_crop_geometry("None".into());
        app.set_has_active_layer_crop(false);
        app.set_has_selected_layer_bounds(false);
        app.set_selected_layer_bounds_x(0.0);
        app.set_selected_layer_bounds_y(0.0);
        app.set_selected_layer_bounds_width(0.0);
        app.set_selected_layer_bounds_height(0.0);
        app.set_active_layer_x(0.0);
        app.set_active_layer_y(0.0);
        app.set_active_layer_scale_x(100.0);
        app.set_active_layer_scale_y(100.0);
        app.set_active_layer_rotation(0.0);
        app.set_active_layer_x_text("0".into());
        app.set_active_layer_y_text("0".into());
        app.set_active_layer_rot_text("0".into());
        app.set_active_blend_mode("Normal".into());
        app.set_active_layer_opacity(100.0);
    }
    let perf_start = desktop_polish::perf_frame_start();
    desktop_polish::record_perf_rebuild();
    let composite = if app.get_compare_original() {
        session.canvas.composite_without_adjustments()?
    } else {
        session.canvas.composite()?
    };
    let dark_theme = Theme::get(app).get_is_dark();
    let (max_w, max_h) = if mode == RefreshMode::InteractiveCanvas {
        (960u32, 640u32)
    } else {
        (1920u32, 1280u32)
    };
    if mode == RefreshMode::Full {
        let hist = composite.compute_histogram();
        let curve_strength = app.get_curve_strength();
        let lut = (curve_strength > 0.5)
            .then(|| ToneCurveLUT::s_curve((curve_strength / 100.0).clamp(0.0, 2.0)));
        app.set_histogram_image(histogram::render_histogram_from_bins(
            &hist,
            lut.as_ref(),
            dark_theme,
        ));
        if let Some(cache) = hist_cache {
            *cache.borrow_mut() = Some(hist);
        }
        app.set_has_histogram(pixel_payloads > 0);
    }
    let preview = if composite.width > max_w || composite.height > max_h {
        let scale = (max_w as f32 / composite.width as f32)
            .min(max_h as f32 / composite.height as f32)
            .min(1.0);
        let tw = (composite.width as f32 * scale).max(1.0).round() as u32;
        let th = (composite.height as f32 * scale).max(1.0).round() as u32;
        if mode == RefreshMode::InteractiveCanvas {
            resize_fast_preview(&composite, tw, th)?
        } else {
            resize_bilinear(&composite, tw, th)?
        }
    } else {
        composite
    };
    app.set_preview_image(histogram::preview_with_checkerboard(&preview, dark_theme));
    pixelmator_callbacks::sync_studio_state(app, session, dark_theme, mode);
    desktop_polish::finish_perf_frame(perf_start);
    let has_renderable_content = pixel_payloads > 0
        || document
            .layers
            .iter()
            .any(|l| matches!(l.kind, LayerKind::Text | LayerKind::Vector));
    app.set_has_preview(has_renderable_content);
    if mode == RefreshMode::Full {
        app.set_status_left(SharedString::from(format!(
            "{} layers · {} {} · nondestructive preview",
            layers_len,
            pixel_payloads,
            if pixel_payloads == 1 {
                "pixel payload"
            } else {
                "pixel payloads"
            }
        )));
        app.set_status_right("Local compositor".into());
    }
    Ok(())
}
fn apply_theme(app: &PhotoApp, theme: &str) {
    macos_chrome::apply_theme_name(app, theme);
}
fn configure_responsive_layout(app: &PhotoApp, size: (u32, u32)) {
    configure_responsive_width(app, size.0);
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ResponsiveToolbarState {
    icon_only: bool,
    overflow: bool,
    labeled: bool,
    inspector_action_labeled: bool,
}
fn responsive_toolbar_state(app: &PhotoApp, width: u32) -> ResponsiveToolbarState {
    let policy = ResponsivePolicy::get(app);
    let width = width as f32;
    ResponsiveToolbarState {
        icon_only: width < policy.get_priority_1_icon_only_below(),
        // Five-command toolbars: labels and primary actions fit until icons take over.
        overflow: width < policy.get_priority_1_icon_only_below(),
        labeled: width >= policy.get_priority_1_icon_only_below(),
        inspector_action_labeled: width < policy.get_priority_1_icon_only_below(),
    }
}
fn configure_responsive_width(app: &PhotoApp, width: u32) {
    let was_compact = app.get_icon_only_toolbar();
    let state = responsive_toolbar_state(app, width);
    app.set_icon_only_toolbar(state.icon_only);
    app.set_overflow_toolbar(state.overflow);
    app.set_labeled_toolbar(state.labeled);
    app.set_inspector_action_labeled(state.inspector_action_labeled);
    if !was_compact && state.icon_only {
        app.set_show_layers(false);
    }
    // Keep the Format/Review route usable in compact windows. The inspector
    // remains optional chrome, but the button must not become a dead control.
    app.set_inspector_available(true);
}
fn configure_direction(app: &PhotoApp, rtl: bool) {
    app.set_rtl(rtl);
}
fn wire_responsive_layout(app: &PhotoApp, state: Rc<GuiState>) {
    let app_ref = app.as_weak();
    app.on_window_resized(move |width| {
        if let Some(app) = app_ref.upgrade() {
            configure_responsive_width(&app, width.max(0.0) as u32);
            if let Some(menu_service) = &state.menu_service {
                sync_menu_state(menu_service, &app, &state);
            }
        }
    });
}
/// Commands exposed through the command palette. Each palette entry maps to
/// one of the application callbacks, so palette invocation and toolbar clicks
/// share a single dispatch path.
#[derive(Debug, Clone)]
enum PaletteAction {
    NewProject,
    OpenProject,
    SaveProject,
    SaveAsProject,
    ImportImage,
    Undo,
    Redo,
    AddLayer,
    AddAdjustment,
    RemoveLayer,
    MoveLayer(i32),
    SelectTool(&'static str),
    Zoom,
    ToggleInspector,
    ExportPng,
    ExportJpeg,
    Studio(&'static str),
}
struct PaletteCommand {
    action: PaletteAction,
    id: &'static str,
    label: &'static str,
    shortcut: &'static str,
}
fn render_headless(args: &Args, output: &str) -> Result<(), String> {
    set_platform();
    let app = PhotoApp::new().map_err(|error| error.to_string())?;
    app.set_local_menu_visible(!cfg!(target_os = "macos"));
    configure_direction(&app, args.rtl);
    macos_chrome::apply_ui_font(&app, true);
    apply_theme(&app, &args.theme);
    configure_responsive_layout(&app, args.size);
    let session = PhotoSession::new(initial_canvas(args)?.0);
    if let Some(tab) = args.tab.as_deref() {
        let idx = match tab.trim().to_ascii_lowercase().as_str() {
            "layers" => 1,
            "export" => 2,
            "effects" => 3,
            _ => 0,
        };
        app.set_inspector_tab(idx);
    }
    if args.compare {
        app.set_compare_original(true);
    }
    if let Some(modal) = args.modal.as_deref() {
        match modal.trim().to_ascii_lowercase().as_str() {
            "new" => app.set_new_doc_open(true),
            "resize" => app.set_resize_doc_open(true),
            "rename" => app.set_rename_layer_open(true),
            _ => {}
        }
    }
    if args.perf_hud {
        desktop_polish::enable_perf_hud(&app, true);
    }
    if let Some(scale) = args.text_scale {
        Theme::get(&app).set_text_scale(scale.clamp(0.8, 2.0));
    }
    refresh_photo(&app, &session)?;
    if args.palette {
        app.set_palette_query(SharedString::from("ex"));
        rebuild_palette(&app, "ex");
        app.set_palette_selected(1);
        app.set_palette_open(true);
    }
    let image = snapshot_component(&app, args.size.0 as f32, args.size.1 as f32, 1.0)
        .map_err(|error| error.to_string())?;
    loom_test_support::png::save_png(Path::new(output), &image).map_err(|error| error.to_string())
}
struct GuiState {
    session: RefCell<PhotoSession>,
    pending_replacement: Cell<Option<PendingReplacement>>,
    save_path: RefCell<Option<PathBuf>>,
    dialogs: Rc<dyn FileDialogService>,
    project_filter: FileFilter,
    raster_filter: FileFilter,
    png_filter: FileFilter,
    jpeg_filter: FileFilter,
    menu_service: Option<Rc<NativeMenuBar>>,
    interaction: RefCell<canvas_tools::CanvasInteractionState>,
    mutation_rev: Cell<u64>,
    saved_rev: Cell<u64>,
    in_slider_drag: Cell<bool>,
    slider_drag_checkpointed: Cell<bool>,
    cached_histogram_bins: RefCell<Option<ImageHistogram>>,
    recovery_enabled: Cell<bool>,
}
#[derive(Clone, Copy)]
enum PendingReplacement {
    New,
    NewDialog,
    Open,
    Close,
}
fn photo_is_dirty(state: &GuiState) -> bool {
    state.session.borrow().current_revision() != state.saved_rev.get()
}
pub(crate) fn mark_mutated(state: &Rc<GuiState>) {
    state
        .mutation_rev
        .set(state.mutation_rev.get().wrapping_add(1));
    if state.recovery_enabled.get() && !state.in_slider_drag.get() {
        desktop_polish::schedule_debounced_recovery(state.clone());
    }
}
pub(crate) fn mark_clean(state: &GuiState) {
    state
        .saved_rev
        .set(state.session.borrow().current_revision());
}
pub(crate) fn refresh_photo_mode(
    app: &PhotoApp,
    state: &GuiState,
    mode: RefreshMode,
) -> Result<(), String> {
    {
        let session = state.session.borrow();
        refresh_photo_with_cache(app, &session, Some(&state.cached_histogram_bins), mode)?;
    }
    app.set_document_modified(photo_is_dirty(state));
    if mode == RefreshMode::Full {
        macos_chrome::sync_macos_window(
            app,
            photo_is_dirty(state),
            state.save_path.borrow().as_deref(),
        );
        if let Some(menu_service) = &state.menu_service {
            sync_menu_state(menu_service, app, state);
        }
    }
    Ok(())
}
fn refresh_photo_with_state(app: &PhotoApp, state: &GuiState) -> Result<(), String> {
    refresh_photo_mode(app, state, RefreshMode::Full)
}
#[derive(Clone, Copy)]
enum ExportKind {
    Png,
    Jpeg,
}
impl ExportKind {
    fn title(self) -> &'static str {
        match self {
            Self::Png => "Export Loom Photo PNG",
            Self::Jpeg => "Export Loom Photo JPEG",
        }
    }
    fn suggested_name(self) -> &'static str {
        match self {
            Self::Png => PNG_EXPORT_FILENAME,
            Self::Jpeg => JPEG_EXPORT_FILENAME,
        }
    }
    fn extension(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg => "jpg",
        }
    }
}
fn new_gui_state(
    session: PhotoSession,
    save_path: Option<PathBuf>,
    dialogs: Rc<dyn FileDialogService>,
) -> Result<GuiState, String> {
    Ok(GuiState {
        pending_replacement: Cell::new(None),
        session: RefCell::new(session),
        save_path: RefCell::new(save_path),
        dialogs,
        project_filter: FileFilter::new("Loom Photo project", ["loomphoto"])
            .map_err(|error| error.to_string())?,
        raster_filter: FileFilter::new("PNG or JPEG image", ["png", "jpg", "jpeg"])
            .map_err(|error| error.to_string())?,
        png_filter: FileFilter::new("PNG image", ["png"]).map_err(|error| error.to_string())?,
        jpeg_filter: FileFilter::new("JPEG image", ["jpg", "jpeg"])
            .map_err(|error| error.to_string())?,
        menu_service: None,
        interaction: RefCell::default(),
        mutation_rev: Cell::new(0),
        saved_rev: Cell::new(0),
        in_slider_drag: Cell::new(false),
        slider_drag_checkpointed: Cell::new(false),
        cached_histogram_bins: RefCell::new(None),
        recovery_enabled: Cell::new(false),
    })
}
fn initial_directory(path: Option<&Path>) -> Option<PathBuf> {
    path.and_then(Path::parent)
        .filter(|parent| !parent.as_os_str().is_empty())
        .map(Path::to_path_buf)
}
fn open_project_request(state: &GuiState) -> OpenFileRequest {
    OpenFileRequest {
        title: "Open Loom Photo Project".into(),
        initial_directory: initial_directory(state.save_path.borrow().as_deref()),
        suggested_name: None,
        filters: vec![state.project_filter.clone()],
    }
}
fn import_image_request(state: &GuiState) -> OpenFileRequest {
    OpenFileRequest {
        title: "Import PNG or JPEG Image".into(),
        initial_directory: initial_directory(state.save_path.borrow().as_deref()),
        suggested_name: None,
        filters: vec![state.raster_filter.clone()],
    }
}
fn save_project_request(state: &GuiState) -> SaveFileRequest {
    let path = state.save_path.borrow().clone();
    let suggested_name = path
        .as_deref()
        .and_then(Path::file_name)
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| SAVE_FILENAME.to_string());
    SaveFileRequest {
        title: "Save Loom Photo Project".into(),
        initial_directory: initial_directory(path.as_deref()),
        suggested_name: Some(suggested_name),
        filters: vec![state.project_filter.clone()],
    }
}
fn export_request(state: &GuiState, kind: ExportKind) -> SaveFileRequest {
    SaveFileRequest {
        title: kind.title().into(),
        initial_directory: initial_directory(state.save_path.borrow().as_deref()),
        suggested_name: Some(kind.suggested_name().to_string()),
        filters: vec![match kind {
            ExportKind::Png => state.png_filter.clone(),
            ExportKind::Jpeg => state.jpeg_filter.clone(),
        }],
    }
}
fn is_native_project(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("loomphoto"))
}
fn ensure_extension(mut path: PathBuf, extension: &str) -> PathBuf {
    if path.extension().is_none() {
        path.set_extension(extension);
    }
    path
}
fn save_current_project(
    app: &PhotoApp,
    state: &GuiState,
    force_picker: bool,
) -> Result<bool, String> {
    let existing = (!force_picker)
        .then(|| state.save_path.borrow().clone())
        .flatten();
    let path = match existing {
        Some(path) => Some(path),
        None => state
            .dialogs
            .save_file(&save_project_request(state))
            .map_err(|error| error.to_string())?,
    };
    let Some(path) = path else {
        set_status(app, "Save cancelled");
        return Ok(false);
    };
    let path = ensure_extension(path, "loomphoto");
    let bytes = save_photo_canvas(&state.session.borrow().canvas)?;
    loom_storage::atomic_write(&path, &bytes)
        .map_err(|error| format!("failed to atomic write '{}': {error}", path.display()))?;
    *state.save_path.borrow_mut() = Some(path.clone());
    mark_clean(state);
    // The title and the macOS edited dot still show the unsaved state.
    let _ = refresh_photo_with_state(app, state);
    match desktop_polish::checkpoint_recovery_bytes(bytes) {
        Ok(()) => set_status(app, format!("Saved {}", path.display())),
        Err(error) => set_status(
            app,
            format!(
                "Saved {}, but recovery checkpoint failed: {error}",
                path.display()
            ),
        ),
    }
    Ok(true)
}
/// Replace the live project with a new blank canvas after the caller has
/// already handled any dirty-work decision.
fn replace_with_blank_project(app: &PhotoApp, state: &GuiState) -> Result<(), String> {
    let canvas = blank_canvas()?;
    *state.session.borrow_mut() = PhotoSession::new(canvas);
    *state.save_path.borrow_mut() = None;
    state.interaction.borrow_mut().wand_mask = None;
    mark_clean(state);
    refresh_photo_with_state(app, state)?;
    set_status(app, "Created unsaved photo project");
    Ok(())
}
/// Open and validate a candidate project before swapping it into the live
/// session. A cancelled chooser or invalid file leaves the current project
/// untouched.
fn open_project_from_picker(app: &PhotoApp, state: &GuiState) {
    match state.dialogs.open_file(&open_project_request(state)) {
        Ok(Some(path)) => match load_project(&path) {
            Ok(canvas) => {
                *state.session.borrow_mut() = PhotoSession::new(canvas);
                *state.save_path.borrow_mut() = Some(path.clone());
                state.interaction.borrow_mut().wand_mask = None;
                mark_clean(state);
                if let Err(error) = refresh_photo_with_state(app, state) {
                    set_status(app, format!("Open preview failed: {error}"));
                } else {
                    set_status(app, format!("Opened {}", path.display()));
                }
            }
            Err(error) => set_status(app, format!("Open failed: {error}")),
        },
        Ok(None) => set_status(app, "Open cancelled"),
        Err(error) => set_status(app, format!("Open dialog failed: {error}")),
    }
}
fn export_current_image(
    app: &PhotoApp,
    state: &GuiState,
    kind: ExportKind,
) -> Result<bool, String> {
    let path = state
        .dialogs
        .save_file(&export_request(state, kind))
        .map_err(|error| error.to_string())?;
    let Some(path) = path else {
        set_status(app, "Export cancelled");
        return Ok(false);
    };
    let path = ensure_extension(path, kind.extension());
    let image = state.session.borrow().canvas.composite()?;
    let bytes = match kind {
        ExportKind::Png => encode_png(&image)?,
        ExportKind::Jpeg => encode_jpeg(
            &image,
            app.get_jpeg_quality().round().clamp(10.0, 100.0) as u8,
        )?,
    };
    loom_storage::atomic_write(&path, &bytes)
        .map_err(|error| format!("failed to atomic write '{}': {error}", path.display()))?;
    set_status(app, format!("Exported {}", path.display()));
    Ok(true)
}
fn wire_add_layer_callback(app: &PhotoApp, state: &Rc<GuiState>) {
    let state = state.clone();
    let app_ref = app.as_weak();
    app.on_add_layer(move || {
        if let Some(app) = app_ref.upgrade() {
            {
                let mut session = state.session.borrow_mut();
                let _ = layer_ops::add_pixel_layer(&mut session);
            }
            mark_mutated(&state);
            if let Err(error) = refresh_photo_with_state(&app, &state) {
                set_status(&app, format!("Operation failed: {error}"));
            }
        }
    });
}
fn add_adjustment_layer(state: &Rc<GuiState>, app: &PhotoApp) -> Result<(), String> {
    {
        let mut session = state.session.borrow_mut();
        let count = session.canvas.document.layers.len() + 1;
        let id = layer_ops::next_unique_layer_id(&session.canvas.document, "adjustment");
        session.add_adjustment(id, format!("Brightness {count}"), "brightness", 0.0);
    }
    mark_mutated(state);
    refresh_photo_with_state(app, state)
}
/// Wire the adjustment-layer command once so toolbar, inspector, palette, and
/// deterministic journeys all exercise the same controller-backed operation.
fn wire_add_adjustment_callback(app: &PhotoApp, state: &Rc<GuiState>) {
    let state = state.clone();
    let app_ref = app.as_weak();
    app.on_add_adjustment(move || {
        if let Some(app) = app_ref.upgrade() {
            if let Err(error) = add_adjustment_layer(&state, &app) {
                set_status(&app, format!("Add adjustment failed: {error}"));
            }
        }
    });
}
fn wire_move_layer_callback(app: &PhotoApp, state: &Rc<GuiState>) {
    let state = state.clone();
    let app_ref = app.as_weak();
    app.on_move_layer(move |direction| {
        if let Some(app) = app_ref.upgrade() {
            let moved = {
                let mut session = state.session.borrow_mut();
                let from = session.canvas.document.active_layer_index;
                let to = if direction < 0 {
                    from.saturating_sub(1)
                } else {
                    (from + 1).min(session.canvas.document.layers.len().saturating_sub(1))
                };
                session.move_layer(from, to)
            };
            if moved {
                mark_mutated(&state);
            }
            let _ = refresh_photo_with_state(&app, &state);
        }
    });
}
fn wire_inspector_callback(app: &PhotoApp, state: &Rc<GuiState>) {
    let state = state.clone();
    let app_ref = app.as_weak();
    app.on_toggle_inspector(move || {
        if let Some(app) = app_ref.upgrade() {
            if app.get_inspector_available() {
                app.set_show_inspector(!app.get_show_inspector());
                if let Some(menu_service) = &state.menu_service {
                    sync_menu_state(menu_service, &app, &state);
                }
            }
        }
    });
}
impl PaletteProbe for PhotoApp {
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
fn set_status(app: &PhotoApp, message: impl Into<SharedString>) {
    app.set_status_left(message.into());
}
fn should_checkpoint_slider(state: &GuiState) -> bool {
    if !state.in_slider_drag.get() {
        return true;
    }
    if !state.slider_drag_checkpointed.get() {
        state.slider_drag_checkpointed.set(true);
        return true;
    }
    false
}
fn update_adjustment(
    state: &Rc<GuiState>,
    app: &PhotoApp,
    kind: &str,
    _display_name: &str,
    value: f32,
) -> Result<bool, String> {
    let changed = {
        let mut session = state.session.borrow_mut();
        let Some(active) = session.canvas.document.active_layer() else {
            return Err("select a matching adjustment layer first".into());
        };
        if active.kind != loom_photo_core::LayerKind::Adjustment
            || active.adjustment_type.as_deref() != Some(kind)
        {
            return Err(format!("select the {kind} adjustment layer first"));
        }
        let normalized = (value / 100.0).clamp(-1.0, 1.0);
        if (active.adjustment_value - normalized).abs() < 0.0001 {
            false
        } else {
            if should_checkpoint_slider(state) {
                session.checkpoint();
            }
            let index = session.canvas.document.active_layer_index;
            session.canvas.document.layers[index].adjustment_value = normalized;
            true
        }
    };
    if changed {
        mark_mutated(state);
        let mode = if state.in_slider_drag.get() {
            RefreshMode::InteractiveCanvas
        } else {
            RefreshMode::Full
        };
        refresh_photo_mode(app, state, mode)?;
    }
    Ok(changed)
}
fn apply_layer_transform(
    state: &Rc<GuiState>,
    app: &PhotoApp,
    x: f32,
    y: f32,
    scale_x: f32,
    scale_y: f32,
    rotation: f32,
) -> Result<bool, String> {
    let transform = transform_from_components(x, y, scale_x, scale_y, rotation);
    let changed = {
        let mut session = state.session.borrow_mut();
        let index = session.canvas.document.active_layer_index;
        let skip_ckpt = state.in_slider_drag.get() && state.slider_drag_checkpointed.get();
        if skip_ckpt {
            let layer_id = session
                .canvas
                .document
                .layers
                .get(index)
                .map(|l| l.id.clone())
                .ok_or_else(|| format!("unknown layer index {index}"))?;
            if session.canvas.document.layers[index].kind != loom_photo_core::LayerKind::Pixel {
                return Err(format!("layer {index} does not support transforms"));
            }
            transform.validate()?;
            session
                .canvas
                .document
                .set_layer_transform(&layer_id, transform)?
        } else {
            let res = session.set_layer_transform(index, transform)?;
            if res && state.in_slider_drag.get() {
                state.slider_drag_checkpointed.set(true);
            }
            res
        }
    };
    if changed {
        mark_mutated(state);
        let mode = if state.in_slider_drag.get() {
            RefreshMode::InteractiveCanvas
        } else {
            RefreshMode::Full
        };
        refresh_photo_mode(app, state, mode)?;
    }
    Ok(changed)
}
fn clamp_rect_to_canvas(rect: Rect, width: u32, height: u32) -> Option<Rect> {
    let x0 = rect.x.max(0.0);
    let y0 = rect.y.max(0.0);
    let x1 = rect.right().min(width as f32);
    let y1 = rect.bottom().min(height as f32);
    (x1 > x0 && y1 > y0).then(|| Rect::new(x0, y0, x1 - x0, y1 - y0))
}
fn select_active_layer_bounds(state: &Rc<GuiState>, app: &PhotoApp) -> Result<bool, String> {
    let selection = {
        let session = state.session.borrow();
        let bounds = session.canvas.active_layer_bounds();
        bounds.and_then(|bounds| {
            clamp_rect_to_canvas(
                bounds,
                session.canvas.document.width,
                session.canvas.document.height,
            )
        })
    };
    let Some(selection) = selection else {
        return Err("selected layer has no visible bounds".into());
    };
    let changed = state.session.borrow_mut().set_selection(Some(selection))?;
    if changed {
        mark_mutated(state);
        refresh_photo_with_state(app, state)?;
    }
    Ok(changed)
}
fn crop_to_selection(state: &Rc<GuiState>, app: &PhotoApp) -> Result<bool, String> {
    let selection = state.session.borrow().canvas.document.selection;
    let Some(selection) = selection else {
        return Err("select a layer region before cropping".into());
    };
    let changed = state.session.borrow_mut().set_crop(Some(selection))?;
    if changed {
        mark_mutated(state);
        refresh_photo_with_state(app, state)?;
    }
    Ok(changed)
}
fn layer_crop_for_document_selection(
    session: &PhotoSession,
    index: usize,
    selection: Rect,
) -> Result<Rect, String> {
    let document = &session.canvas.document;
    let selection = selection.within(document.width, document.height)?;
    let layer = document
        .layers
        .get(index)
        .ok_or_else(|| format!("unknown layer index {index}"))?;
    if layer.kind != loom_photo_core::LayerKind::Pixel {
        return Err(format!("layer {index} does not support crops"));
    }
    let image = session
        .canvas
        .layer_image(&layer.id)
        .ok_or_else(|| format!("layer '{}' has no pixel payload", layer.id))?;
    let transform = document.canvas_transform.compose(layer.transform);
    let inverse = transform
        .inverse()
        .ok_or_else(|| format!("layer '{}' transform has no finite inverse", layer.id))?;
    let local_selection = selection
        .transformed_bounds(inverse)
        .ok_or_else(|| "selection does not map to finite layer coordinates".to_string())?;
    clamp_rect_to_canvas(local_selection, image.width, image.height)
        .ok_or_else(|| "selection does not intersect the active layer pixels".to_string())
}
fn crop_active_layer_to_selection(state: &Rc<GuiState>, app: &PhotoApp) -> Result<bool, String> {
    let (index, crop) = {
        let session = state.session.borrow();
        let Some(selection) = session.canvas.document.selection else {
            return Err("select a layer region before cropping the active layer".into());
        };
        let index = session.canvas.document.active_layer_index;
        let crop = layer_crop_for_document_selection(&session, index, selection)?;
        (index, crop)
    };
    let changed = state
        .session
        .borrow_mut()
        .set_layer_crop(index, Some(crop))?;
    if changed {
        mark_mutated(state);
        refresh_photo_with_state(app, state)?;
    }
    Ok(changed)
}
fn clear_active_layer_crop(state: &Rc<GuiState>, app: &PhotoApp) -> Result<bool, String> {
    let index = state.session.borrow().canvas.document.active_layer_index;
    let changed = state.session.borrow_mut().set_layer_crop(index, None)?;
    if changed {
        mark_mutated(state);
        refresh_photo_with_state(app, state)?;
    }
    Ok(changed)
}
fn clear_selection(state: &Rc<GuiState>, app: &PhotoApp) -> Result<bool, String> {
    let changed = state.session.borrow_mut().set_selection(None)?;
    if changed {
        mark_mutated(state);
        refresh_photo_with_state(app, state)?;
    }
    Ok(changed)
}
fn clear_crop(state: &Rc<GuiState>, app: &PhotoApp) -> Result<bool, String> {
    let changed = state.session.borrow_mut().set_crop(None)?;
    if changed {
        mark_mutated(state);
        refresh_photo_with_state(app, state)?;
    }
    Ok(changed)
}
fn wire_transform_callback(app: &PhotoApp, state: &Rc<GuiState>) {
    let state = state.clone();
    let app_ref = app.as_weak();
    app.on_layer_transform_changed(move |x, y, scale_x, scale_y, rotation| {
        if let Some(app) = app_ref.upgrade() {
            if let Err(error) =
                apply_layer_transform(&state, &app, x, y, scale_x, scale_y, rotation)
            {
                set_status(&app, format!("Transform failed: {error}"));
            }
        }
    });
}
fn wire_selection_callbacks(app: &PhotoApp, state: &Rc<GuiState>) {
    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.on_select_layer_bounds(move || {
            if let Some(app) = app_ref.upgrade() {
                state.interaction.borrow_mut().wand_mask = None;
                if let Err(error) = select_active_layer_bounds(&state, &app) {
                    set_status(&app, format!("Selection failed: {error}"));
                }
            }
        });
    }
    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.on_crop_to_selection(move || {
            if let Some(app) = app_ref.upgrade() {
                state.interaction.borrow_mut().wand_mask = None;
                if let Err(error) = crop_to_selection(&state, &app) {
                    set_status(&app, format!("Crop failed: {error}"));
                }
            }
        });
    }
    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.on_clear_selection(move || {
            if let Some(app) = app_ref.upgrade() {
                state.interaction.borrow_mut().wand_mask = None;
                if let Err(error) = clear_selection(&state, &app) {
                    set_status(&app, format!("Clear selection failed: {error}"));
                }
            }
        });
    }
    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.on_clear_crop(move || {
            if let Some(app) = app_ref.upgrade() {
                if let Err(error) = clear_crop(&state, &app) {
                    set_status(&app, format!("Clear crop failed: {error}"));
                }
            }
        });
    }
    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.on_crop_active_layer_to_selection(move || {
            if let Some(app) = app_ref.upgrade() {
                if let Err(error) = crop_active_layer_to_selection(&state, &app) {
                    set_status(&app, format!("Layer crop failed: {error}"));
                }
            }
        });
    }
    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.on_clear_active_layer_crop(move || {
            if let Some(app) = app_ref.upgrade() {
                if let Err(error) = clear_active_layer_crop(&state, &app) {
                    set_status(&app, format!("Clear layer crop failed: {error}"));
                }
            }
        });
    }
}
fn wire_adjustment_callbacks(app: &PhotoApp, state: &Rc<GuiState>) {
    for (kind, display) in [
        ("brightness", "Brightness"),
        ("contrast", "Contrast"),
        ("saturation", "Saturation"),
    ] {
        let state = state.clone();
        let app_ref = app.as_weak();
        match kind {
            "brightness" => app.on_brightness_changed(move |value| {
                if let Some(app) = app_ref.upgrade() {
                    if let Err(error) = update_adjustment(&state, &app, kind, display, value) {
                        set_status(&app, format!("Brightness adjustment failed: {error}"));
                    }
                }
            }),
            "contrast" => app.on_contrast_changed(move |value| {
                if let Some(app) = app_ref.upgrade() {
                    if let Err(error) = update_adjustment(&state, &app, kind, display, value) {
                        set_status(&app, format!("Contrast adjustment failed: {error}"));
                    }
                }
            }),
            _ => app.on_saturation_changed(move |value| {
                if let Some(app) = app_ref.upgrade() {
                    if let Err(error) = update_adjustment(&state, &app, kind, display, value) {
                        set_status(&app, format!("Saturation adjustment failed: {error}"));
                    }
                }
            }),
        }
    }
}
fn wire_tool_callback(app: &PhotoApp) {
    let app_ref = app.as_weak();
    app.on_select_tool(move |tool| {
        if let Some(app) = app_ref.upgrade() {
            let (active_tool, pan_mode) = photo_tool_state(tool.as_str());
            app.set_active_tool(active_tool);
            app.set_pan_mode(pan_mode);
            set_status(&app, format!("{} tool selected", tool.as_str()));
        }
    });
}
fn main() -> Result<(), String> {
    let args = parse_args()?;
    if let Some(output) = &args.screenshot {
        return render_headless(&args, output);
    }
    if args.smoke {
        let output =
            std::env::temp_dir().join(format!("loom-photo-smoke-{}.png", std::process::id()));
        return render_headless(&args, &output.to_string_lossy());
    }
    if let Some(out_dir) = &args.journey {
        return run_journey(&args, out_dir);
    }
    loom_desktop::windows_platform::init_backend_if_needed()?;
    loom_desktop::macos_menu::init_backend_without_default_menu()?;
    let app = PhotoApp::new().map_err(|error| error.to_string())?;
    #[cfg(target_os = "windows")]
    window_chrome::apply(&app, loom_desktop::window_frame::WindowFrame::Loom);
    macos_chrome::install_macos_app_icon();
    app.set_local_menu_visible(!cfg!(target_os = "macos"));
    configure_direction(&app, args.rtl);
    macos_chrome::apply_ui_font(&app, true);
    apply_theme(&app, &args.theme);
    app.window()
        .set_size(PhysicalSize::new(args.size.0, args.size.1));
    configure_responsive_layout(&app, args.size);
    let recovered = desktop_polish::initialize_recovery()?;
    let mut restored_from_recovery = false;
    let mut open_error: Option<String> = None;
    let initial = if args.open.is_some() {
        match initial_canvas(&args) {
            Ok((canvas, notice)) => {
                open_error = notice;
                canvas
            }
            Err(error) => {
                // Keep the window open with an actionable message instead of
                // exiting before any window appears (issue #106).
                open_error = Some(format!(
                    "Couldn't open '{}': {error}",
                    args.open.as_deref().unwrap_or_default()
                ));
                blank_canvas()?
            }
        }
    } else if let Some(canvas) = recovered
        .as_deref()
        .and_then(|bytes| load_photo_canvas(bytes).ok())
    {
        restored_from_recovery = true;
        canvas
    } else {
        // A fresh launch starts from a blank canvas behind the Start Hub,
        // not from the Alpine Golden Hour sample.
        blank_canvas()?
    };
    let initial_path = if open_error.is_some() {
        None
    } else {
        args.open
            .as_ref()
            .map(PathBuf::from)
            .filter(|path| is_native_project(path))
    };
    let menu_service = Rc::new(NativeMenuBar::new().with_command_routed_quit());
    let mut gui_state = new_gui_state(
        PhotoSession::new(initial),
        initial_path,
        Rc::new(NativeFileDialogs),
    )?;
    if restored_from_recovery {
        gui_state.saved_rev.set(u64::MAX);
    }
    gui_state.menu_service = Some(menu_service.clone());
    gui_state.recovery_enabled.set(true);
    let state = Rc::new(gui_state);
    app.set_local_menu_visible(!cfg!(target_os = "macos"));
    menus::wire_keyboard(&app);
    wire_all_callbacks(&app, &state);
    if args.perf_hud {
        desktop_polish::enable_perf_hud(&app, true);
    }
    let menu_bar = build_photo_menu_bar(&app);
    menu_service
        .install_menu_bar(&menu_bar)
        .map_err(|error| error.to_string())?;
    let app_ref = app.as_weak();
    menu_service
        .register_action_sink(std::sync::Arc::new(move |action: CommandAction| {
            schedule_menu_action(&app_ref, action)
        }))
        .map_err(|error| error.to_string())?;
    menus::wire_action(&app, menu_service.clone());
    refresh_photo_with_state(&app, &state)?;
    if let Some(error) = &open_error {
        set_status(&app, error.as_str());
    }
    if args.palette {
        app.set_palette_query(SharedString::from("ex"));
        rebuild_palette(&app, "ex");
        app.set_palette_selected(0);
        app.set_palette_open(true);
    }
    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.on_request_quit(move || {
            if let Some(app) = app_ref.upgrade() {
                if photo_is_dirty(&state) {
                    state
                        .pending_replacement
                        .set(Some(PendingReplacement::Close));
                    app.set_save_changes_document(SharedString::from("current photo"));
                    app.set_save_changes_open(true);
                    return;
                }
            }
            desktop_polish::clear_recovery_on_clean_exit();
            let _ = slint::quit_event_loop();
        });
    }
    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.window().on_close_requested(move || {
            if let Some(app) = app_ref.upgrade() {
                if photo_is_dirty(&state) {
                    state
                        .pending_replacement
                        .set(Some(PendingReplacement::Close));
                    app.set_save_changes_document(SharedString::from("current photo"));
                    app.set_save_changes_open(true);
                    return slint::CloseRequestResponse::KeepWindowShown;
                }
            }
            desktop_polish::clear_recovery_on_clean_exit();
            if lifecycle::clean_close_quits_event_loop(cfg!(target_os = "macos")) {
                let _ = slint::quit_event_loop();
            }
            slint::CloseRequestResponse::HideWindow
        });
    }
    app.show().map_err(|error| error.to_string())?;
    #[cfg(target_os = "macos")]
    {
        let weak = app.as_weak();
        let initial_dirty = photo_is_dirty(&state);
        let initial_path = state.save_path.borrow().clone();
        slint::invoke_from_event_loop(move || {
            macos_chrome::install_macos_app_icon();
            if let Some(app) = weak.upgrade() {
                loom_desktop::macos_window::apply(
                    &app.window().window_handle(),
                    app.global::<Theme>().get_active_theme().as_str(),
                );
                macos_chrome::sync_macos_window(&app, initial_dirty, initial_path.as_deref());
                app.invoke_focus_app();
            }
        })
        .ok();
    }
    if !args.smoke && !args.palette && args.open.is_none() && !restored_from_recovery {
        app.global::<PhotoStartHubState>().set_open(true);
    }
    app.invoke_focus_app();
    let res = slint::run_event_loop().map_err(|error| error.to_string());
    desktop_polish::clear_recovery_on_clean_exit();
    res
}
fn wire_all_callbacks(app: &PhotoApp, state: &Rc<GuiState>) {
    macro_rules! mutate_and_refresh {
        ($callback:ident, $body:expr) => {{
            let state = state.clone();
            let app_ref = app.as_weak();
            app.$callback(move || {
                if let Some(app) = app_ref.upgrade() {
                    state.slider_drag_checkpointed.set(false);
                    let changed = {
                        let mut session = state.session.borrow_mut();
                        ($body)(&mut session)
                    };
                    if changed {
                        let sel = state.session.borrow().canvas.document.selection;
                        let mut inter = state.interaction.borrow_mut();
                        inter.wand_mask.take_if(|(r, _)| Some(*r) != sel);
                        drop(inter);
                        mark_mutated(&state);
                        if let Err(error) = refresh_photo_with_state(&app, &state) {
                            set_status(&app, format!("Operation failed: {error}"));
                        }
                    }
                }
            });
        }};
    }
    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.on_new_project(move || {
            if let Some(app) = app_ref.upgrade() {
                if photo_is_dirty(&state) {
                    state.pending_replacement.set(Some(PendingReplacement::New));
                    app.set_save_changes_document(SharedString::from("Untitled Photo"));
                    app.set_save_changes_open(true);
                    return;
                }
                if let Err(error) = replace_with_blank_project(&app, &state) {
                    set_status(&app, format!("New project failed: {error}"));
                }
            }
        });
    }
    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.on_request_new_dialog(move || {
            if let Some(app) = app_ref.upgrade() {
                if photo_is_dirty(&state) {
                    state
                        .pending_replacement
                        .set(Some(PendingReplacement::NewDialog));
                    app.set_save_changes_document(SharedString::from("current photo"));
                    app.set_save_changes_open(true);
                    return;
                }
                app.set_new_doc_open(true);
            }
        });
    }
    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.on_open_project(move || {
            if let Some(app) = app_ref.upgrade() {
                if photo_is_dirty(&state) {
                    state
                        .pending_replacement
                        .set(Some(PendingReplacement::Open));
                    app.set_save_changes_document(SharedString::from("current photo"));
                    app.set_save_changes_open(true);
                    return;
                }
                open_project_from_picker(&app, &state);
            }
        });
    }
    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.on_save_changes_cancel(move || {
            if let Some(app) = app_ref.upgrade() {
                state.pending_replacement.set(None);
                app.set_save_changes_open(false);
            }
        });
    }
    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.on_save_changes_discard(move || {
            if let Some(app) = app_ref.upgrade() {
                let pending = state.pending_replacement.take();
                app.set_save_changes_open(false);
                match pending {
                    Some(PendingReplacement::New) => {
                        if let Err(error) = replace_with_blank_project(&app, &state) {
                            set_status(&app, format!("New project failed: {error}"));
                        }
                    }
                    Some(PendingReplacement::NewDialog) => app.set_new_doc_open(true),
                    Some(PendingReplacement::Open) => open_project_from_picker(&app, &state),
                    Some(PendingReplacement::Close) => {
                        mark_clean(&state);
                        let _ = slint::quit_event_loop();
                    }
                    None => {}
                }
            }
        });
    }
    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.on_save_changes_save(move || {
            if let Some(app) = app_ref.upgrade() {
                let pending = state.pending_replacement.take();
                match save_current_project(&app, &state, false) {
                    Ok(true) => {
                        app.set_save_changes_open(false);
                        match pending {
                            Some(PendingReplacement::New) => {
                                if let Err(error) = replace_with_blank_project(&app, &state) {
                                    set_status(&app, format!("New project failed: {error}"));
                                }
                            }
                            Some(PendingReplacement::NewDialog) => app.set_new_doc_open(true),
                            Some(PendingReplacement::Open) => {
                                open_project_from_picker(&app, &state)
                            }
                            Some(PendingReplacement::Close) => {
                                let _ = slint::quit_event_loop();
                            }
                            None => {}
                        }
                    }
                    Ok(false) => {
                        state.pending_replacement.set(pending);
                    }
                    Err(error) => {
                        state.pending_replacement.set(pending);
                        set_status(&app, format!("Save failed: {error}"));
                    }
                }
            }
        });
    }
    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.on_save_project(move || {
            if let Some(app) = app_ref.upgrade() {
                if let Err(error) = save_current_project(&app, &state, false) {
                    set_status(&app, format!("Save failed: {error}"));
                }
                if let Some(menu_service) = &state.menu_service {
                    sync_menu_state(menu_service, &app, &state);
                }
            }
        });
    }
    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.on_save_as_project(move || {
            if let Some(app) = app_ref.upgrade() {
                if let Err(error) = save_current_project(&app, &state, true) {
                    set_status(&app, format!("Save As failed: {error}"));
                }
                if let Some(menu_service) = &state.menu_service {
                    sync_menu_state(menu_service, &app, &state);
                }
            }
        });
    }
    mutate_and_refresh!(on_undo, |session: &mut PhotoSession| session.undo());
    mutate_and_refresh!(on_redo, |session: &mut PhotoSession| session.redo());
    mutate_and_refresh!(on_remove_layer, |session: &mut PhotoSession| {
        let index = session.canvas.document.active_layer_index;
        session.remove_layer(index)
    });
    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.on_select_layer(move |index| {
            if let Some(app) = app_ref.upgrade() {
                if index >= 0 {
                    state
                        .session
                        .borrow_mut()
                        .canvas
                        .document
                        .select_layer(index as usize);
                    let _ = refresh_photo_with_state(&app, &state);
                }
            }
        });
    }
    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.on_toggle_layer_visibility(move |index| {
            if let Some(app) = app_ref.upgrade() {
                if index >= 0 {
                    let toggled = {
                        let mut session = state.session.borrow_mut();
                        if (index as usize) < session.canvas.document.layers.len() {
                            session.checkpoint();
                            session.canvas.document.layers[index as usize].visible =
                                !session.canvas.document.layers[index as usize].visible;
                            true
                        } else {
                            false
                        }
                    };
                    if toggled {
                        mark_mutated(&state);
                    }
                    let _ = refresh_photo_with_state(&app, &state);
                }
            }
        });
    }
    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.on_opacity_changed(move |value| {
            if let Some(app) = app_ref.upgrade() {
                let next_opacity = (value / 100.0).clamp(0.0, 1.0);
                let changed = {
                    let mut session = state.session.borrow_mut();
                    let index = session.canvas.document.active_layer_index;
                    if index < session.canvas.document.layers.len() {
                        if (session.canvas.document.layers[index].opacity - next_opacity).abs()
                            < 1e-4
                        {
                            false
                        } else {
                            if should_checkpoint_slider(&state) {
                                session.checkpoint();
                            }
                            session.canvas.document.layers[index].opacity = next_opacity;
                            true
                        }
                    } else {
                        false
                    }
                };
                if !changed {
                    return;
                }
                mark_mutated(&state);
                let mode = if state.in_slider_drag.get() {
                    RefreshMode::InteractiveCanvas
                } else {
                    RefreshMode::Full
                };
                let _ = refresh_photo_mode(&app, &state, mode);
            }
        });
    }
    {
        let state = state.clone();
        app.on_slider_drag_started(move || {
            state.in_slider_drag.set(true);
            state.slider_drag_checkpointed.set(false);
        });
    }
    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.on_slider_drag_ended(move || {
            let was_dragging = state.in_slider_drag.replace(false);
            let did_mutate = state.slider_drag_checkpointed.replace(false);
            if was_dragging && did_mutate {
                if let Some(app) = app_ref.upgrade() {
                    let _ = refresh_photo_with_state(&app, &state);
                    if state.recovery_enabled.get() {
                        desktop_polish::schedule_debounced_recovery(state.clone());
                    }
                }
            } else {
                desktop_polish::flush_recovery_if_pending(&state);
            }
        });
    }
    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.on_toggle_layers(move || {
            if let Some(app) = app_ref.upgrade() {
                app.set_show_layers(!app.get_show_layers());
                if let Some(menu_service) = &state.menu_service {
                    sync_menu_state(menu_service, &app, &state);
                }
            }
        });
    }
    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.on_toggle_grid(move || {
            if let Some(app) = app_ref.upgrade() {
                app.set_show_grid(!app.get_show_grid());
                if let Some(menu_service) = &state.menu_service {
                    sync_menu_state(menu_service, &app, &state);
                }
            }
        });
    }
    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.on_toggle_perf_hud(move || {
            if let Some(app) = app_ref.upgrade() {
                let hud = app.global::<LoomPerfHudState>();
                desktop_polish::enable_perf_hud(&app, !hud.get_enabled());
                if let Some(menu_service) = &state.menu_service {
                    sync_menu_state(menu_service, &app, &state);
                }
            }
        });
    }
    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.on_apply_theme(move |theme| {
            if let Some(app) = app_ref.upgrade() {
                macos_chrome::apply_theme_name(&app, theme.as_str());
                let _ = refresh_photo_with_state(&app, &state);
            }
        });
    }
    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.on_blend_mode_changed(move |value| {
            if let Some(app) = app_ref.upgrade() {
                let next_mode = match value.as_str() {
                    "Multiply" => BlendMode::Multiply,
                    "Screen" => BlendMode::Screen,
                    "Overlay" => BlendMode::Overlay,
                    "Darken" => BlendMode::Darken,
                    "Lighten" => BlendMode::Lighten,
                    "Difference" => BlendMode::Difference,
                    "Hard Light" => BlendMode::HardLight,
                    _ => BlendMode::Normal,
                };
                let changed = {
                    let mut session = state.session.borrow_mut();
                    let index = session.canvas.document.active_layer_index;
                    if index < session.canvas.document.layers.len()
                        && session.canvas.document.layers[index].blend_mode != next_mode
                    {
                        session.checkpoint();
                        session.canvas.document.layers[index].blend_mode = next_mode;
                        true
                    } else {
                        false
                    }
                };
                if changed {
                    mark_mutated(&state);
                    let _ = refresh_photo_with_state(&app, &state);
                }
            }
        });
    }
    wire_transform_callback(app, state);
    wire_selection_callbacks(app, state);
    wire_add_adjustment_callback(app, state);
    wire_adjustment_callbacks(app, state);
    wire_tool_callback(app);
    lifecycle::wire_import_callback(app, state);
    lifecycle::wire_export_callbacks(app, state);
    desktop_polish::wire_desktop_polish(app);
    pro_callbacks::wire_pro_callbacks(app, state);
    pixelmator_callbacks::wire(app, state);
    photo_features::wire(app, state);
    wire_responsive_layout(app, state.clone());
    wire_add_layer_callback(app, state);
    wire_move_layer_callback(app, state);
    wire_inspector_callback(app, state);
    wire_palette(app);
}
#[cfg(test)]
mod audit_tests;
#[cfg(test)]
mod desktop_tests;
#[cfg(test)]
mod parity_tests;
