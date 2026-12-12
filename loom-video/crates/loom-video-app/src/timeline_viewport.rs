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

/// Minimum visible span in seconds, shared with the Slint painter
/// (`visible-duration` in video_timeline.slint): anchoring and painting
/// must use the same visible duration or the playhead drifts off its
/// anchored fraction on very short timelines.
pub(crate) const MIN_VISIBLE_DURATION: f64 = 0.01;

/// Seconds of timeline covered by the lane width at `zoom`.
pub(crate) fn visible_duration(duration: f64, zoom: f64) -> f64 {
    let duration = sanitized_duration(duration);
    if duration <= 0.0 {
        return 0.0;
    }
    (duration / clamp_zoom(zoom))
        .max(MIN_VISIBLE_DURATION)
        .min(duration)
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

/// Lane fraction the playhead is re-anchored to when playback carries it
/// past the right visible edge: near (not at) the edge, so it stays on
/// screen with a small look-ahead instead of sitting under the edge.
pub(crate) const FOLLOW_PLAYHEAD_FRACTION: f64 = 0.9;

/// Scroll offset for follow-playhead during playback.
///
/// Semantics (deliberately the simplest coherent rule): follow only ever
/// fires on the right-edge exit, and only while playing. When the
/// playhead moves past the right visible edge the scroll re-anchors the
/// playhead at [`FOLLOW_PLAYHEAD_FRACTION`] of the lane. Every other
/// case returns the clamped current scroll unchanged, which means
/// paused scrubbing/seeking never auto-scrolls, and a manual scroll
/// during playback is respected while the playhead is visible or left
/// of the viewport (follow is effectively paused until the playhead
/// re-enters and exits the right edge again).
pub(crate) fn follow_playhead_scroll(
    playhead: f64,
    scroll: f64,
    duration: f64,
    zoom: f64,
    playing: bool,
) -> f64 {
    let scroll = clamp_scroll(scroll, duration, zoom);
    if !playing {
        return scroll;
    }
    let visible = visible_duration(duration, zoom);
    let playhead = finite_or(playhead, 0.0);
    if visible <= 0.0 || playhead <= scroll + visible {
        return scroll;
    }
    scroll_for_time(playhead, FOLLOW_PLAYHEAD_FRACTION, duration, zoom)
}

/// Re-anchor the scroll on the playhead after a playback tick moved it
/// (see [`follow_playhead_scroll`] for when this does and does not
/// scroll). Called only from the playback tick path, so paused seeks
/// routed through the seek callback never trigger it.
pub(crate) fn apply_follow_playhead(app: &crate::VideoApp) {
    let scroll = follow_playhead_scroll(
        f64::from(app.get_playhead_seconds()),
        f64::from(app.get_timeline_scroll()),
        f64::from(app.get_timeline_duration()),
        f64::from(app.get_timeline_zoom()),
        app.get_is_playing(),
    );
    app.set_timeline_scroll(scroll as f32);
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

    // Mirror of `scrollbar-thumb-fraction` in video_timeline.slint, which
    // feeds the shared RangeSlider's `thumb-fraction`: the visible window
    // over the whole duration, clamped to [0, 1], with the Slint guard
    // falling back to 1.0 for a non-positive duration.
    fn thumb_fraction(duration: f64, zoom: f64) -> f64 {
        let duration = sanitized_duration(duration);
        if duration <= 0.0 {
            return 1.0;
        }
        (visible_duration(duration, zoom) / duration).clamp(0.0, 1.0)
    }

    #[test]
    fn scrollbar_thumb_fraction_tracks_the_visible_window() {
        // #84 residual: the header slider is the timeline scrollbar, so its
        // thumb spans visible/duration of the track. At 1x everything is
        // visible (fraction 1.0, the RangeSlider default); at 16x the thumb
        // is 1/16 of the track.
        assert!(close(thumb_fraction(16.5, 1.0), 1.0));
        assert!(close(thumb_fraction(16.5, 2.0), 0.5));
        assert!(close(thumb_fraction(16.5, 16.0), 1.0 / 16.0));
        // Guards and clamps mirror the Slint expression.
        assert!(close(thumb_fraction(0.0, 16.0), 1.0));
        assert!(close(thumb_fraction(f64::NAN, 16.0), 1.0));
        assert!(close(thumb_fraction(16.5, f64::NAN), 1.0));
        assert!(close(thumb_fraction(16.5, 0.0), 1.0));
        assert!(close(thumb_fraction(16.5, 100.0), 1.0 / 16.0));

        // Drag/geometry identity: with thumb width = fraction * track and
        // travel shrunk by the same width, the thumb's left edge at scroll
        // s sits at s/duration of the track and its right edge at
        // (s + visible)/duration, so the value<->scroll-offset mapping
        // (slider range [0, max_scroll], unchanged) still places the thumb
        // exactly on the visible window at every scroll position.
        for zoom in [1.5, 2.0, 4.0, 16.0] {
            let fraction = thumb_fraction(16.5, zoom);
            let visible = visible_duration(16.5, zoom);
            let max_scroll = max_scroll(16.5, zoom);
            assert!(close(fraction * 16.5, visible));
            for scroll in [0.0, 0.25 * max_scroll, 0.5 * max_scroll, max_scroll] {
                let left = scroll / max_scroll * (1.0 - fraction);
                assert!(
                    close(left, scroll / 16.5),
                    "zoom {zoom} scroll {scroll}: thumb left {left} != {}",
                    scroll / 16.5
                );
                assert!(close(left + fraction, (scroll + visible) / 16.5));
            }
        }
    }

    #[test]
    fn tiny_timelines_share_the_painted_minimum_visible_span() {
        // 0.125 s at 16x: the shared 0.01 s floor wins over 0.125/16, in
        // both anchoring (here) and painting (video_timeline.slint), so a
        // centred playhead stays centred after zooming.
        assert!(close(visible_duration(0.125, 16.0), MIN_VISIBLE_DURATION));
        assert!(close(max_scroll(0.125, 16.0), 0.125 - MIN_VISIBLE_DURATION));
        let scroll = anchored_scroll(1.0, 16.0, 0.0, 0.0625, 0.125);
        assert!(close(scroll, 0.0625 - 0.5 * MIN_VISIBLE_DURATION));
        assert!(close(time_fraction(0.0625, scroll, 0.125, 16.0), 0.5));
        // Zero duration stays zero; sub-floor durations cap at the duration.
        assert_eq!(visible_duration(0.0, 16.0), 0.0);
        assert!(close(visible_duration(0.005, 16.0), 0.005));
        assert_eq!(max_scroll(0.005, 16.0), 0.0);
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

    #[test]
    fn follow_playhead_scrolls_only_when_playing_past_the_right_edge() {
        // 16.5 s at 16x: 1.03125 s visible. Playhead at 6 s from scroll 0
        // is far past the right edge, so playback follow re-anchors it at
        // 90% of the lane: 6 - 0.9 * 1.03125.
        let followed = follow_playhead_scroll(6.0, 0.0, 16.5, 16.0, true);
        assert!(close(followed, 6.0 - FOLLOW_PLAYHEAD_FRACTION * 1.03125));
        assert!(close(time_fraction(6.0, followed, 16.5, 16.0), 0.9));
        // Near the end the result clamps to the largest legal scroll.
        assert!(close(
            follow_playhead_scroll(16.5, 0.0, 16.5, 16.0, true),
            max_scroll(16.5, 16.0)
        ));
    }

    #[test]
    fn follow_playhead_leaves_paused_scrub_and_manual_scroll_alone() {
        // Paused: the same past-the-edge playhead never scrolls (seek and
        // ruler scrubbing while paused must not move the viewport).
        assert_eq!(follow_playhead_scroll(6.0, 0.0, 16.5, 16.0, false), 0.0);
        // Playing but still visible: no scroll, so a manual scroll that
        // keeps the playhead on screen is respected.
        assert!(close(
            follow_playhead_scroll(0.5, 0.0, 16.5, 16.0, true),
            0.0
        ));
        assert!(close(
            follow_playhead_scroll(6.5, 6.0, 16.5, 16.0, true),
            6.0
        ));
        // Manual scroll-ahead during playback: the playhead is left of
        // the viewport, so follow stays paused until it re-enters and
        // exits the right edge again.
        assert!(close(
            follow_playhead_scroll(2.0, 8.0, 16.5, 16.0, true),
            8.0
        ));
        // Exactly at the right edge is still visible: no scroll yet.
        assert!(close(
            follow_playhead_scroll(1.03125, 0.0, 16.5, 16.0, true),
            0.0
        ));
        // At 1x everything is visible, so follow can never scroll.
        assert_eq!(follow_playhead_scroll(16.5, 0.0, 16.5, 1.0, true), 0.0);
        // Future playhead times clamp instead of scrolling past the end.
        assert!(close(
            follow_playhead_scroll(f64::INFINITY, 0.0, 16.5, 16.0, true),
            max_scroll(16.5, 16.0)
        ));
    }

    // UI-20 caption contrast mirror. The Slint timeline chooses caption
    // ink with the writer_document_editor luminance/contrast pattern:
    // paper-ink when its contrast against the clip fill is at least
    // paper's, otherwise paper. The helpers below are the WCAG-exact
    // form of that choice (the Slint squared estimate picks the same
    // side on every representative fill below) and pin the decision
    // and its ratios against theme-token fills.
    fn wcag_luminance(rgb: [u8; 3]) -> f64 {
        let channel = |value: u8| {
            let c = f64::from(value) / 255.0;
            if c <= 0.04045 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * channel(rgb[0]) + 0.7152 * channel(rgb[1]) + 0.0722 * channel(rgb[2])
    }

    fn wcag_contrast(a: [u8; 3], b: [u8; 3]) -> f64 {
        let (la, lb) = (wcag_luminance(a), wcag_luminance(b));
        (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
    }

    /// True when dark caption text (paper-ink) beats light text (paper)
    /// on `fill`, mirroring `caption-ink` in video_timeline.slint.
    fn caption_uses_dark_text(fill: [u8; 3], paper: [u8; 3], ink: [u8; 3]) -> bool {
        wcag_contrast(ink, fill) >= wcag_contrast(paper, fill)
    }

    #[test]
    fn caption_ink_choice_matches_the_token_pair_contrast_floor() {
        // Representative clip fills from the Theme palettes
        // (theme.slint light/dark/high-contrast and themes.slint):
        // (fill, paper, paper-ink). Paper is #ffffff in every theme
        // listed; paper-ink is #1d1d1f except high-contrast (#000000).
        let white = [255, 255, 255];
        let ink = [0x1d, 0x1d, 0x1f];
        let black = [0, 0, 0];
        let cases: &[([u8; 3], [u8; 3])] = &[
            // light: content-accent, content-accent-soft, content-cool
            ([0x00, 0x71, 0xe3], ink),
            ([0xed, 0xf4, 0xfe], ink),
            ([0x1a, 0x8f, 0x6e], ink),
            // dark
            ([0x4d, 0xa3, 0xff], ink),
            ([0x14, 0x28, 0x3f], ink),
            ([0x34, 0xd0, 0xa3], ink),
            // high-contrast (ink is pure black there)
            ([0x6c, 0xb6, 0xff], black),
            ([0x16, 0x30, 0x4f], black),
            ([0x4e, 0xe2, 0xb8], black),
            // Additional themes.slint accent/cool fills.
            ([0xa6, 0xe2, 0x2e], ink),
            ([0x66, 0xd9, 0xef], ink),
            ([0x26, 0x69, 0x00], ink),
            ([0x00, 0x73, 0x8a], ink),
            ([0x1b, 0x6c, 0xa8], ink),
            ([0x0d, 0x70, 0x68], ink),
            ([0x18, 0x59, 0xd9], ink),
            ([0x04, 0x6e, 0x85], ink),
            ([0x89, 0xb4, 0xfa], ink),
            ([0x94, 0xe2, 0xd5], ink),
        ];
        for &(fill, ink) in cases {
            let chosen = if caption_uses_dark_text(fill, white, ink) {
                ink
            } else {
                white
            };
            let ratio = wcag_contrast(chosen, fill);
            // Light-theme content-cool #1a8f6e is the one mid-luminance
            // fill where neither paper nor paper-ink reaches 4.5:1
            // (best token-pair ratio is ink at ~4.17:1); the choice
            // still picks the higher-contrast side there.
            let floor = if fill == [0x1a, 0x8f, 0x6e] { 4.0 } else { 4.5 };
            assert!(
                ratio >= floor,
                "caption contrast {ratio:.2}:1 for fill {fill:02x?} is below {floor}:1"
            );
            let best = wcag_contrast(white, fill).max(wcag_contrast(ink, fill));
            assert!(
                (ratio - best).abs() < 1e-9,
                "caption ink must be the higher-contrast token for fill {fill:02x?}"
            );
        }
        // The choice flips across the luminance boundary: dark text on
        // the pale soft fill, light text on the deep soft fill.
        assert!(caption_uses_dark_text([0xed, 0xf4, 0xfe], white, ink));
        assert!(!caption_uses_dark_text([0x14, 0x28, 0x3f], white, ink));
        // Black on white is 21:1 by definition (helper sanity).
        assert!((wcag_contrast(black, white) - 21.0).abs() < 0.01);
    }
}
