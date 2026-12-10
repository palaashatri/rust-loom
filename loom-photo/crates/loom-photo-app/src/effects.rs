//! Nondestructive/undoable creative filters, tone curve, levels, 3-way grading, and geometry transforms.

use loom_photo_core::{
    apply_levels, rotate_image_arbitrary, ChromaticAberrationConfig, FilterKind, FilterSpec,
    LayerKind, LensDistortionConfig, LevelsConfig, LiftGammaGain, PhotoSession, RgbaImage,
    SplitToningConfig, ToneCurveLUT,
};

fn mutate_active_pixel_layer<F>(session: &mut PhotoSession, op: F) -> Result<(), String>
where
    F: FnOnce(&RgbaImage) -> Result<RgbaImage, String>,
{
    let active = session
        .canvas
        .document
        .active_layer()
        .ok_or_else(|| "no active layer".to_string())?;
    if active.locked {
        return Err("Active layer is locked".into());
    }
    if active.kind != LayerKind::Pixel {
        return Err("select a pixel layer first".into());
    }
    let layer_id = active.id.clone();
    let current = session
        .canvas
        .layer_image(&layer_id)
        .ok_or_else(|| "active pixel layer has no raster payload".to_string())?
        .clone();
    let next = op(&current)?;
    session.checkpoint();
    session.canvas.set_layer_image(&layer_id, next)?;
    Ok(())
}

pub(crate) fn apply_auto_enhance(session: &mut PhotoSession) -> Result<(), String> {
    // Runs the loom-vision-core classical AutoEnhanceProvider (percentile
    // black/white stretch + mild contrast/saturation) via the photo-core
    // vision glue. This is the existing Auto Enhance UI entry (Adjust
    // panel button and Image menu); undo comes from
    // mutate_active_pixel_layer's checkpoint, as for the other filters.
    // It is a classical reference algorithm, not an ML model.
    mutate_active_pixel_layer(session, |img| {
        loom_photo_core::vision_ops::auto_enhance(img)
    })
}

pub(crate) fn apply_auto_levels(session: &mut PhotoSession) -> Result<(), String> {
    mutate_active_pixel_layer(session, |img| img.auto_contrast(0.005))
}

pub(crate) fn apply_tone_curve_filter(
    session: &mut PhotoSession,
    strength_pct: f32,
) -> Result<(), String> {
    let lut = ToneCurveLUT::s_curve((strength_pct / 100.0).clamp(0.0, 2.0));
    mutate_active_pixel_layer(session, |img| {
        let mut out = img.clone();
        out.apply_tone_curve(&lut);
        Ok(out)
    })
}

pub(crate) fn apply_invert_curve_filter(session: &mut PhotoSession) -> Result<(), String> {
    let lut = ToneCurveLUT::inverted();
    mutate_active_pixel_layer(session, |img| {
        let mut out = img.clone();
        out.apply_tone_curve(&lut);
        Ok(out)
    })
}

pub(crate) fn apply_levels_filter(
    session: &mut PhotoSession,
    in_black: f32,
    gamma_pct: f32,
    in_white: f32,
) -> Result<(), String> {
    let black = in_black.clamp(0.0, 240.0);
    let white = in_white.clamp(black + 1.0, 255.0);
    let cfg = LevelsConfig {
        in_black: black,
        in_white: white,
        gamma: (gamma_pct / 100.0).clamp(0.2, 3.0),
        out_black: 0.0,
        out_white: 255.0,
    };
    mutate_active_pixel_layer(session, |img| apply_levels(img, &cfg))
}

pub(crate) fn apply_color_grade_filter(
    session: &mut PhotoSession,
    lift_pct: f32,
    gamma_pct: f32,
    gain_pct: f32,
) -> Result<(), String> {
    let l = (lift_pct / 100.0).clamp(-0.5, 0.5);
    let g = (gamma_pct / 100.0).clamp(0.5, 1.8);
    let gn = (gain_pct / 100.0).clamp(0.5, 1.8);
    let lgg = LiftGammaGain {
        lift: (l, l, l),
        gamma: (g, g, g),
        gain: (gn, gn, gn),
    };
    mutate_active_pixel_layer(session, |img| {
        let mut out = img.clone();
        out.apply_lift_gamma_gain(&lgg);
        Ok(out)
    })
}

pub(crate) fn apply_grade_preset(session: &mut PhotoSession, preset: &str) -> Result<(), String> {
    let lgg = if preset == "warm" {
        LiftGammaGain {
            lift: (0.02, 0.0, -0.02),
            gamma: (1.04, 1.0, 0.94),
            gain: (1.06, 1.01, 0.92),
        }
    } else {
        LiftGammaGain {
            lift: (-0.02, 0.0, 0.03),
            gamma: (0.95, 1.0, 1.06),
            gain: (0.94, 1.0, 1.08),
        }
    };
    mutate_active_pixel_layer(session, |img| {
        let mut out = img.clone();
        out.apply_lift_gamma_gain(&lgg);
        Ok(out)
    })
}

/// Creates a Gaussian Blur filter stack entry above the active layer
/// instead of baking the blur into its pixels (see
/// `layer_ops::add_typed_filter`); the kernels are unchanged.
pub(crate) fn apply_gaussian_blur_filter(
    session: &mut PhotoSession,
    radius: u32,
) -> Result<(), String> {
    let r = radius.clamp(1, 24);
    crate::layer_ops::add_typed_filter(session, FilterSpec::gaussian_blur(r), "Gaussian Blur");
    Ok(())
}

pub(crate) fn apply_sharpen_filter(session: &mut PhotoSession, amount: f32) -> Result<(), String> {
    if amount <= 0.001 {
        return Ok(());
    }
    let amt = amount.clamp(0.01, 3.0);
    crate::layer_ops::add_typed_filter(session, FilterSpec::sharpen(amt), "Sharpen");
    Ok(())
}

pub(crate) fn apply_high_pass_filter(
    session: &mut PhotoSession,
    radius: u32,
) -> Result<(), String> {
    let r = radius.clamp(1, 8);
    mutate_active_pixel_layer(session, |img| {
        img.high_pass_filter(r, (r as f32 * 0.6).max(0.5))
    })
}

pub(crate) fn apply_vignette_filter(
    session: &mut PhotoSession,
    strength: f32,
) -> Result<(), String> {
    crate::layer_ops::add_typed_filter(
        session,
        FilterSpec::vignette(strength.clamp(0.0, 1.0)),
        "Vignette",
    );
    Ok(())
}

pub(crate) fn apply_film_grain_filter(
    session: &mut PhotoSession,
    amount: f32,
    is_colored: bool,
) -> Result<(), String> {
    crate::layer_ops::add_typed_filter(
        session,
        FilterSpec::noise(amount.clamp(0.0, 1.0), is_colored, 42),
        "Film Grain",
    );
    Ok(())
}

/// Panel model for stack filters: the effects sliders live-edit the
/// selected filter entry (this module's `edit_active_filter_*`), while the
/// Apply buttons only create a new entry and stay gated to a pixel layer
/// being active. One coherent model, no Apply-as-update ambiguity.
///
/// The `checkpoint` flag mirrors the adjustment sliders: the caller passes
/// `should_checkpoint_slider`'s verdict, so a whole slider drag (or one
/// keyboard step) is a single undo entry. The checkpointing tick goes
/// through the core `set_filter_spec`; later ticks in the same drag mutate
/// the entry directly after validation. Fields a control does not own are
/// preserved from the stored spec (e.g. the noise seed when only the grain
/// amount changes, or the sharpen radius when only its amount changes).
fn edit_active_filter<F>(
    session: &mut PhotoSession,
    expected: FilterKind,
    checkpoint: bool,
    transform: F,
) -> Result<bool, String>
where
    F: FnOnce(&FilterSpec) -> FilterSpec,
{
    let Some(active) = session.canvas.document.active_layer() else {
        return Ok(false);
    };
    if active.locked || active.kind != LayerKind::Filter {
        return Ok(false);
    }
    let Some(current) = active.filter_spec else {
        return Ok(false);
    };
    if current.kind != expected {
        return Ok(false);
    }
    let next = transform(&current);
    next.validate()?;
    if next == current {
        return Ok(false);
    }
    if checkpoint {
        let index = session.canvas.document.active_layer_index;
        session.set_filter_spec(index, next)?;
    } else {
        let index = session.canvas.document.active_layer_index;
        session.canvas.document.layers[index].filter_spec = Some(next);
    }
    Ok(true)
}

pub(crate) fn edit_active_filter_blur(
    session: &mut PhotoSession,
    radius: u32,
    checkpoint: bool,
) -> Result<bool, String> {
    let radius = radius.min(24);
    edit_active_filter(session, FilterKind::GaussianBlur, checkpoint, |current| {
        FilterSpec { radius, ..*current }
    })
}

pub(crate) fn edit_active_filter_sharpen(
    session: &mut PhotoSession,
    amount: f32,
    checkpoint: bool,
) -> Result<bool, String> {
    let amount = amount.clamp(0.0, 3.0);
    edit_active_filter(session, FilterKind::Sharpen, checkpoint, |current| {
        FilterSpec {
            strength: amount,
            ..*current
        }
    })
}

pub(crate) fn edit_active_filter_sharpen_radius(
    session: &mut PhotoSession,
    radius: u32,
    checkpoint: bool,
) -> Result<bool, String> {
    // FilterSpec::validate caps radius at 64; the panel slider's minimum is
    // 1 because the sharpen kernel treats 0 as 1 anyway.
    let radius = radius.clamp(1, 64);
    edit_active_filter(session, FilterKind::Sharpen, checkpoint, |current| {
        FilterSpec { radius, ..*current }
    })
}

pub(crate) fn edit_active_filter_noise_seed(
    session: &mut PhotoSession,
    seed: u64,
    checkpoint: bool,
) -> Result<bool, String> {
    edit_active_filter(session, FilterKind::Noise, checkpoint, |current| {
        FilterSpec { seed, ..*current }
    })
}

pub(crate) fn edit_active_filter_vignette(
    session: &mut PhotoSession,
    strength: f32,
    midpoint: f32,
    feather: f32,
    checkpoint: bool,
) -> Result<bool, String> {
    let (strength, midpoint, feather) = (
        strength.clamp(0.0, 1.0),
        midpoint.clamp(0.0, 1.0),
        feather.clamp(0.0, 1.0),
    );
    edit_active_filter(session, FilterKind::Vignette, checkpoint, |current| {
        FilterSpec {
            strength,
            midpoint,
            feather,
            ..*current
        }
    })
}

pub(crate) fn edit_active_filter_noise(
    session: &mut PhotoSession,
    amount: f32,
    colored: bool,
    checkpoint: bool,
) -> Result<bool, String> {
    let amount = amount.clamp(0.0, 1.0);
    edit_active_filter(session, FilterKind::Noise, checkpoint, |current| {
        FilterSpec {
            strength: amount,
            colored,
            ..*current
        }
    })
}

/// Short parameter readout for a filter layer row, e.g. `Blur · r2`.
pub(crate) fn filter_param_summary(spec: &FilterSpec) -> String {
    let pct = |v: f32| (v.clamp(0.0, 1.0) * 100.0).round() as i32;
    match spec.kind {
        FilterKind::GaussianBlur => format!("Gaussian Blur · r{}", spec.radius),
        FilterKind::Sharpen => format!("Sharpen · {:.2}x", spec.strength),
        FilterKind::Vignette => format!(
            "Vignette · {}% · m{} f{}",
            pct(spec.strength),
            pct(spec.midpoint),
            pct(spec.feather)
        ),
        FilterKind::Noise => format!(
            "Noise · {}% {}",
            pct(spec.strength),
            if spec.colored { "color" } else { "mono" }
        ),
    }
}

/// Layer-row kind label: filter entries carry their live parameters so the
/// stack stays legible without selecting each entry.
pub(crate) fn layer_row_kind_label(layer: &loom_photo_core::Layer) -> String {
    match (&layer.kind, layer.filter_spec) {
        (LayerKind::Filter, Some(spec)) => filter_param_summary(&spec),
        _ => crate::layer_kind_label(layer).to_string(),
    }
}

pub(crate) fn apply_split_toning_filter(
    session: &mut PhotoSession,
    preset: &str,
) -> Result<(), String> {
    let cfg = if preset == "teal-amber" {
        SplitToningConfig {
            shadows_hue_deg: 190.0,
            shadows_saturation: 0.32,
            highlights_hue_deg: 42.0,
            highlights_saturation: 0.36,
            balance: 0.0,
        }
    } else {
        SplitToningConfig {
            shadows_hue_deg: 215.0,
            shadows_saturation: 0.30,
            highlights_hue_deg: 38.0,
            highlights_saturation: 0.35,
            balance: 0.0,
        }
    };
    mutate_active_pixel_layer(session, |img| img.apply_split_toning(&cfg))
}

pub(crate) fn apply_lens_distortion_filter(
    session: &mut PhotoSession,
    k1: f32,
) -> Result<(), String> {
    let cfg = LensDistortionConfig {
        k1: k1.clamp(-0.5, 0.5),
        k2: 0.0,
        scale: 1.0,
    };
    mutate_active_pixel_layer(session, |img| img.apply_lens_distortion(&cfg))
}

pub(crate) fn apply_chromatic_aberration_filter(
    session: &mut PhotoSession,
    shift_px: f32,
) -> Result<(), String> {
    let s = shift_px.clamp(0.0, 8.0);
    let cfg = ChromaticAberrationConfig {
        red_shift: (s, 0.0),
        blue_shift: (-s, 0.0),
        radial_fringe: s * 0.15,
    };
    mutate_active_pixel_layer(session, |img| img.apply_chromatic_aberration(&cfg))
}

pub(crate) fn flip_active_horizontal(session: &mut PhotoSession) -> Result<(), String> {
    mutate_active_pixel_layer(session, |img| img.flip_horizontal())
}

pub(crate) fn flip_active_vertical(session: &mut PhotoSession) -> Result<(), String> {
    mutate_active_pixel_layer(session, |img| img.flip_vertical())
}

pub(crate) fn rotate_arbitrary_filter(
    session: &mut PhotoSession,
    degrees: f32,
) -> Result<(), String> {
    let (layer_id, img, mask_opt) = {
        let active = session
            .canvas
            .document
            .active_layer()
            .ok_or_else(|| "no active layer".to_string())?;
        if active.locked {
            return Err("Active layer is locked".into());
        }
        if active.kind != LayerKind::Pixel {
            return Err("select a pixel layer first".into());
        }
        let id = active.id.clone();
        let img = session
            .canvas
            .layer_image(&id)
            .ok_or_else(|| "active pixel layer has no raster payload".to_string())?
            .clone();
        let mask = session.canvas.layer_mask(&id).map(|m| m.to_vec());
        (id, img, mask)
    };
    let rotated = rotate_image_arbitrary(&img, f64::from(degrees))?;
    let mut fitted = RgbaImage::transparent(img.width, img.height)?;
    let ox = (img.width as i32 - rotated.width as i32) / 2;
    let oy = (img.height as i32 - rotated.height as i32) / 2;
    for y in 0..rotated.height {
        for x in 0..rotated.width {
            let dx = x as i32 + ox;
            let dy = y as i32 + oy;
            if dx >= 0 && dy >= 0 && dx < img.width as i32 && dy < img.height as i32 {
                if let Some(px) = rotated.pixel(x, y) {
                    fitted.set_pixel(dx as u32, dy as u32, px);
                }
            }
        }
    }
    let fitted_mask = if let Some(mask) = mask_opt {
        let mut mask_img = RgbaImage::transparent(img.width, img.height)?;
        for (i, &m) in mask.iter().enumerate() {
            let off = i * 4;
            mask_img.pixels[off..off + 4].copy_from_slice(&[m, m, m, 255]);
        }
        let rot_mask = rotate_image_arbitrary(&mask_img, f64::from(degrees))?;
        let mut out_mask = vec![0u8; img.width as usize * img.height as usize];
        let m_ox = (img.width as i32 - rot_mask.width as i32) / 2;
        let m_oy = (img.height as i32 - rot_mask.height as i32) / 2;
        for y in 0..rot_mask.height {
            for x in 0..rot_mask.width {
                let dx = x as i32 + m_ox;
                let dy = y as i32 + m_oy;
                if dx >= 0 && dy >= 0 && dx < img.width as i32 && dy < img.height as i32 {
                    if let Some(px) = rot_mask.pixel(x, y) {
                        out_mask[dy as usize * img.width as usize + dx as usize] = px[0];
                    }
                }
            }
        }
        Some(out_mask)
    } else {
        None
    };
    session.checkpoint();
    session.canvas.set_layer_image(&layer_id, fitted)?;
    if let Some(m) = fitted_mask {
        session.canvas.set_layer_mask(&layer_id, m)?;
    }
    Ok(())
}

pub(crate) fn rotate_active_90_cw(session: &mut PhotoSession) -> Result<(), String> {
    let active = session
        .canvas
        .document
        .active_layer()
        .ok_or_else(|| "no active layer".to_string())?;
    if active.locked {
        return Err("Active layer is locked".into());
    }
    if active.kind != LayerKind::Pixel {
        return Err("select a pixel layer first".into());
    }
    let old_w = session.canvas.document.width;
    let old_h = session.canvas.document.height;
    let new_w = old_h;
    let new_h = old_w;
    session.checkpoint();
    session.canvas.document.width = new_w;
    session.canvas.document.height = new_h;

    if let Some(sel) = session.canvas.document.selection.as_mut() {
        *sel = loom_photo_core::Rect::new(
            (old_h as f32 - sel.bottom()).max(0.0),
            sel.x,
            sel.height,
            sel.width,
        );
    }
    if let Some(crop) = session.canvas.document.crop.as_mut() {
        *crop = loom_photo_core::Rect::new(
            (old_h as f32 - crop.bottom()).max(0.0),
            crop.x,
            crop.height,
            crop.width,
        );
    }

    let rot_fwd = loom_photo_core::AffineTransform2D {
        a: 0.0,
        b: 1.0,
        c: -1.0,
        d: 0.0,
        tx: old_h as f32,
        ty: 0.0,
    };
    let rot_inv = rot_fwd.inverse().unwrap_or_default();

    for layer in &mut session.canvas.document.layers {
        if let Some(crop) = layer.crop.as_mut() {
            *crop = loom_photo_core::Rect::new(
                (old_h as f32 - crop.bottom()).max(0.0),
                crop.x,
                crop.height,
                crop.width,
            );
        }
        if layer.kind == LayerKind::Pixel {
            layer.transform = rot_fwd.compose(layer.transform).compose(rot_inv);
        }
        if let Some(spec) = layer.vector_spec.as_mut() {
            spec.rect = loom_photo_core::Rect::new(
                old_h as f32 - spec.rect.bottom(),
                spec.rect.x,
                spec.rect.height,
                spec.rect.width,
            );
        }
        if let Some(spec) = layer.text_spec.as_mut() {
            let nx = old_h as f32 - spec.y;
            let ny = spec.x;
            spec.x = nx;
            spec.y = ny;
        }
    }

    let ids: Vec<String> = session
        .canvas
        .document
        .layers
        .iter()
        .map(|l| l.id.clone())
        .collect();
    for id in ids {
        if let Some(img) = session.canvas.layer_image(&id).cloned() {
            let rotated = img.rotate_90_cw()?;
            session.canvas.set_layer_image(&id, rotated)?;
        }
        if let Some(mask) = session.canvas.layer_mask(&id).map(|m| m.to_vec()) {
            let mut rot_mask = vec![0u8; new_w as usize * new_h as usize];
            for y in 0..old_h as usize {
                for x in 0..old_w as usize {
                    let nx = (old_h as usize - 1) - y;
                    let ny = x;
                    rot_mask[ny * new_w as usize + nx] = mask[y * old_w as usize + x];
                }
            }
            session.canvas.set_layer_mask(&id, rot_mask)?;
        }
    }
    Ok(())
}
