//! Pure timeline viewport math: zoom, horizontal scroll, and projection of
//! timeline times into lane fractions. Rust owns the decisions here: the
//! Slint timeline forwards wheel and zoom-change events to the `apply_*`
//! helpers and mirrors the fraction formulas only for painting, so
//! `refresh()`, the menus, and the slider cannot drift from the UI range
//! (the Slint slider and menus allow 16x; `refresh()` previously clamped to
//! 4x, snapping any deeper zoom back on the next refresh).

pub(crate) const MIN_ZOOM: f64 = 1.0;
pub(crate) const MAX_ZOOM: f64 = 16.0;
/// Multiplicative step for Ctrl+wheel zoom, mirroring the photo workspace.
pub(crate) const WHEEL_ZOOM_FACTOR: f64 = 1.1;

fn finite_or(value: f64, fallback: f64) -> f64 {
    if value.is_nan() {
        fallback
    } else {
        value
    }
}

fn sanitized_duration(duration: f64) -> f64 {
    finite_or(duration, 0.0).max(0.0)
}

/// Clamp a zoom factor to the range the timeline UI can actually present.
pub(crate) fn clamp_zoom(zoom: f64) -> f64 {
    finite_or(zoom, MIN_ZOOM).clamp(MIN_ZOOM, MAX_ZOOM)
}

/// Seconds of timeline covered by the lane width at `zoom`.
pub(crate) fn visible_duration(duration: f64, zoom: f64) -> f64 {
    let duration = sanitized_duration(duration);
    (duration / clamp_zoom(zoom)).min(duration)
}

/// Largest legal scroll offset: the viewport's last position still ends at
/// the end of the timeline. Zero when the whole duration is visible.
pub(crate) fn max_scroll(duration: f64, zoom: f64) -> f64 {
    (sanitized_duration(duration) - visible_duration(duration, zoom)).max(0.0)
}

/// Clamp a scroll offset to `[0, duration - visible]`.
pub(crate) fn clamp_scroll(scroll: f64, duration: f64, zoom: f64) -> f64 {
    finite_or(scroll, 0.0).clamp(0.0, max_scroll(duration, zoom))
}

/// Fraction of the lane width at which `time` falls (`0` at the left edge,
/// `1` at the right edge; outside `[0, 1]` when off-screen).
pub(crate) fn time_fraction(time: f64, scroll: f64, duration: f64, zoom: f64) -> f64 {
    let visible = visible_duration(duration, zoom);
    if visible <= 0.0 {
        return 0.0;
    }
    (finite_or(time, 0.0) - clamp_scroll(scroll, duration, zoom)) / visible
}

/// Scroll offset that places `time` at `fraction` of the lane width.
pub(crate) fn scroll_for_time(time: f64, fraction: f64, duration: f64, zoom: f64) -> f64 {
    let fraction = finite_or(fraction, 0.0).clamp(0.0, 1.0);
    clamp_scroll(
        finite_or(time, 0.0) - fraction * visible_duration(duration, zoom),
        duration,
        zoom,
    )
}

/// Scroll offset after a zoom change that keeps the anchor stable: the
/// playhead when it is inside the current viewport, otherwise the viewport
/// centre. The result is clamped to the new zoom's legal scroll range.
pub(crate) fn anchored_scroll(
    old_zoom: f64,
    new_zoom: f64,
    old_scroll: f64,
    playhead: f64,
    duration: f64,
) -> f64 {
    let old_visible = visible_duration(duration, old_zoom);
    let old_scroll = clamp_scroll(old_scroll, duration, old_zoom);
    let playhead = finite_or(playhead, 0.0);
    let (anchor_time, fraction) =
        if old_visible > 0.0 && playhead >= old_scroll && playhead <= old_scroll + old_visible {
            (
                playhead,
                time_fraction(playhead, old_scroll, duration, old_zoom),
            )
        } else {
            (old_scroll + 0.5 * old_visible, 0.5)
        };
    scroll_for_time(anchor_time, fraction, duration, new_zoom)
}

/// Seconds of horizontal scroll for one wheel/trackpad event. Slint reports
/// `delta_x` positive for wheel-right and `delta_y` positive for wheel-up,
/// so wheel-down (`delta_y < 0`) and wheel-right both scroll forward;
/// pixels convert through the lane width exactly like clip drags do.
pub(crate) fn wheel_scroll_delta_seconds(
    delta_x: f64,
    delta_y: f64,
    lane_width_px: f64,
    duration: f64,
    zoom: f64,
) -> f64 {
    if !lane_width_px.is_finite() || lane_width_px <= 0.0 {
        return 0.0;
    }
    let delta_x = finite_or(delta_x, 0.0);
    let delta_y = finite_or(delta_y, 0.0);
    (delta_x - delta_y) / lane_width_px * visible_duration(duration, zoom)
}

/// Scroll offset after a plain-wheel event over the ruler or a track lane,
/// clamped to the legal range for the current zoom.
pub(crate) fn scrolled_by(
    old_scroll: f64,
    delta_x: f64,
    delta_y: f64,
    lane_width_px: f64,
    duration: f64,
    zoom: f64,
) -> f64 {
    clamp_scroll(
        finite_or(old_scroll, 0.0)
            + wheel_scroll_delta_seconds(delta_x, delta_y, lane_width_px, duration, zoom),
        duration,
        zoom,
    )
}

/// Zoom after a Ctrl+wheel event: wheel-up zooms in, wheel-down zooms out.
pub(crate) fn wheel_zoom(current_zoom: f64, delta_y: f64) -> f64 {
    let current = clamp_zoom(current_zoom);
    if delta_y > 0.0 {
        clamp_zoom(current * WHEEL_ZOOM_FACTOR)
    } else if delta_y < 0.0 {
        clamp_zoom(current / WHEEL_ZOOM_FACTOR)
    } else {
        current
    }
}

/// Re-anchor the scroll offset after any zoom change (slider, +/- buttons,
/// Ctrl+wheel, and menus all set the same property; the Slint timeline
/// forwards old/new zoom here). This is the single anchoring path.
pub(crate) fn apply_zoom_anchor(app: &crate::VideoApp, old_zoom: f64, new_zoom: f64) {
    let scroll = anchored_scroll(
        old_zoom,
        new_zoom,
        f64::from(app.get_timeline_scroll()),
        f64::from(app.get_playhead_seconds()),
        f64::from(app.get_timeline_duration()),
    );
    app.set_timeline_scroll(scroll as f32);
}

/// Apply a plain-wheel horizontal scroll over the ruler or a track lane.
pub(crate) fn apply_wheel_scroll(
    app: &crate::VideoApp,
    delta_x: f64,
    delta_y: f64,
    lane_width_px: f64,
) {
    let scroll = scrolled_by(
        f64::from(app.get_timeline_scroll()),
        delta_x,
        delta_y,
        lane_width_px,
        f64::from(app.get_timeline_duration()),
        f64::from(app.get_timeline_zoom()),
    );
    app.set_timeline_scroll(scroll as f32);
}

/// Apply a Ctrl+wheel zoom step. Only the zoom is set here; the resulting
/// zoom change re-anchors the scroll through `apply_zoom_anchor`.
pub(crate) fn apply_wheel_zoom(app: &crate::VideoApp, delta_y: f64) {
    let zoom = wheel_zoom(f64::from(app.get_timeline_zoom()), delta_y);
    app.set_timeline_zoom(zoom as f32);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(actual: f64, expected: f64) -> bool {
        (actual - expected).abs() < 1e-9
    }

    #[test]
    fn clamp_zoom_covers_the_full_ui_range() {
        assert_eq!(clamp_zoom(0.0), MIN_ZOOM);
        assert_eq!(clamp_zoom(-3.0), MIN_ZOOM);
        assert_eq!(clamp_zoom(1.0), 1.0);
        assert_eq!(clamp_zoom(16.0), 16.0);
        assert_eq!(clamp_zoom(24.0), MAX_ZOOM);
        assert_eq!(clamp_zoom(f64::NAN), MIN_ZOOM);
        assert_eq!(clamp_zoom(f64::INFINITY), MAX_ZOOM);
    }

    #[test]
    fn scroll_range_at_max_zoom_covers_the_full_duration() {
        // 16.5 s sample timeline at 16x: 1.03125 s visible, so scrolling
        // must be able to reach 15.46875 s (previously refresh() clamped
        // zoom to 4x, shrinking this range to 12.375 s).
        assert!(close(visible_duration(16.5, 16.0), 1.03125));
        assert!(close(max_scroll(16.5, 16.0), 15.46875));
        assert_eq!(max_scroll(16.5, 1.0), 0.0);
        assert!(close(visible_duration(16.5, 1.0), 16.5));
    }

    #[test]
    fn clamp_scroll_limits_both_extremes() {
        assert_eq!(clamp_scroll(-5.0, 16.5, 16.0), 0.0);
        assert!(close(clamp_scroll(999.0, 16.5, 16.0), 15.46875));
        assert_eq!(clamp_scroll(6.0, 16.5, 16.0), 6.0);
        assert_eq!(clamp_scroll(f64::NAN, 16.5, 16.0), 0.0);
        assert_eq!(clamp_scroll(6.0, 16.5, 1.0), 0.0);
    }

    #[test]
    fn second_clip_is_reachable_at_max_zoom_via_scroll() {
        // Second sample clip: starts at 6 s, ends at 16.5 s. A clip
        // intersects the viewport iff its start fraction is < 1 and its
        // end fraction is > 0 (the same test the Slint lane paints with).
        let clip_start = 6.0;
        let clip_end = 16.5;
        assert!(
            time_fraction(clip_start, 0.0, 16.5, 16.0) > 1.0,
            "at scroll 0 and 16x the clip starts beyond the visible span"
        );
        // The scroll that puts the clip start at the left edge is legal,
        // and from there the clip intersects the lane.
        let at_start = scroll_for_time(clip_start, 0.0, 16.5, 16.0);
        assert!(close(at_start, 6.0));
        assert!(close(time_fraction(clip_start, at_start, 16.5, 16.0), 0.0));
        assert!(time_fraction(clip_end, at_start, 16.5, 16.0) > 0.0);
        // At maximum scroll the clip tail sits exactly at the right edge
        // (end fraction 1) while its start is off the left edge.
        let at_end = max_scroll(16.5, 16.0);
        assert!(close(time_fraction(clip_end, at_end, 16.5, 16.0), 1.0));
        assert!(time_fraction(clip_start, at_end, 16.5, 16.0) < 0.0);
        // Lane-fraction projection spot check at 16x.
        assert!(close(
            time_fraction(6.0 + 0.5 * 1.03125, 6.0, 16.5, 16.0),
            0.5
        ));
    }

    #[test]
    fn anchored_zoom_keeps_playhead_fraction_stable() {
        // Playhead at 12 s, zoom 1 -> 16: it keeps its lane fraction.
        let before = time_fraction(12.0, 0.0, 16.5, 1.0);
        let scroll = anchored_scroll(1.0, 16.0, 0.0, 12.0, 16.5);
        assert!(close(time_fraction(12.0, scroll, 16.5, 16.0), before));
        // Zooming back out restores the original scroll offset.
        let restored = anchored_scroll(16.0, 1.0, scroll, 12.0, 16.5);
        assert!(close(restored, 0.0));
        // Off-screen playhead: the viewport centre anchors instead.
        let centred = anchored_scroll(2.0, 4.0, 0.0, 12.0, 16.5);
        assert!(close(centred, 2.0625));
        assert!(close(time_fraction(4.125, centred, 16.5, 4.0), 0.5));
        // Anchoring never produces an illegal offset near the end.
        let end = anchored_scroll(1.0, 16.0, 0.0, 16.5, 16.5);
        assert!(close(end, max_scroll(16.5, 16.0)));
    }

    #[test]
    fn wheel_events_scroll_and_zoom_within_limits() {
        // Wheel down (Slint delta_y < 0) and wheel right (delta_x > 0)
        // both scroll forward, proportional to the lane width.
        let down = scrolled_by(0.0, 0.0, -100.0, 800.0, 16.5, 16.0);
        assert!(close(down, 100.0 / 800.0 * 1.03125));
        let right = scrolled_by(0.0, 100.0, 0.0, 800.0, 16.5, 16.0);
        assert!(close(right, down));
        // Wheel up scrolls back and clamps at both extremes.
        assert_eq!(scrolled_by(0.0, 0.0, 100.0, 800.0, 16.5, 16.0), 0.0);
        assert!(close(
            scrolled_by(15.0, 0.0, -1000.0, 800.0, 16.5, 16.0),
            max_scroll(16.5, 16.0)
        ));
        // At 1x everything is visible, so wheel scrolling cannot move.
        assert_eq!(scrolled_by(0.0, 0.0, -100.0, 800.0, 16.5, 1.0), 0.0);
        // Ctrl+wheel zoom steps and clamps at the UI limits.
        assert!(close(wheel_zoom(1.0, 120.0), 1.1));
        assert!(close(wheel_zoom(1.1, -120.0), 1.0));
        assert_eq!(wheel_zoom(16.0, 120.0), MAX_ZOOM);
        assert_eq!(wheel_zoom(1.0, 0.0), MIN_ZOOM);
    }
}
