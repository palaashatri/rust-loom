include!(concat!(env!("OUT_DIR"), "/range_slider_probe.rs"));

use i_slint_backend_testing::ElementHandle;

fn part(window: &RangeSliderProbeWindow, id: &str) -> ElementHandle {
    ElementHandle::find_by_element_id(window, id)
        .next()
        .unwrap_or_else(|| panic!("RangeSlider part {id} exists"))
}

/// Lays the probe out (the snapshot forces a layout pass) and checks that the
/// value fill starts at the track's leading edge, spans the value's fraction
/// of the track, and ends under the thumb.
fn assert_fill_attached_to_thumb(window: &RangeSliderProbeWindow, fraction: f32) {
    snapshot_probe(window);
    let track = part(window, "RangeSlider::track");
    let fill = part(window, "RangeSlider::fill");
    let thumb = part(window, "RangeSlider::thumb");

    let track_x = track.absolute_position().x;
    let fill_x = fill.absolute_position().x;
    let fill_width = fill.size().width;
    assert!(
        (fill_x - track_x).abs() < 0.5,
        "fill must start at the track's leading edge: fill x {fill_x}, track x {track_x}"
    );
    let expected = fraction * track.size().width;
    assert!(
        (fill_width - expected).abs() < 0.5,
        "fill width {fill_width} must be {expected} for {fraction} of the track"
    );
    let fill_end = fill_x + fill_width;
    let thumb_x = thumb.absolute_position().x;
    let thumb_end = thumb_x + thumb.size().width;
    assert!(
        fill_end >= thumb_x && fill_end <= thumb_end,
        "fill end {fill_end} must sit under the thumb {thumb_x}..{thumb_end}"
    );
}

fn snapshot_probe(window: &RangeSliderProbeWindow) {
    loom_test_support::capture::snapshot_component(window, 400.0, 60.0, 1.0)
        .expect("render range slider probe");
}

#[test]
fn range_slider_fill_is_attached_to_the_thumb_at_every_value() {
    loom_test_support::capture::set_platform();
    let window = RangeSliderProbeWindow::new().expect("create range slider probe");
    assert_fill_attached_to_thumb(&window, 0.25);
    window.set_slider_value(75.0);
    assert_fill_attached_to_thumb(&window, 0.75);
    window.set_slider_value(0.0);
    assert_fill_attached_to_thumb(&window, 0.0);
    window.set_slider_value(100.0);
    assert_fill_attached_to_thumb(&window, 1.0);
}
