//! Pictures on slides: the "Insert Image" flow and everything the views need to
//! draw them (decoded images for the canvas and slide-strip thumbnails).

use std::cell::RefCell;
use std::collections::hash_map::DefaultHasher;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::path::Path;

use loom_desktop::{FileFilter, OpenFileRequest};
use loom_present_core::{ElementType, ImageAsset, PresentationDocument, Slide, SlideElement};
use slint::{
    ComponentHandle, Image, Model, ModelRc, Rgba8Pixel, SharedPixelBuffer, SharedString, VecModel,
};

use crate::model_sync::synced;
use crate::{element_type_index, GuiState, PresentApp, ThumbRows};

/// Longest side, in pixels, a picture is decoded to for drawing at 1x. A display
/// with a scale factor of N draws it at N times this size, so a 2x display never
/// shows a 1x bitmap stretched and blurred.
const DRAW_SIDE: u32 = 1280;
/// Hard ceiling on the decoded side, whatever the display density.
const MAX_DRAW_SIDE: u32 = 4096;
/// Decoded pixels kept between refreshes; the cache is dropped past this budget
/// (48 pictures of the 1x draw size).
const CACHE_PIXEL_BUDGET: u64 = 48 * (DRAW_SIDE as u64) * (DRAW_SIDE as u64);

#[derive(Default)]
struct DrawCache {
    images: HashMap<String, Image>,
    pixels: u64,
}

thread_local! {
    static DECODED: RefCell<DrawCache> = RefCell::new(DrawCache::default());
    /// Whole device pixels per logical pixel of the window being drawn.
    static DRAW_DENSITY: std::cell::Cell<u32> = const { std::cell::Cell::new(1) };
}

/// Tell the picture cache how dense the display is. Called from `sync` with the
/// window's scale factor so pictures are decoded for the pixels they will cover.
fn set_draw_density(scale_factor: f32) {
    DRAW_DENSITY.with(|d| d.set(scale_factor.ceil().clamp(1.0, 4.0) as u32));
}

fn draw_side() -> u32 {
    (DRAW_SIDE * DRAW_DENSITY.with(|d| d.get())).min(MAX_DRAW_SIDE)
}

/// The picture ready to draw. Decoding happens once per asset and density, not
/// once per refresh.
pub(crate) fn image_for(asset: &ImageAsset) -> Image {
    image_for_element(asset, None)
}

/// Decodes and optionally crops/masks/flips a picture for rendering on canvas & thumbnails.
pub(crate) fn image_for_element(asset: &ImageAsset, element: Option<&SlideElement>) -> Image {
    let side = draw_side();
    let eff = element.and_then(|e| e.effects.as_ref());
    let crop = eff.and_then(|x| x.crop);
    let mask = eff.and_then(|x| x.mask);
    let flip_h = element.is_some_and(|e| e.flip_h);
    let flip_v = element.is_some_and(|e| e.flip_v);
    let key = format!(
        "{}@{side}:{:?}:{:?}:{flip_h}:{flip_v}",
        asset.id, crop, mask
    );
    DECODED.with(|cache| {
        let mut cache = cache.borrow_mut();
        if let Some(image) = cache.images.get(&key) {
            return image.clone();
        }
        let image = match asset.preview_rgba(side) {
            Ok((mut width, mut height, mut rgba)) => {
                if let Some(c) = crop {
                    let (cw, ch, crgba) =
                        loom_present_core::apply_crop_rgba(width, height, &rgba, c);
                    width = cw;
                    height = ch;
                    rgba = crgba;
                }
                if let Some(m) = mask {
                    loom_present_core::apply_shape_mask_rgba(width, height, &mut rgba, m);
                }
                if flip_h || flip_v {
                    let mut buf = image::RgbaImage::from_raw(width, height, rgba)
                        .unwrap_or_else(|| image::RgbaImage::new(width.max(1), height.max(1)));
                    if flip_h {
                        image::imageops::flip_horizontal_in_place(&mut buf);
                    }
                    if flip_v {
                        image::imageops::flip_vertical_in_place(&mut buf);
                    }
                    Image::from_rgba8(SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(
                        buf.as_raw(),
                        buf.width(),
                        buf.height(),
                    ))
                } else {
                    Image::from_rgba8(SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(
                        &rgba, width, height,
                    ))
                }
            }
            Err(_) => Image::default(),
        };
        let size = image.size();
        let pixels = u64::from(size.width) * u64::from(size.height);
        if cache.pixels + pixels > CACHE_PIXEL_BUDGET {
            cache.images.clear();
            cache.pixels = 0;
        }
        cache.pixels += pixels;
        cache.images.insert(key, image.clone());
        image
    })
}

/// What a picture is called to the user: its file name.
pub(crate) fn picture_name(document: &PresentationDocument, element: &SlideElement) -> String {
    document
        .asset_for(element)
        .map_or_else(|| "Picture".to_string(), |asset| asset.name.clone())
}

/// One image per element of `slide`; elements that are not pictures get an empty image.
pub(crate) fn images_for(document: &PresentationDocument, slide: Option<&Slide>) -> Vec<Image> {
    slide.map_or_else(Vec::new, |slide| {
        slide
            .elements
            .iter()
            .map(|element| {
                document
                    .asset_for(element)
                    .map_or_else(Image::default, |asset| {
                        image_for_element(asset, Some(element))
                    })
            })
            .collect()
    })
}

fn element_meta(e: &SlideElement) -> crate::ElementVisualMeta {
    let eff = e.effects.as_ref();
    let spec = crate::shape_paths::render_spec(e);
    let stroke_width = eff.map_or(0.0, |x| x.stroke_width);
    let stroke_hex = eff
        .and_then(|x| x.stroke_color.as_deref())
        .unwrap_or("#1d1d1f");
    let grad = eff.and_then(|x| x.gradient.as_ref());
    let grad_start = grad
        .and_then(|g| g.stops.first())
        .map(|s| crate::object_parts::color(&s.color))
        .unwrap_or_else(|| crate::object_parts::color("#3b82f6"));
    let grad_end = grad
        .and_then(|g| g.stops.last())
        .map(|s| crate::object_parts::color(&s.color))
        .unwrap_or_else(|| crate::object_parts::color("#1d4ed8"));
    let custom_fill = (!e.style.no_fill)
        .then(|| e.style.fill.as_deref().filter(|s| !s.is_empty()))
        .flatten();
    crate::ElementVisualMeta {
        opacity: eff.map_or(1.0, |x| x.opacity),
        corner_radius: eff.map_or(0.0, |x| x.corner_radius),
        has_shadow: eff.is_some_and(|x| x.shadow.is_some()),
        shadow_dx: eff
            .and_then(|x| x.shadow.as_ref())
            .map_or(0.0, |s| s.offset_x),
        shadow_dy: eff
            .and_then(|x| x.shadow.as_ref())
            .map_or(0.0, |s| s.offset_y),
        locked: e.locked,
        flip_h: e.flip_h,
        flip_v: e.flip_v,
        stroke_width,
        stroke_color: crate::object_parts::color(stroke_hex),
        has_stroke: stroke_width > 0.0,
        stroke_dash: eff.map_or(0, |x| match x.stroke_dash {
            loom_present_core::StrokeDash::Solid => 0,
            loom_present_core::StrokeDash::Dashed => 1,
            loom_present_core::StrokeDash::Dotted => 2,
        }),
        has_gradient: grad.is_some(),
        grad_start,
        grad_end,
        grad_angle: grad.map_or(180.0, |g| g.angle_deg),
        has_custom_fill: custom_fill.is_some(),
        no_fill: e.style.no_fill,
        fill_color: custom_fill
            .map(crate::object_parts::color)
            .unwrap_or_else(|| slint::Color::from_argb_encoded(0)),
        aabb_x: spec.aabb_x,
        aabb_y: spec.aabb_y,
        aabb_w: spec.aabb_w,
        aabb_h: spec.aabb_h,
        fill_commands: spec.fill_commands.into(),
        stroke_commands: spec.stroke_commands.into(),
        selection_commands: spec.selection_commands.into(),
        uses_path: spec.uses_path,
        rotation: e.rotation_deg,
        anim_opacity: 1.0,
        anim_dx: 0.0,
        anim_dy: 0.0,
        vanchor: crate::object_parts::vanchor_index(e.style.vertical_anchor),
    }
}

/// Runs change what is drawn without changing the text or the object's style.
fn hash_runs(element: &loom_present_core::SlideElement, hasher: &mut DefaultHasher) {
    if !element.runs.is_empty() {
        format!("{:?}", element.runs).hash(hasher);
    }
}

fn fingerprint(document: &PresentationDocument, slide: &Slide, slide_idx: usize) -> String {
    let mut hasher = DefaultHasher::new();
    document.aspect_ratio_wide.hash(&mut hasher);
    slide.bg_color.hash(&mut hasher);
    slide.hidden.hash(&mut hasher);
    slide.indent_level.hash(&mut hasher);
    slide.section_collapsed.hash(&mut hasher);
    loom_present_core::slide_order::is_slide_group_header(&document.slides, slide_idx)
        .hash(&mut hasher);
    loom_present_core::slide_order::is_slide_collapsed_child(&document.slides, slide_idx)
        .hash(&mut hasher);
    if let Some(ref bg) = slide.dynamic_bg {
        bg.hash_key(&mut hasher);
    }
    for element in &slide.elements {
        element.id.hash(&mut hasher);
        element_type_index(&element.element_type).hash(&mut hasher);
        element.content.hash(&mut hasher);
        hash_runs(element, &mut hasher);
        element.flip_h.hash(&mut hasher);
        element.flip_v.hash(&mut hasher);
        element.locked.hash(&mut hasher);
        if let Some(ref eff) = element.effects {
            format!("{eff:?}").hash(&mut hasher);
        }
        if !element.style.is_default() {
            // Size, weight, colours and alignment change what the thumbnail shows.
            format!("{:?}", element.style).hash(&mut hasher);
        }
        for value in [
            element.x,
            element.y,
            element.width,
            element.height,
            element.rotation_deg,
        ] {
            value.to_bits().hash(&mut hasher);
        }
        if element.element_type == ElementType::Picture {
            document.asset_for(element).is_some().hash(&mut hasher);
        }
    }
    format!("{:016x}", hasher.finish())
}

/// The canvas rows of one slide as a thumbnail or presenter view draws them.
/// Selection is never shown on a thumbnail.
pub(crate) fn rows_for(document: &PresentationDocument, slide: Option<&Slide>) -> ThumbRows {
    rows_for_index(document, slide, None)
}

pub(crate) fn rows_for_index(
    document: &PresentationDocument,
    slide: Option<&Slide>,
    slide_index: Option<usize>,
) -> ThumbRows {
    #[cfg(test)]
    ROWS_BUILT.with(|built| built.set(built.get() + 1));
    let resolved_idx = slide_index
        .or_else(|| slide.and_then(|s| document.slides.iter().position(|cand| cand.id == s.id)));
    let elements = slide.map(|slide| slide.elements.as_slice()).unwrap_or(&[]);
    let floats = |values: Vec<f32>| ModelRc::new(VecModel::from(values));
    let text = |element: &SlideElement| {
        if element.element_type == ElementType::Picture {
            SharedString::from(picture_name(document, element))
        } else {
            SharedString::from(element.content.as_str())
        }
    };
    ThumbRows {
        key: match (slide, resolved_idx) {
            (Some(slide), Some(idx)) => fingerprint(document, slide, idx),
            (Some(slide), None) => fingerprint(document, slide, 0),
            _ => String::new(),
        }
        .into(),
        labels: ModelRc::new(VecModel::from(
            elements.iter().map(text).collect::<Vec<_>>(),
        )),
        contents: ModelRc::new(VecModel::from(
            elements.iter().map(text).collect::<Vec<_>>(),
        )),
        xs: floats(elements.iter().map(|e| e.x).collect()),
        ys: floats(elements.iter().map(|e| e.y).collect()),
        widths: floats(elements.iter().map(|e| e.width).collect()),
        heights: floats(elements.iter().map(|e| e.height).collect()),
        rotations: floats(elements.iter().map(|e| e.rotation_deg).collect()),
        types: ModelRc::new(VecModel::from(
            elements
                .iter()
                .map(|e| element_type_index(&e.element_type))
                .collect::<Vec<_>>(),
        )),
        images: ModelRc::new(VecModel::from(images_for(document, slide))),
        parts: ModelRc::new(VecModel::from(
            elements
                .iter()
                .map(|e| {
                    ModelRc::new(VecModel::from(crate::object_parts::parts_for(
                        e,
                        document.aspect_ratio_wide,
                    )))
                })
                .collect::<Vec<_>>(),
        )),
        meta: ModelRc::new(VecModel::from(
            elements.iter().map(element_meta).collect::<Vec<_>>(),
        )),
        has_bg_color: slide.is_some(),
        bg_color: slide
            .map(|s| {
                if s.bg_color.trim().is_empty() {
                    crate::object_parts::color("#ffffff")
                } else {
                    crate::object_parts::color(&s.bg_color)
                }
            })
            .unwrap_or_else(|| slint::Color::from_argb_encoded(0xFFFF_FFFF)),
        has_dynamic_bg: slide.and_then(|s| s.dynamic_bg.as_ref()).is_some(),
        dynamic_bg_image: slide
            .and_then(|s| s.dynamic_bg.as_ref())
            .map(crate::dynamic_bg_view::thumbnail_image)
            .unwrap_or_default(),
        hidden: slide.is_some_and(|s| s.hidden),
        indent: slide.map_or(0, |s| i32::from(s.indent_level)),
        is_group_header: resolved_idx.is_some_and(|idx| {
            loom_present_core::slide_order::is_slide_group_header(&document.slides, idx)
        }),
        collapsed: slide.is_some_and(|s| s.section_collapsed),
        hidden_by_parent: resolved_idx.is_some_and(|idx| {
            loom_present_core::slide_order::is_slide_collapsed_child(&document.slides, idx)
        }),
    }
}

/// Which slides have a row in the strip, and each slide's row.
fn sync_strip_rows(app: &PresentApp, document: &PresentationDocument) {
    let (mut slides, mut rows) = (Vec::new(), Vec::new());
    for index in 0..document.slides.len() {
        if !loom_present_core::slide_order::is_slide_collapsed_child(&document.slides, index) {
            slides.push(index as i32);
        }
        rows.push((slides.len().max(1) - 1) as i32);
    }
    let changed = |model: ModelRc<i32>, new: &[i32]| !model.iter().eq(new.iter().copied());
    if changed(app.get_strip_slides(), &slides) {
        app.set_strip_slides(ModelRc::new(VecModel::from(slides)));
    }
    if changed(app.get_strip_rows(), &rows) {
        app.set_strip_rows(ModelRc::new(VecModel::from(rows)));
    }
}

#[cfg(test)]
thread_local! {
    static PARTS_BUILT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn parts_fingerprint(slide: &Slide, wide: bool) -> String {
    let mut hasher = DefaultHasher::new();
    wide.hash(&mut hasher);
    slide.id.hash(&mut hasher);
    for element in &slide.elements {
        element.id.hash(&mut hasher);
        element_type_index(&element.element_type).hash(&mut hasher);
        element.content.hash(&mut hasher);
        hash_runs(element, &mut hasher);
        element.locked.hash(&mut hasher);
        element.flip_h.hash(&mut hasher);
        element.flip_v.hash(&mut hasher);
        if let Some(ref eff) = element.effects {
            format!("{eff:?}").hash(&mut hasher);
        }
        if !element.style.is_default() {
            format!("{:?}", element.style).hash(&mut hasher);
        }
        if let Some(table) = element.table() {
            format!("{table:?}").hash(&mut hasher);
            let cell = crate::object_parts::active_cell_for(element);
            format!(
                "{:?}",
                (cell.fx, cell.fy, cell.fw, cell.fh, cell.text.as_str())
            )
            .hash(&mut hasher);
        }
        if let Some(chart) = element.chart() {
            format!("{chart:?}").hash(&mut hasher);
        }
        for value in [
            element.x,
            element.y,
            element.width,
            element.height,
            element.rotation_deg,
        ] {
            value.to_bits().hash(&mut hasher);
        }
    }
    format!("{:016x}", hasher.finish())
}

/// Brings the canvas pictures and the slide strip's thumbnails in line with the
/// document.
pub(crate) fn sync(app: &PresentApp, document: &PresentationDocument) {
    set_draw_density(app.window().scale_factor());
    app.set_element_images(synced(
        app.get_element_images(),
        images_for(document, document.active_slide()),
    ));
    let parts_key = document.active_slide().map_or_else(String::new, |slide| {
        parts_fingerprint(slide, document.aspect_ratio_wide)
    });
    let parts = app.global::<crate::ObjectParts>();
    if parts.get_parts_key().as_str() != parts_key {
        #[cfg(test)]
        PARTS_BUILT.with(|c| c.set(c.get() + 1));
        crate::element_style_ui::parity_ui::record_perf_rebuild();
        parts.set_parts_key(parts_key.into());
        parts.set_active_cells(ModelRc::new(VecModel::from(
            document
                .active_slide()
                .map(|slide| slide.elements.as_slice())
                .unwrap_or(&[])
                .iter()
                .map(crate::object_parts::active_cell_for)
                .collect::<Vec<_>>(),
        )));
        parts.set_main(ModelRc::new(VecModel::from(
            document
                .active_slide()
                .map(|slide| slide.elements.as_slice())
                .unwrap_or(&[])
                .iter()
                .map(|e| {
                    ModelRc::new(VecModel::from(crate::object_parts::parts_for(
                        e,
                        document.aspect_ratio_wide,
                    )))
                })
                .collect::<Vec<_>>(),
        )));
        parts.set_element_meta(ModelRc::new(VecModel::from(
            document
                .active_slide()
                .map(|slide| slide.elements.as_slice())
                .unwrap_or(&[])
                .iter()
                .map(element_meta)
                .collect::<Vec<_>>(),
        )));
    }
    sync_thumbnails(app, document);
    if app.global::<crate::ElementInk>().get_slide_sorter_open() {
        let parts = app.global::<crate::ObjectParts>();
        parts.set_sorter_active_index(document.active_index as i32);
    }
}

/// The slides whose thumbnails the strip needs: those it shows within the window
/// from `first` over `count` slide indices. A collapsed group's hidden children
/// lie inside that span but have no row, so they are left out.
pub(crate) fn thumbnail_window(
    first: usize,
    count: usize,
    len: usize,
    shown: &[i32],
) -> Vec<usize> {
    let end = first.saturating_add(count).min(len);
    (first.min(len)..end)
        .filter(|index| shown.contains(&(*index as i32)))
        .collect()
}

thread_local! {
    /// The rows the Slide Sorter draws, as first slide index and count, as Slint
    /// reports them. Collapsed children are slides like any other in this range.
    static SORTER_WINDOW: std::cell::Cell<(usize, usize)> = const { std::cell::Cell::new((0, 0)) };
}

/// Records the rows the Slide Sorter draws. Its thumbnails follow this window.
pub(crate) fn set_sorter_window(first: i32, count: i32) {
    let first = usize::try_from(first).unwrap_or(0);
    let count = usize::try_from(count).unwrap_or(0);
    SORTER_WINDOW.with(|window| window.set((first, count)));
}

/// The slides the Slide Sorter draws, clipped to the deck.
fn sorter_rows(len: usize) -> Vec<usize> {
    let (first, count) = SORTER_WINDOW.with(std::cell::Cell::get);
    (first.min(len)..first.saturating_add(count).min(len)).collect()
}

/// Thumbnails of the slides on screen: the strip's window (it reports them through
/// `strip-first` and `strip-count`), or while the Slide Sorter is open, the rows the
/// sorter reports. Every other row is an empty placeholder, so a thumbnail that is
/// no longer on screen is released. A thumbnail is rewritten only when its slide
/// changed, so an edit costs the window, not the deck.
pub(crate) fn sync_thumbnails(app: &PresentApp, document: &PresentationDocument) {
    let first = usize::try_from(app.get_strip_first()).unwrap_or(0);
    let count = usize::try_from(app.get_strip_count()).unwrap_or(0);
    sync_strip_rows(app, document);
    let shown: Vec<i32> = app.get_strip_slides().iter().collect();
    let window: Vec<usize> = if app.global::<crate::ElementInk>().get_slide_sorter_open() {
        sorter_rows(document.slides.len())
    } else {
        thumbnail_window(first, count, document.slides.len(), &shown)
    };
    let current = app.get_slide_thumbs();
    let model = current.as_any().downcast_ref::<VecModel<ThumbRows>>();
    match model {
        Some(model) if model.row_count() == document.slides.len() => {
            for index in 0..document.slides.len() {
                if !window.contains(&index) {
                    if model.row_data(index).is_some_and(|row| !row.key.is_empty()) {
                        model.set_row_data(index, ThumbRows::default());
                    }
                    continue;
                }
                let slide = &document.slides[index];
                let key = fingerprint(document, slide, index);
                let stale = model
                    .row_data(index)
                    .is_none_or(|row| row.key.as_str() != key);
                if stale {
                    model.set_row_data(index, rows_for_index(document, Some(slide), Some(index)));
                }
            }
        }
        _ => {
            app.set_slide_thumbs(ModelRc::new(VecModel::from(
                document
                    .slides
                    .iter()
                    .enumerate()
                    .map(|(index, slide)| {
                        if window.contains(&index) {
                            rows_for_index(document, Some(slide), Some(index))
                        } else {
                            ThumbRows::default()
                        }
                    })
                    .collect::<Vec<_>>(),
            )));
        }
    }
}

#[cfg(test)]
thread_local! {
    /// Thumbnail row sets built on this thread, for tests of how much work an edit does.
    pub(crate) static ROWS_BUILT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Reads and checks a PNG or JPEG file. Nothing in the deck changes on failure.
pub(crate) fn load_asset(path: &Path) -> Result<ImageAsset, String> {
    let name = path.file_name().map_or_else(
        || "Picture".to_string(),
        |name| name.to_string_lossy().into_owned(),
    );
    let file = std::fs::File::open(path)
        .map_err(|error| format!("could not read '{}': {error}", path.display()))?;
    let bytes = ImageAsset::read_bytes(file)?;
    ImageAsset::from_bytes(&name, bytes)
}

fn image_request(state: &GuiState) -> OpenFileRequest {
    OpenFileRequest {
        title: "Insert Image".into(),
        initial_directory: crate::initial_directory(state.save_path.borrow().as_deref()),
        suggested_name: None,
        filters: vec![FileFilter::new("PNG or JPEG image", ["png", "jpg", "jpeg"])
            .expect("static image filter is valid")],
    }
}

/// "Insert Image...": pick a file, add it to the current slide centered and selected.
pub(crate) fn insert_from_picker(app: &PresentApp, state: &GuiState) {
    let path = match state.dialogs.open_file(&image_request(state)) {
        Ok(Some(path)) => path,
        Ok(None) => return crate::set_status(app, "Insert image cancelled"),
        Err(error) => {
            return crate::set_failure_status(app, format!("Image dialog failed: {error}"))
        }
    };
    let asset = match load_asset(&path) {
        Ok(asset) => asset,
        Err(error) => {
            return crate::set_failure_status(app, format!("Could not insert image: {error}"))
        }
    };
    let name = asset.name.clone();
    let inserted = state.session.borrow_mut().insert_picture(asset);
    match inserted {
        Ok(_) => {
            crate::refresh(app, state);
            crate::set_status(app, format!("Inserted {name}"));
        }
        Err(error) => crate::set_failure_status(app, format!("Could not insert image: {error}")),
    }
}

#[cfg(test)]
mod parts_revision_tests {
    use super::*;

    #[test]
    fn unchanged_slide_skips_object_parts_rebuild_and_locked_triggers_rebuild() {
        loom_test_support::capture::set_platform();
        let app = PresentApp::new().expect("create PresentApp");
        let mut doc = PresentationDocument::new("test", "Test");
        PARTS_BUILT.with(|c| c.set(0));
        sync(&app, &doc);
        assert_eq!(PARTS_BUILT.with(|c| c.get()), 1);
        sync(&app, &doc);
        assert_eq!(PARTS_BUILT.with(|c| c.get()), 1);
        if let Some(slide) = doc.active_slide_mut() {
            if let Some(el) = slide.elements.first_mut() {
                el.locked = true;
            }
        }
        sync(&app, &doc);
        assert_eq!(PARTS_BUILT.with(|c| c.get()), 2);
    }
}

#[cfg(test)]
mod thumbnail_window_tests {
    use super::thumbnail_window;

    #[test]
    fn a_collapsed_groups_hidden_children_get_no_thumbnail() {
        // Slides 0..6 where 1 and 2 are hidden children of collapsed slide 0.
        let shown = [0, 3, 4, 5];
        assert_eq!(thumbnail_window(0, 4, 6, &shown), vec![0, 3]);
    }

    #[test]
    fn a_window_past_the_end_is_cut_to_the_deck() {
        assert_eq!(thumbnail_window(4, 10, 6, &[4, 5]), vec![4, 5]);
    }

    #[test]
    fn an_empty_window_has_no_thumbnails() {
        assert!(thumbnail_window(0, 0, 6, &[0, 1, 2]).is_empty());
        assert!(thumbnail_window(9, 3, 6, &[0, 1, 2]).is_empty());
    }
}

#[cfg(test)]
mod sorter_thumbnail_tests {
    use super::*;

    #[test]
    fn the_slide_sorter_fills_only_the_rows_it_reports_including_collapsed_children() {
        loom_test_support::capture::set_platform();
        let app = PresentApp::new().expect("create PresentApp");
        let mut doc = PresentationDocument::new("test", "Test");
        while doc.slides.len() < 4 {
            doc.add_slide("Slide", "content");
        }
        // Slide 0 is a collapsed group; slides 1 and 2 are its hidden children.
        doc.slides[0].section_collapsed = true;
        doc.slides[1].indent_level = 1;
        doc.slides[2].indent_level = 1;
        // The strip draws slides 0 and 3 from the window 0..4.
        app.set_strip_first(0);
        app.set_strip_count(4);
        app.set_strip_slides(ModelRc::new(VecModel::from(vec![0, 3])));
        app.global::<crate::ElementInk>()
            .set_slide_sorter_open(true);
        // The sorter draws rows 1 and 2: the collapsed children the strip skips.
        set_sorter_window(1, 2);

        sync_thumbnails(&app, &doc);

        let thumbs = app.get_slide_thumbs();
        for index in [1, 2] {
            let row = thumbs.row_data(index).expect("a row per slide");
            assert!(
                !row.key.is_empty(),
                "slide {} has no thumbnail in the Slide Sorter's window",
                index + 1
            );
        }
        for index in [0, 3] {
            let row = thumbs.row_data(index).expect("a row per slide");
            assert!(
                row.key.is_empty(),
                "slide {} was decoded although the Slide Sorter does not draw it",
                index + 1
            );
        }
    }
}
