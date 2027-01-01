//! Light-theme guards for the video timeline chrome.

/// The timeline's track lanes are chrome and must follow the theme: the lane
/// fills use palette tokens, never a literal colour that stays dark in light mode.
#[test]
fn timeline_track_lanes_use_theme_palette_tokens() {
    let source = include_str!("../ui/video_timeline.slint");
    let lane_start = source
        .find("timeline-lane := Rectangle {")
        .expect("timeline lane declaration");
    let lane = source[lane_start..]
        .lines()
        .take(4)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        lane.contains("background: Theme.palette().canvas-alt;"),
        "track lane must use the canvas-alt palette token: {lane}"
    );
    for literal in ["background: #", "background: black", "background: white"] {
        assert!(
            !source.contains(literal),
            "timeline chrome must not hard-code a fill: found `{literal}`"
        );
    }
}
