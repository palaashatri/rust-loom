//! Interactive cell control models (Checkbox, Stepper, Slider, Star Rating, Pop-Up Menu).

use serde::{Deserialize, Serialize};

/// Interactive widget attached to a worksheet cell.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum CellControlKind {
    Checkbox,
    Stepper { min: f64, max: f64, step: f64 },
    Slider { min: f64, max: f64, step: f64 },
    StarRating { max_stars: u8 },
    PopUpMenu { items: Vec<String> },
}

impl CellControlKind {
    /// Stable lowercase identifier for UI and persistence.
    pub fn kind_name(&self) -> &'static str {
        match self {
            Self::Checkbox => "checkbox",
            Self::Stepper { .. } => "stepper",
            Self::Slider { .. } => "slider",
            Self::StarRating { .. } => "star_rating",
            Self::PopUpMenu { .. } => "popup_menu",
        }
    }
}

fn snap_decimal(value: f64, step: f64, lo: f64, hi: f64) -> f64 {
    let scale = if step > 0.0 && step < 1.0 && step.is_finite() {
        let exp = (-step.log10().floor()) as i32 + 2;
        10_f64.powi(exp.clamp(6, 12))
    } else {
        1_000_000.0
    };
    let rounded = (value * scale).round() / scale;
    rounded.clamp(lo, hi)
}

/// Adjust a Stepper cell value by `delta` steps, clamped to `[min, max]`.
pub fn step_control_value(current: f64, min: f64, max: f64, step: f64, delta: i32) -> f64 {
    let lo = min.min(max);
    let hi = min.max(max);
    let s = if step > 0.0 && step.is_finite() {
        step
    } else {
        1.0
    };
    let next = current + (delta as f64) * s;
    snap_decimal(next.clamp(lo, hi), s, lo, hi)
}

/// Convert a normalized slider fraction `0.0..=1.0` to a snapped value in `[min, max]`.
pub fn slider_value_from_fraction(fraction: f64, min: f64, max: f64, step: f64) -> f64 {
    let lo = min.min(max);
    let hi = min.max(max);
    let f = fraction.clamp(0.0, 1.0);
    let raw = lo + f * (hi - lo);
    let s = if step > 0.0 && step.is_finite() {
        step
    } else {
        1.0
    };
    let snapped = lo + ((raw - lo) / s).round() * s;
    snap_decimal(snapped.clamp(lo, hi), s, lo, hi)
}

/// Convert a value to a normalized `0.0..=1.0` slider fraction.
pub fn slider_fraction_from_value(value: f64, min: f64, max: f64) -> f32 {
    let lo = min.min(max);
    let hi = min.max(max);
    if (hi - lo).abs() < f64::EPSILON {
        return 0.0;
    }
    ((value - lo) / (hi - lo)).clamp(0.0, 1.0) as f32
}

/// Clamp a star rating selection to `0..=max_stars`.
pub fn clamp_star_rating(stars: i32, max_stars: u8) -> u8 {
    let cap = max_stars.min(10) as i32;
    stars.clamp(0, cap) as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stepper_clamps_and_avoids_float_noise() {
        assert_eq!(step_control_value(0.2, 0.0, 1.0, 0.1, 1), 0.3);
        assert_eq!(step_control_value(10.0, 0.0, 10.0, 1.0, 1), 10.0);
        assert_eq!(step_control_value(0.0, 0.0, 10.0, 1.0, -1), 0.0);
    }

    #[test]
    fn slider_snaps_to_step_and_roundtrips_fraction() {
        let v = slider_value_from_fraction(0.52, 0.0, 100.0, 5.0);
        assert_eq!(v, 50.0);
        assert!((slider_fraction_from_value(v, 0.0, 100.0) - 0.5).abs() < 0.001);
    }

    #[test]
    fn star_rating_clamps_within_bounds() {
        assert_eq!(clamp_star_rating(3, 5), 3);
        assert_eq!(clamp_star_rating(8, 5), 5);
        assert_eq!(clamp_star_rating(-1, 5), 0);
        assert_eq!(clamp_star_rating(3, 0), 0);
    }

    #[test]
    fn stepper_preserves_small_step_precision_and_bounds() {
        let v = step_control_value(0.0000004, 0.0000004, 0.0000006, 0.0000001, 1);
        assert!((v - 0.0000005).abs() < 1e-12);
    }
}
