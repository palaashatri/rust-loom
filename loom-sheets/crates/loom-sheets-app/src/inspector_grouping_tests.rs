//! Issue #167: the Sheets Format inspector groups its controls under the right
//! headings, uses one label placement, one stepper order and full labels.

use super::*;
use i_slint_backend_testing::{AccessibleRole, ElementHandle};

/// One accessible element by name; the test fails if the name is absent or ambiguous.
fn one(app: &SheetsApp, label: &str) -> ElementHandle {
    let found: Vec<_> = ElementHandle::find_by_accessible_label(app, label).collect();
    assert_eq!(found.len(), 1, "expected exactly one element named {label}");
    found.into_iter().next().expect("checked len == 1")
}

/// A caption, matched by its text role so a control with the same name is not counted.
fn caption(app: &SheetsApp, label: &str) -> ElementHandle {
    let found: Vec<_> = ElementHandle::find_by_accessible_label(app, label)
        .filter(|e| e.accessible_role() == Some(AccessibleRole::Text))
        .collect();
    assert_eq!(found.len(), 1, "expected exactly one caption named {label}");
    found.into_iter().next().expect("checked len == 1")
}

fn render_format_tab(width: u32, height: u32, scale: f32) -> SheetsApp {
    set_platform();
    let app = SheetsApp::new().expect("create SheetsApp");
    app.window().set_size(PhysicalSize::new(width, height));
    app.set_template_text_scale(scale);
    app.set_show_inspector(true);
    app.set_inspector_tab(1);
    let _ = snapshot_component(&app, width as f32, height as f32, 1.0)
        .expect("render Format inspector");
    app
}

/// The seven border presets sit under Borders & Fill, between the fill swatches and
/// Conditional Formatting, on full-width rows that stay inside the panel at 2x text.
#[test]
fn border_presets_are_grouped_under_borders_and_fill_and_fit_the_panel() {
    for scale in [1.0f32, 2.0] {
        let app = render_format_tab(1440, 2000, scale);
        let panel = ElementHandle::find_by_element_id(&app, "SheetsApp::inspector-panel")
            .next()
            .expect("inspector panel");
        let panel_right = panel.absolute_position().x + panel.size().width;
        let y_of = |label: &str| caption(&app, label).absolute_position().y;
        let borders = y_of("Borders & Fill");
        let fill = one(&app, "Fill red").absolute_position().y;
        let conditional = y_of("Conditional Formatting");
        assert!(
            ElementHandle::find_by_accessible_label(&app, "Bot")
                .next()
                .is_none(),
            "the abbreviation Bot must not label a border preset"
        );
        for label in ["All", "Outer", "Top", "Bottom", "Left", "Right", "None"] {
            // "Left" also names an alignment choice, so only the button inside the
            // Borders & Fill band counts as the preset.
            let found: Vec<_> = ElementHandle::find_by_accessible_label(&app, label)
                .filter(|e| e.accessible_role() == Some(AccessibleRole::Button))
                .filter(|e| {
                    e.absolute_position().y > borders && e.absolute_position().y < conditional
                })
                .collect();
            assert_eq!(
                found.len(),
                1,
                "one {label} border preset under Borders & Fill"
            );
            let preset = found.into_iter().next().expect("checked len == 1");
            let pos = preset.absolute_position();
            let size = preset.size();
            assert!(
                pos.y > borders && pos.y < conditional && pos.y > fill,
                "{label} preset must sit under Borders & Fill and above Conditional Formatting (scale {scale})"
            );
            assert!(
                pos.x >= panel.absolute_position().x && pos.x + size.width <= panel_right - 15.0,
                "{label} preset must stay inside the panel padding at {scale}x (x {} + w {} > panel right {panel_right})",
                pos.x,
                size.width
            );
        }
    }
}

/// Every labelled row puts its caption above its control, starting at the same edge,
/// at both text scales: one label placement for the whole panel.
#[test]
fn every_labelled_row_puts_its_caption_above_its_control() {
    let pairs = [
        ("Font size", "Font size in points"),
        ("Decimals", "Decimals count"),
        ("Row height", "Selected row height"),
        ("Column width", "Selected column width"),
        ("Selection", "Selected range"),
        ("Value", "Displayed value"),
        ("Formula", "Raw formula"),
    ];
    for scale in [1.0f32, 2.0] {
        let app = render_format_tab(1280, 2000, scale);
        for (name, control) in pairs {
            let label = caption(&app, name);
            let field = one(&app, control);
            // A field's text input sits 8 px inside its outline, so its edge is
            // compared with that inset allowed for.
            let (l, f) = (label.absolute_position(), field.absolute_position());
            assert!(
                l.y + label.size().height <= f.y + 1.0,
                "{name} must sit above {control} at {scale}x ({} + {} > {})",
                l.y,
                label.size().height,
                f.y
            );
            assert!(
                (l.x - f.x).abs() <= 9.0,
                "{name} must start at the same edge as {control} at {scale}x ({} vs {})",
                l.x,
                f.x
            );
        }
    }
}

/// Each stepper reads field, then minus, then plus: one button order across the panel.
#[test]
fn stepper_buttons_read_minus_then_plus_after_their_field() {
    for scale in [1.0f32, 2.0] {
        let app = render_format_tab(1280, 2000, scale);
        let steppers = [
            (
                "Decimals count",
                "Decrease displayed decimal places",
                "Increase displayed decimal places",
            ),
            (
                "Font size in points",
                "Decrease selected cell font size",
                "Increase selected cell font size",
            ),
            (
                "Selected row height",
                "Decrease selected row height",
                "Increase selected row height",
            ),
        ];
        for (field, minus, plus) in steppers {
            let field_x = one(&app, field).absolute_position().x;
            let minus_x = one(&app, minus).absolute_position().x;
            let plus_x = one(&app, plus).absolute_position().x;
            assert!(
                field_x < minus_x && minus_x < plus_x,
                "{field}: field, minus and plus must read left to right at {scale}x ({field_x}, {minus_x}, {plus_x})"
            );
        }
    }
}

/// The Data Validation heading keeps the panel width, and its Configure control sits
/// on its own row below, so the heading never elides at 2x text.
#[test]
fn data_validation_heading_is_not_elided_by_its_configure_control() {
    let app = render_format_tab(1440, 2000, 2.0);
    let heading = caption(&app, "Data Validation");
    let configure = ElementHandle::find_by_accessible_label(&app, "Configure")
        .find(|e| e.accessible_role() == Some(AccessibleRole::Button))
        .expect("Configure button");
    let heading_bottom = heading.absolute_position().y + heading.size().height;
    assert!(
        configure.absolute_position().y >= heading_bottom - 1.0,
        "Configure must sit below the Data Validation heading, not beside it at 2x text"
    );
}
