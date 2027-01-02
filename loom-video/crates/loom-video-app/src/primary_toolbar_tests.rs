//! Toolbar and inspector geometry at the 1280x720 desktop size (#161, #162).

use super::*;
use i_slint_backend_testing::{ElementHandle, ElementQuery};

// With no FFmpeg backend the setup notice sits above the toolbar, so the icon
// row spans y 42..70. The media and inspector headers start at y 84 and below.
const TOOLBAR_BOTTOM: f32 = 64.0;

fn visible_toolbar_items(app: &VideoApp, label: &str) -> usize {
    ElementHandle::find_by_accessible_label(app, label)
        .filter(|element| {
            let position = element.absolute_position();
            let size = element.size();
            position.y < TOOLBAR_BOTTOM && size.width > 0.0 && size.height > 0.0
        })
        .count()
}

#[test]
fn primary_import_and_export_stay_on_toolbar_at_1280_overflow_width() {
    set_platform();
    let app = VideoApp::new().expect("create VideoApp");
    configure_responsive_layout(&app, 1280);
    assert!(app.get_overflow_toolbar(), "1280 px is the overflow probe");
    let _ = snapshot_component(&app, 1280.0, 720.0, 1.0).expect("render 1280x720");

    for label in ["Import", "Export"] {
        assert_eq!(
            visible_toolbar_items(&app, label),
            1,
            "{label} is a primary action and must stay on the toolbar at 1280 px"
        );
    }
}

#[test]
fn inspector_content_stays_inside_the_window_at_1280_720() {
    set_platform();
    let app = VideoApp::new().expect("create VideoApp");
    configure_responsive_layout(&app, 1280);
    let width = 1280.0_f32;
    let height = 720.0_f32;

    for scale in [1.0_f32, 1.25, 1.5] {
        app.global::<Theme>().set_text_scale(scale);
        for tab in 0..3 {
            app.set_inspector_tab(tab);
            let _ = snapshot_component(&app, width, height, 1.0).expect("render 1280x720");
            let overruns: Vec<String> = ElementQuery::from_root(&app)
                .match_descendants()
                .find_all()
                .into_iter()
                .filter_map(|element| {
                    let position = element.absolute_position();
                    let size = element.size();
                    let in_inspector = position.x >= width - 320.0 && position.y >= TOOLBAR_BOTTOM;
                    let right = position.x + size.width;
                    (in_inspector && size.width > 0.0 && right > width + 0.5).then(|| {
                        format!(
                            "{:?} right edge {right:.1} > {width} at scale {scale} tab {tab}",
                            element.type_name()
                        )
                    })
                })
                .collect();
            assert!(
                overruns.is_empty(),
                "inspector runs off the window: {overruns:#?}"
            );
        }
    }
}

/// One suite minimum (#162): 920 x 680 logical px leaves room for the platform
/// title bar and taskbar on a 1280 x 720 display.
#[test]
fn window_minimum_matches_the_creative_suite_minimum() {
    let source = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/ui/product_workspace_v4.slint"
    ))
    .expect("read VideoApp source");
    let start = source
        .find("export component VideoApp inherits Window")
        .expect("VideoApp window");
    let window = &source[start..];
    let window = &window[..window.find("preferred-width").expect("preferred width")];
    assert!(window.contains("min-width: 920px;"), "{window}");
    assert!(window.contains("min-height: 680px;"), "{window}");
}
