//! Nondestructive/undoable creative filters, auto-enhance, and geometry transforms for Loom Photo.

use loom_photo_core::{
    apply_levels, auto_contrast_levels, FilmGrainConfig, LayerKind, PhotoSession, RgbaImage,
    SplitToningConfig, VignetteConfig,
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
    mutate_active_pixel_layer(session, |img| {
        let levels = auto_contrast_levels(img, 0.01)?;
        apply_levels(img, &levels)
    })
}

pub(crate) fn apply_gaussian_blur_filter(
    session: &mut PhotoSession,
    radius: u32,
) -> Result<(), String> {
    let r = radius.clamp(1, 12);
    let sigma = (r as f32 * 0.6).max(0.5);
    mutate_active_pixel_layer(session, |img| img.gaussian_blur(r, sigma))
}

pub(crate) fn apply_sharpen_filter(session: &mut PhotoSession, amount: f32) -> Result<(), String> {
    let amt = amount.clamp(0.1, 3.0);
    mutate_active_pixel_layer(session, |img| img.unsharp_mask(1, 1.0, amt, 0))
}

pub(crate) fn apply_vignette_filter(
    session: &mut PhotoSession,
    strength: f32,
) -> Result<(), String> {
    let cfg = VignetteConfig {
        amount: -strength.clamp(0.0, 1.0),
        midpoint: 0.45,
        feather: 0.45,
        roundness: 1.0,
    };
    mutate_active_pixel_layer(session, |img| {
        let mut out = img.clone();
        out.apply_vignette(&cfg);
        Ok(out)
    })
}

pub(crate) fn apply_film_grain_filter(
    session: &mut PhotoSession,
    amount: f32,
) -> Result<(), String> {
    let cfg = FilmGrainConfig {
        amount: amount.clamp(0.0, 1.0),
        is_colored: false,
        seed: 42,
    };
    mutate_active_pixel_layer(session, |img| img.apply_film_grain(&cfg))
}

pub(crate) fn apply_split_toning_filter(session: &mut PhotoSession) -> Result<(), String> {
    let cfg = SplitToningConfig {
        shadows_hue_deg: 215.0,
        shadows_saturation: 0.30,
        highlights_hue_deg: 38.0,
        highlights_saturation: 0.35,
        balance: 0.0,
    };
    mutate_active_pixel_layer(session, |img| img.apply_split_toning(&cfg))
}

pub(crate) fn flip_active_horizontal(session: &mut PhotoSession) -> Result<(), String> {
    mutate_active_pixel_layer(session, |img| img.flip_horizontal())
}

pub(crate) fn flip_active_vertical(session: &mut PhotoSession) -> Result<(), String> {
    mutate_active_pixel_layer(session, |img| img.flip_vertical())
}

pub(crate) fn rotate_active_90_cw(session: &mut PhotoSession) -> Result<(), String> {
    let active = session
        .canvas
        .document
        .active_layer()
        .ok_or_else(|| "no active layer".to_string())?;
    if active.kind != LayerKind::Pixel {
        return Err("select a pixel layer first".into());
    }
    let layer_id = active.id.clone();
    let current = session
        .canvas
        .layer_image(&layer_id)
        .ok_or_else(|| "active pixel layer has no raster payload".to_string())?
        .clone();
    let rotated = current.rotate_90_cw()?;
    session.checkpoint();
    if rotated.width != session.canvas.document.width
        || rotated.height != session.canvas.document.height
    {
        session.canvas.document.width = rotated.width;
        session.canvas.document.height = rotated.height;
    }
    session.canvas.set_layer_image(&layer_id, rotated)?;
    Ok(())
}
