//! Non-destructive filter stack entries (`LayerKind::Filter`): parameters,
//! composite-time evaluation reusing the baked-filter kernels, and the
//! undoable session operations that create and edit them.
//!
//! This mirrors the adjustment-layer design in `lib.rs`/`compositing.rs`:
//! a filter layer carries no pixels, sits in the layer stack, and is
//! evaluated over the cumulative composite below it at composite time.
//! Its `opacity` is the entry strength (interpolating original to filtered
//! per pixel, exactly as `apply_adjustment` does) and its `blend_mode`
//! blends the filtered colour against the original before that
//! interpolation when it is not `Normal`. Filters bake only on
//! export/flatten.

use crate::compositing::blend_channel;
use crate::{
    AffineTransform2D, BlendMode, FilmGrainConfig, Layer, LayerKind, PhotoSession, RgbaImage,
    VignetteConfig,
};
use serde::{Deserialize, Serialize};

/// Which kernel a [`FilterSpec`] evaluates at composite time.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum FilterKind {
    GaussianBlur,
    Sharpen,
    Vignette,
    /// Seeded film-grain/noise, reusing the `apply_film_grain` kernel.
    Noise,
}

/// Per-filter parameters stored on a `LayerKind::Filter` layer.
///
/// One struct with a discriminant, mirroring how adjustment entries store
/// `adjustment_type` + `adjustment_value` on the layer: fields a given kind
/// does not use keep their defaults and are ignored by its kernel.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct FilterSpec {
    pub kind: FilterKind,
    /// Blur/sharpen radius in pixels.
    pub radius: u32,
    /// Sharpen amount, vignette strength (0..=1, positive darkens), or
    /// noise amount (0..=1). Unused for Gaussian blur.
    pub strength: f32,
    /// Noise seed; deterministic per pixel position.
    pub seed: u64,
    /// Whether noise is per-channel (colour) or monochrome.
    pub colored: bool,
    /// Vignette midpoint in [0, 1].
    pub midpoint: f32,
    /// Vignette feather in [0, 1].
    pub feather: f32,
}

impl Default for FilterSpec {
    fn default() -> Self {
        Self::gaussian_blur(0)
    }
}

impl FilterSpec {
    pub fn gaussian_blur(radius: u32) -> Self {
        Self {
            kind: FilterKind::GaussianBlur,
            radius,
            strength: 0.0,
            seed: 42,
            colored: false,
            midpoint: 0.45,
            feather: 0.45,
        }
    }

    pub fn sharpen(amount: f32) -> Self {
        Self {
            kind: FilterKind::Sharpen,
            radius: 1,
            strength: amount,
            ..Self::gaussian_blur(1)
        }
    }

    pub fn vignette(strength: f32) -> Self {
        Self {
            kind: FilterKind::Vignette,
            radius: 0,
            strength,
            ..Self::gaussian_blur(0)
        }
    }

    pub fn noise(amount: f32, colored: bool, seed: u64) -> Self {
        Self {
            kind: FilterKind::Noise,
            strength: amount,
            colored,
            seed,
            ..Self::gaussian_blur(0)
        }
    }

    /// Short display name for a stack entry of this kind.
    pub const fn label(&self) -> &'static str {
        match self.kind {
            FilterKind::GaussianBlur => "Gaussian Blur",
            FilterKind::Sharpen => "Sharpen",
            FilterKind::Vignette => "Vignette",
            FilterKind::Noise => "Noise",
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.radius > 64 {
            return Err("filter radius must be at most 64".into());
        }
        for (name, value) in [
            ("strength", self.strength),
            ("midpoint", self.midpoint),
            ("feather", self.feather),
        ] {
            if !value.is_finite() {
                return Err(format!("filter {name} must be finite"));
            }
        }
        match self.kind {
            FilterKind::Sharpen if !(0.0..=10.0).contains(&self.strength) => {
                Err("sharpen strength must be in [0,10]".into())
            }
            FilterKind::Vignette => {
                if !(0.0..=1.0).contains(&self.strength) {
                    return Err("vignette strength must be in [0,1]".into());
                }
                if !(0.0..=1.0).contains(&self.midpoint) || !(0.0..=1.0).contains(&self.feather) {
                    return Err("vignette midpoint and feather must be in [0,1]".into());
                }
                Ok(())
            }
            FilterKind::Noise if !(0.0..=1.0).contains(&self.strength) => {
                Err("noise amount must be in [0,1]".into())
            }
            _ => Ok(()),
        }
    }

    /// Evaluates this filter's kernel over a copy of `image`, leaving the
    /// source untouched. The same kernels the destructive effects used.
    pub fn evaluate(&self, image: &RgbaImage) -> Result<RgbaImage, String> {
        match self.kind {
            FilterKind::GaussianBlur => Ok(crate::gaussian_blur_premultiplied(image, self.radius)),
            FilterKind::Sharpen => {
                if self.strength <= 0.0 {
                    Ok(image.clone())
                } else {
                    image.unsharp_mask(
                        self.radius.max(1),
                        (self.radius as f32).max(1.0),
                        self.strength,
                        0,
                    )
                }
            }
            FilterKind::Vignette => {
                let mut out = image.clone();
                out.apply_vignette(&VignetteConfig {
                    amount: -self.strength.clamp(0.0, 1.0),
                    midpoint: self.midpoint,
                    feather: self.feather,
                    roundness: 1.0,
                });
                Ok(out)
            }
            FilterKind::Noise => image.apply_film_grain(&FilmGrainConfig {
                amount: self.strength.clamp(0.0, 1.0),
                is_colored: self.colored,
                seed: self.seed,
            }),
        }
    }
}

/// Applies one filter stack entry to the cumulative composite, in place.
///
/// Mirrors `apply_adjustment`: `opacity` (times any mask alpha) is the
/// interpolation strength from the original pixel to the filtered pixel.
/// A non-`Normal` blend mode first blends the filtered colour against the
/// original via `blend_channel`. Alpha interpolates towards the filtered
/// alpha, so a blur softens the composite edge instead of leaving a halo.
pub(crate) fn apply_filter(
    image: &mut RgbaImage,
    spec: &FilterSpec,
    opacity: f32,
    blend_mode: &BlendMode,
    mask: Option<&Vec<u8>>,
) -> Result<(), String> {
    let opacity = opacity.clamp(0.0, 1.0);
    if opacity <= 0.0 {
        return Ok(());
    }
    let filtered = spec.evaluate(image)?;
    for (index, (dst, src)) in image
        .pixels
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip(filtered.pixels.as_chunks::<4>().0.iter())
        .enumerate()
    {
        let mask_alpha = mask
            .and_then(|m| m.get(index).copied())
            .map(|v| v as f32 / 255.0)
            .unwrap_or(1.0);
        let strength = opacity * mask_alpha;
        if strength <= 0.0 {
            continue;
        }
        let original = [dst[0] as f32, dst[1] as f32, dst[2] as f32, dst[3] as f32];
        for channel in 0..3 {
            let blended = blend_channel(
                src[channel] as f32 / 255.0,
                original[channel] / 255.0,
                blend_mode,
            ) * 255.0;
            dst[channel] = (original[channel] + (blended - original[channel]) * strength)
                .round()
                .clamp(0.0, 255.0) as u8;
        }
        dst[3] = (original[3] + (src[3] as f32 - original[3]) * strength)
            .round()
            .clamp(0.0, 255.0) as u8;
    }
    Ok(())
}

impl Layer {
    pub fn new_filter(id: impl Into<String>, name: impl Into<String>, spec: FilterSpec) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            kind: LayerKind::Filter,
            visible: true,
            opacity: 1.0,
            blend_mode: BlendMode::Normal,
            adjustment_type: None,
            adjustment_value: 0.0,
            transform: AffineTransform2D::identity(),
            crop: None,
            source_digest: None,
            locked: false,
            text_spec: None,
            vector_spec: None,
            filter_spec: Some(spec),
        }
    }

    pub(crate) fn validate_filter_spec(&self) -> Result<(), String> {
        match (&self.kind, &self.filter_spec) {
            (LayerKind::Filter, Some(spec)) => spec
                .validate()
                .map_err(|e| format!("filter layer '{}': {e}", self.id)),
            (LayerKind::Filter, None) => Err(format!(
                "filter layer '{}' must declare a filter spec",
                self.id
            )),
            (_, Some(_)) => Err(format!(
                "non-filter layer '{}' must not carry a filter spec",
                self.id
            )),
            _ => Ok(()),
        }
    }

    /// Digest fragment for `metadata_digest`; empty when no spec is carried,
    /// so metadata digests of filter-free documents are unchanged.
    pub(crate) fn filter_digest_fragment(&self) -> String {
        match &self.filter_spec {
            Some(spec) => format!("filter:{spec:?}\n"),
            None => String::new(),
        }
    }
}

impl PhotoSession {
    /// Adds a filter stack entry on top of the stack and records history,
    /// mirroring `add_adjustment`.
    pub fn add_filter(&mut self, id: impl Into<String>, name: impl Into<String>, spec: FilterSpec) {
        self.checkpoint();
        self.canvas
            .document
            .add_layer(Layer::new_filter(id, name, spec));
    }

    /// Replaces a filter entry's parameters; checkpoints first so the edit
    /// is undoable. No checkpoint (and `Ok(false)`) when unchanged.
    pub fn set_filter_spec(&mut self, index: usize, spec: FilterSpec) -> Result<bool, String> {
        let changed = {
            let layer = self
                .canvas
                .document
                .layers
                .get(index)
                .ok_or_else(|| format!("unknown layer index {index}"))?;
            if layer.kind != LayerKind::Filter {
                return Err(format!("layer {index} is not a filter layer"));
            }
            spec.validate()?;
            layer.filter_spec != Some(spec)
        };
        if !changed {
            return Ok(false);
        }
        self.checkpoint();
        self.canvas.document.layers[index].filter_spec = Some(spec);
        Ok(true)
    }

    /// Toggles a filter entry's visibility; checkpoints first so the toggle
    /// is undoable. No checkpoint (and `Ok(false)`) when unchanged.
    pub fn set_filter_visible(&mut self, index: usize, visible: bool) -> Result<bool, String> {
        let changed = {
            let layer = self
                .canvas
                .document
                .layers
                .get(index)
                .ok_or_else(|| format!("unknown layer index {index}"))?;
            if layer.kind != LayerKind::Filter {
                return Err(format!("layer {index} is not a filter layer"));
            }
            layer.visible != visible
        };
        if !changed {
            return Ok(false);
        }
        self.checkpoint();
        self.canvas.document.layers[index].visible = visible;
        Ok(true)
    }
}

/// Generates a 1D normalized Gaussian kernel of length `2 * radius + 1`.
/// Moved from `lib.rs` with the filter stack so the legacy-capped root
/// module does not grow; re-exported there unchanged.
pub fn generate_gaussian_kernel(radius: u32, sigma: f32) -> Vec<f32> {
    if radius == 0 {
        return vec![1.0];
    }
    let s = if sigma > 0.0 {
        sigma
    } else {
        radius as f32 / 2.0
    };
    let size = (radius * 2 + 1) as usize;
    let mut kernel = Vec::with_capacity(size);
    let mut sum = 0.0_f32;

    for i in -(radius as i32)..=(radius as i32) {
        let x = i as f32;
        let weight = (-x * x / (2.0 * s * s)).exp();
        kernel.push(weight);
        sum += weight;
    }

    if sum > 0.0 {
        for w in &mut kernel {
            *w /= sum;
        }
    }
    kernel
}

/// Generates a radial gradient image from center_x, center_y outward to radius.
/// Moved from `lib.rs` with the filter kernels; re-exported there unchanged.
pub fn generate_radial_gradient(
    width: u32,
    height: u32,
    center_x: f32,
    center_y: f32,
    radius: f32,
    inner_color: [u8; 4],
    outer_color: [u8; 4],
) -> Result<RgbaImage, String> {
    let mut img = RgbaImage::transparent(width, height)?;
    let rad = radius.max(1.0);

    for y in 0..height {
        for x in 0..width {
            let dx = x as f32 - center_x;
            let dy = y as f32 - center_y;
            let dist = (dx * dx + dy * dy).sqrt();
            let t = (dist / rad).clamp(0.0, 1.0);

            let r = (inner_color[0] as f32 * (1.0 - t) + outer_color[0] as f32 * t).round() as u8;
            let g = (inner_color[1] as f32 * (1.0 - t) + outer_color[1] as f32 * t).round() as u8;
            let b = (inner_color[2] as f32 * (1.0 - t) + outer_color[2] as f32 * t).round() as u8;
            let a = (inner_color[3] as f32 * (1.0 - t) + outer_color[3] as f32 * t).round() as u8;

            img.set_pixel(x, y, [r, g, b, a]);
        }
    }

    Ok(img)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        load_photo, load_photo_canvas, save_photo, save_photo_canvas, PhotoCanvas, PhotoDocument,
    };

    fn impulse_image() -> RgbaImage {
        let mut image = RgbaImage::solid(9, 9, [0, 0, 0, 255]).unwrap();
        image.set_pixel(4, 4, [255, 255, 255, 255]);
        image
    }

    fn canvas_with(image: &RgbaImage, filters: Vec<(String, FilterSpec)>) -> PhotoCanvas {
        let mut doc = PhotoDocument::new("filter-test", "Filter Test", 9, 9);
        for (id, spec) in filters {
            let name = spec.label().to_string();
            doc.add_layer(Layer::new_filter(id, name, spec));
        }
        let mut canvas = PhotoCanvas::new(doc).unwrap();
        canvas.set_layer_image("layer-bg", image.clone()).unwrap();
        canvas
    }

    #[test]
    fn filter_stack_entries_round_trip_as_re_editable_parameters() {
        let mut doc = PhotoDocument::new("photo-filter-stack", "Filter Stack", 9, 9);
        let mut blur =
            Layer::new_filter("flt-blur", "Gaussian Blur 1", FilterSpec::gaussian_blur(2));
        blur.opacity = 0.8;
        doc.add_layer(blur);
        let mut hidden = Layer::new_filter("flt-vignette", "Vignette 1", FilterSpec::vignette(0.5));
        hidden.visible = false;
        hidden.opacity = 0.6;
        hidden.blend_mode = BlendMode::Screen;
        doc.add_layer(hidden);
        doc.add_layer(Layer::new_filter(
            "flt-noise",
            "Noise 1",
            FilterSpec::noise(0.3, true, 7),
        ));

        let mut loaded = load_photo(&save_photo(&doc).unwrap()).expect("load filter stack");
        assert_eq!(loaded.len(), 4);
        let kinds: Vec<LayerKind> = loaded.layers.iter().map(|l| l.kind.clone()).collect();
        assert_eq!(
            kinds,
            vec![
                LayerKind::Pixel,
                LayerKind::Filter,
                LayerKind::Filter,
                LayerKind::Filter
            ]
        );
        let blur = &loaded.layers[1];
        assert_eq!(blur.filter_spec, Some(FilterSpec::gaussian_blur(2)));
        assert_eq!(blur.opacity, 0.8);
        let vignette = &loaded.layers[2];
        assert_eq!(vignette.filter_spec, Some(FilterSpec::vignette(0.5)));
        assert!(!vignette.visible);
        assert_eq!(vignette.opacity, 0.6);
        assert_eq!(vignette.blend_mode, BlendMode::Screen);
        assert_eq!(
            loaded.layers[3].filter_spec,
            Some(FilterSpec::noise(0.3, true, 7))
        );

        // Editing a reloaded entry changes the composite, not the base pixels.
        let mut canvas = PhotoCanvas::new(loaded.clone()).unwrap();
        canvas.set_layer_image("layer-bg", impulse_image()).unwrap();
        let base_pixels = canvas.layer_image("layer-bg").unwrap().pixels.clone();
        let before = canvas.composite().unwrap().pixel(4, 4).unwrap();
        loaded.layers[1].filter_spec = Some(FilterSpec::gaussian_blur(0));
        canvas.document = loaded;
        let after = canvas.composite().unwrap().pixel(4, 4).unwrap();
        assert_ne!(
            before, after,
            "re-editing a reloaded entry must recomposite"
        );
        assert_eq!(
            canvas.layer_image("layer-bg").unwrap().pixels,
            base_pixels,
            "editing must not bake into the base layer"
        );
    }

    #[test]
    fn filter_stack_canvas_package_round_trip_preserves_composite() {
        let mut doc = PhotoDocument::new("canvas-filter", "Canvas Filter", 9, 9);
        doc.add_layer(Layer::new_filter(
            "flt-vignette",
            "Vignette 1",
            FilterSpec::vignette(0.6),
        ));
        let mut canvas = PhotoCanvas::new(doc).unwrap();
        canvas.set_layer_image("layer-bg", impulse_image()).unwrap();
        let mask: Vec<u8> = (0..81).map(|i| (i % 2) as u8 * 255).collect();
        canvas.set_layer_mask("flt-vignette", mask.clone()).unwrap();

        let loaded = load_photo_canvas(&save_photo_canvas(&canvas).unwrap()).unwrap();
        assert_eq!(
            loaded.document.layers[1].filter_spec,
            Some(FilterSpec::vignette(0.6))
        );
        assert_eq!(loaded.layer_mask("flt-vignette"), Some(&mask[..]));
        assert_eq!(loaded.composite().unwrap(), canvas.composite().unwrap());
    }

    #[test]
    fn reordering_filters_changes_the_composite() {
        // Blur-then-noise keeps the grain crisp; noise-then-blur smooths it.
        // The centre pixel therefore differs deterministically between
        // stack orders (seeded noise, fixed kernels).
        let centre = |noise_first: bool| {
            let order = if noise_first {
                vec![
                    ("flt-noise".to_string(), FilterSpec::noise(0.8, false, 42)),
                    ("flt-blur".to_string(), FilterSpec::gaussian_blur(2)),
                ]
            } else {
                vec![
                    ("flt-blur".to_string(), FilterSpec::gaussian_blur(2)),
                    ("flt-noise".to_string(), FilterSpec::noise(0.8, false, 42)),
                ]
            };
            canvas_with(&impulse_image(), order)
                .composite()
                .unwrap()
                .pixel(4, 4)
                .unwrap()
        };
        let noise_first = centre(true);
        let blur_first = centre(false);
        assert_ne!(
            noise_first, blur_first,
            "stack order must change the centre pixel: noise-first {noise_first:?} vs blur-first {blur_first:?}"
        );
    }

    #[test]
    fn toggling_and_editing_filters_recomposite_without_mutating_base() {
        let canvas = canvas_with(&impulse_image(), vec![]);
        let base_pixels = canvas.layer_image("layer-bg").unwrap().pixels.clone();
        let base = canvas.composite().unwrap();
        let mut session = PhotoSession::new(canvas);

        session.add_filter("flt-blur", "Gaussian Blur 1", FilterSpec::gaussian_blur(2));
        let filtered = session.canvas.composite().unwrap();
        assert!(
            filtered.pixel(4, 4).unwrap()[0] < 255,
            "blur softens centre"
        );
        assert_ne!(filtered, base);

        assert!(session.set_filter_visible(1, false).unwrap());
        assert_eq!(
            session.canvas.composite().unwrap(),
            base,
            "hidden filter is a no-op"
        );
        assert!(session.set_filter_visible(1, true).unwrap());
        assert_eq!(session.canvas.composite().unwrap(), filtered);

        assert!(session
            .set_filter_spec(1, FilterSpec::gaussian_blur(0))
            .unwrap());
        assert_eq!(
            session.canvas.composite().unwrap(),
            base,
            "radius 0 edit recomposites to the base"
        );
        assert!(
            !session
                .set_filter_spec(1, FilterSpec::gaussian_blur(0))
                .unwrap(),
            "unchanged edit is a no-op"
        );
        assert_eq!(
            session.canvas.layer_image("layer-bg").unwrap().pixels,
            base_pixels,
            "base pixels are never baked by filter edits"
        );
    }

    #[test]
    fn filter_stack_add_edit_reorder_toggle_are_undoable() {
        let mut session = PhotoSession::new(canvas_with(&impulse_image(), vec![]));
        session.add_filter("flt-blur", "Gaussian Blur 1", FilterSpec::gaussian_blur(2));
        assert_eq!(session.canvas.document.len(), 2);

        assert!(session.undo(), "undo removes the filter entry");
        assert_eq!(session.canvas.document.len(), 1);
        assert!(session.redo(), "redo restores the filter entry");
        assert_eq!(
            session.canvas.document.layers[1].filter_spec,
            Some(FilterSpec::gaussian_blur(2))
        );

        assert!(session
            .set_filter_spec(1, FilterSpec::gaussian_blur(5))
            .unwrap());
        assert!(session.undo());
        assert_eq!(
            session.canvas.document.layers[1].filter_spec,
            Some(FilterSpec::gaussian_blur(2)),
            "undo restores the prior parameters"
        );
        assert!(session.redo());
        assert_eq!(
            session.canvas.document.layers[1].filter_spec,
            Some(FilterSpec::gaussian_blur(5))
        );
        assert!(session.undo());

        assert!(session.move_layer(1, 0), "reorder checkpoints");
        assert_eq!(session.canvas.document.layers[0].id, "flt-blur");
        assert!(session.undo(), "undo restores stack order");
        assert_eq!(session.canvas.document.layers[1].id, "flt-blur");

        assert!(session.set_filter_visible(1, false).unwrap());
        assert!(!session.canvas.document.layers[1].visible);
        assert!(session.undo(), "undo restores visibility");
        assert!(session.canvas.document.layers[1].visible);
        assert!(session.redo(), "redo re-hides the entry");
        assert!(!session.canvas.document.layers[1].visible);
    }

    #[test]
    fn every_filter_kind_evaluates_at_composite_time_without_baking() {
        // Gaussian blur spreads the impulse into its neighbours.
        let impulse = impulse_image();
        let blurred = canvas_with(&impulse, vec![("f".into(), FilterSpec::gaussian_blur(2))])
            .composite()
            .unwrap();
        assert!(blurred.pixel(4, 4).unwrap()[0] < 255, "centre softens");
        assert!(blurred.pixel(5, 4).unwrap()[0] > 0, "energy spreads");

        // Sharpen overshoots a 100/200 step edge.
        let mut step = RgbaImage::solid(9, 9, [100, 100, 100, 255]).unwrap();
        for y in 0..9 {
            for x in 5..9 {
                step.set_pixel(x, y, [200, 200, 200, 255]);
            }
        }
        let sharpened = canvas_with(&step, vec![("f".into(), FilterSpec::sharpen(1.5))])
            .composite()
            .unwrap();
        assert_ne!(
            sharpened.pixel(5, 4).unwrap(),
            step.pixel(5, 4).unwrap(),
            "sharpen changes the edge pixel"
        );

        // Vignette darkens corners only.
        let solid = RgbaImage::solid(9, 9, [200, 200, 200, 255]).unwrap();
        let vignetted = canvas_with(&solid, vec![("f".into(), FilterSpec::vignette(0.8))])
            .composite()
            .unwrap();
        assert!(vignetted.pixel(0, 0).unwrap()[0] < 200, "corner darkens");
        assert_eq!(
            vignetted.pixel(4, 4).unwrap(),
            [200, 200, 200, 255],
            "centre untouched"
        );

        // Noise perturbs the solid field deterministically.
        let base = canvas_with(&solid, vec![]).composite().unwrap();
        let noisy = canvas_with(
            &solid,
            vec![("f".into(), FilterSpec::noise(0.8, false, 42))],
        )
        .composite()
        .unwrap();
        assert_ne!(noisy.pixels, base.pixels, "noise changes pixels");
        let noisy_again = canvas_with(
            &solid,
            vec![("f".into(), FilterSpec::noise(0.8, false, 42))],
        )
        .composite()
        .unwrap();
        assert_eq!(noisy.pixels, noisy_again.pixels, "same seed, same grain");
    }

    #[test]
    fn filter_layer_validation_rejects_missing_or_mismatched_spec() {
        let mut doc = PhotoDocument::new("bad-filter", "Bad Filter", 9, 9);
        doc.add_layer(Layer::new_filter(
            "flt",
            "Gaussian Blur 1",
            FilterSpec::gaussian_blur(2),
        ));
        doc.layers[1].filter_spec = None;
        assert!(
            doc.validate().is_err(),
            "filter layer without spec is malformed"
        );

        let mut doc = PhotoDocument::new("bad-filter-2", "Bad Filter 2", 9, 9);
        doc.layers[0].filter_spec = Some(FilterSpec::gaussian_blur(2));
        assert!(
            doc.validate().is_err(),
            "pixel layer carrying a spec is malformed"
        );
    }
}
