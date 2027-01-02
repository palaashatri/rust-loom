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
fn primary_import_and_export_stay_on_toolbar_at_1280() {
    set_platform();
    let app = VideoApp::new().expect("create VideoApp");
    configure_responsive_layout(&app, 1280);
    assert!(
        app.get_labeled_toolbar(),
        "1280 px fits the labeled row (contract labeled-fit)"
    );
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

/// Labeled-row fit (#161): the labeled row is used whenever it fits the window
/// at the contract's measured width, and its primary action never leaves the
/// window at any probe, text scale or direction. Labels never overlap or clip.
#[test]
fn labeled_toolbar_fits_the_window_at_every_probe() {
    use i_slint_backend_testing::{AccessibleRole, ElementQuery};
    set_platform();
    let app = VideoApp::new().expect("create VideoApp");
    const LABELS: [&str; 6] = ["Select", "Blade", "Snap", "Import", "Inspector", "Export"];
    const PRIMARY: [&str; 2] = ["Import", "Export"];
    for scale in [1.0_f32, 1.25, 1.5, 2.0] {
        for rtl in [false, true] {
            for width in [920_u32, 1180, 1280] {
                app.global::<Theme>().set_text_scale(scale);
                app.set_rtl(rtl);
                configure_responsive_layout(&app, width);
                let _ = snapshot_component(&app, width as f32, 800.0, 1.0).expect("render");
                let window = width as f32;
                let mut items: Vec<(String, i64, i64)> = ElementQuery::from_root(&app)
                    .match_descendants()
                    .find_all()
                    .into_iter()
                    .filter(|e| {
                        e.accessible_role() == Some(AccessibleRole::Button)
                            && e.absolute_position().y < 240.0
                            && e.size().width > 0.0
                    })
                    .filter_map(|e| {
                        let left = e.absolute_position().x.round() as i64;
                        e.accessible_label().map(|label| {
                            (
                                label.to_string(),
                                left,
                                left + e.size().width.round() as i64,
                            )
                        })
                    })
                    .collect();
                items.sort();
                items.dedup();
                let context = format!(
                    "scale {scale}, rtl {rtl}, width {width}, labeled {}",
                    app.get_labeled_toolbar()
                );
                for name in PRIMARY {
                    let found: Vec<_> = items.iter().filter(|item| item.0 == name).collect();
                    assert!(!found.is_empty(), "{name} is missing at {context}");
                    for item in found {
                        assert!(
                            item.1 >= 0 && item.2 as f32 <= window + 0.5,
                            "{name} leaves the window at {context}: {item:?}"
                        );
                    }
                }
                if app.get_labeled_toolbar() {
                    let mut last_right = i64::MIN;
                    for name in LABELS {
                        let found: Vec<_> = items.iter().filter(|item| item.0 == name).collect();
                        assert!(!found.is_empty(), "{name} label is missing at {context}");
                        for item in &found {
                            assert!(
                                item.1 >= 0 && item.2 as f32 <= window + 0.5,
                                "{name} clips at {context}: {item:?}"
                            );
                        }
                    }
                    let mut row: Vec<(i64, i64)> = items
                        .iter()
                        .filter(|item| LABELS.contains(&item.0.as_str()))
                        .map(|item| (item.1, item.2))
                        .collect();
                    row.sort();
                    for (left, right) in row {
                        assert!(left >= last_right, "labeled actions overlap at {context}");
                        last_right = right;
                    }
                }
            }
        }
    }
}
