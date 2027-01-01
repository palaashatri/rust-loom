use super::*;
use i_slint_backend_testing::{AccessibleRole, ElementHandle};
use loom_desktop::{MenuItem, ScriptedFileDialogs};

fn scripted_state() -> GuiState {
    new_gui_state(
        PhotoSession::new(blank_canvas().expect("blank canvas")),
        None,
        Rc::new(ScriptedFileDialogs::new(
            [
                Some(PathBuf::from("opened.loomphoto")),
                Some(PathBuf::from("source.png")),
            ],
            [
                Some(PathBuf::from("saved")),
                Some(PathBuf::from("exported")),
                Some(PathBuf::from("exported-jpeg")),
            ],
        )),
    )
    .expect("state")
}

#[test]
fn responsive_policy_transition_probes_are_exact() {
    set_platform();
    let app = PhotoApp::new().expect("create PhotoApp");
    let expected = [
        (1179, true, true, false, true),
        (1180, false, true, true, false),
        (1279, false, true, true, false),
        (1280, false, true, true, false),
        (1319, false, true, true, false),
        (1320, false, false, true, false),
    ];
    for (width, icon_only, overflow, labeled, inspector_action_labeled) in expected {
        assert_eq!(
            responsive_toolbar_state(&app, width),
            ResponsiveToolbarState {
                icon_only,
                overflow,
                labeled,
                inspector_action_labeled,
            }
        );
        configure_responsive_width(&app, width);
        assert_eq!(app.get_icon_only_toolbar(), icon_only);
        assert_eq!(app.get_overflow_toolbar(), overflow);
        assert_eq!(app.get_labeled_toolbar(), labeled);
        assert_eq!(app.get_inspector_action_labeled(), inspector_action_labeled);
    }
}

#[test]
fn responsive_breakpoints_compare_base_width_at_enlarged_text() {
    set_platform();
    let app = PhotoApp::new().expect("create PhotoApp");
    Theme::get(&app).set_text_scale(2.0);
    // 1400 px at 2.0 text scale is 700 base px: the compact breakpoints apply.
    assert_eq!(
        responsive_toolbar_state(&app, 1400),
        ResponsiveToolbarState {
            icon_only: true,
            overflow: true,
            labeled: false,
            inspector_action_labeled: true,
        }
    );
    configure_responsive_width(&app, 1400);
    assert!(app.get_icon_only_toolbar());
    assert!(app.get_overflow_toolbar());
    // 2640 px at 2.0 text scale is exactly the 1320 base px overflow probe.
    assert_eq!(
        responsive_toolbar_state(&app, 2640),
        ResponsiveToolbarState {
            icon_only: false,
            overflow: false,
            labeled: true,
            inspector_action_labeled: false,
        }
    );
    Theme::get(&app).set_text_scale(1.0);
}

#[test]
fn headless_layout_applies_text_scale_before_the_breakpoints() {
    set_platform();
    let app = PhotoApp::new().expect("create PhotoApp");
    configure_scaled_layout(&app, Some(2.0), (1400, 800));
    assert!(app.get_overflow_toolbar());
    assert!(app.get_icon_only_toolbar());
    Theme::get(&app).set_text_scale(1.0);
}

/// Buttons and switches in the Format inspector column (its 300 px strip at
/// the window's right edge), including content scrolled out of view.
fn inspector_controls(
    app: &PhotoApp,
    window_width: f32,
    inspector_width: f32,
) -> Vec<ElementHandle> {
    let inspector_left = window_width - inspector_width;
    photo_window_root(app)
        .query_descendants()
        .find_all()
        .into_iter()
        .filter(|el| {
            matches!(
                el.accessible_role(),
                Some(AccessibleRole::Button | AccessibleRole::Switch)
            )
        })
        .filter(|el| el.absolute_position().x >= inspector_left - 1.0)
        .collect()
}

fn accessible_name_of(el: &ElementHandle) -> String {
    el.accessible_label()
        .map(|label| label.to_string())
        .unwrap_or_default()
}

/// Regression for issue #256 and its follow-up: at enlarged text every button
/// and switch in the Format inspector must end inside a 1400 px window on all four tabs,
/// and each tab button must report whether it is the selected tab.
#[test]
fn format_inspector_buttons_stay_inside_window_at_enlarged_text() {
    set_platform();
    const WIDTH: f32 = 1400.0;
    const HEIGHT: f32 = 800.0;
    const INSPECTOR_WIDTH: f32 = 300.0;
    const TABS: [&str; 4] = ["Color", "Arrange", "Export", "Effects"];
    let app = PhotoApp::new().expect("create PhotoApp");
    let state = Rc::new(scripted_state());

    for scale in [1.5_f32, 2.0] {
        configure_scaled_layout(&app, Some(scale), (WIDTH as u32, HEIGHT as u32));
        refresh_photo_with_state(&app, &state).expect("initial refresh");
        for tab in 0..TABS.len() {
            app.set_inspector_tab(tab as i32);
            snapshot_component(&app, WIDTH, HEIGHT, 1.0).expect("render Format inspector");

            let buttons = inspector_controls(&app, WIDTH, INSPECTOR_WIDTH);
            assert!(
                buttons.len() > 8,
                "scale {scale}, tab {tab}: walk must reach the inspector buttons, saw {}",
                buttons.len()
            );
            for button in &buttons {
                let right = button.absolute_position().x + button.size().width;
                assert!(
                    right <= WIDTH,
                    "scale {scale}, tab {tab}: {:?} runs past the window edge: right={right}",
                    accessible_name_of(button)
                );
            }

            for (index, name) in TABS.iter().enumerate() {
                let matches: Vec<_> = buttons
                    .iter()
                    .filter(|button| accessible_name_of(button) == *name)
                    .collect();
                assert_eq!(
                    matches.len(),
                    1,
                    "scale {scale}: expected one {name:?} tab button"
                );
                assert_eq!(
                    matches[0].accessible_checked(),
                    Some(index == tab),
                    "scale {scale}: {name:?} tab checked state while tab {tab} is selected"
                );
            }
        }
    }
    Theme::get(&app).set_text_scale(1.0);
}

#[test]
fn dialog_requests_keep_projects_imports_and_exports_separate() {
    let state = scripted_state();
    let project = open_project_request(&state);
    let import = import_image_request(&state);
    let save = save_project_request(&state);
    let png = export_request(&state, ExportKind::Png);
    let jpeg = export_request(&state, ExportKind::Jpeg);

    assert_eq!(project.filters[0].extensions, vec!["loomphoto".to_string()]);
    assert_eq!(
        import.filters[0].extensions,
        vec!["png".to_string(), "jpg".to_string(), "jpeg".to_string()]
    );
    assert_eq!(save.suggested_name.as_deref(), Some(SAVE_FILENAME));
    assert_eq!(png.filters[0].extensions, vec!["png".to_string()]);
    assert_eq!(
        jpeg.filters[0].extensions,
        vec!["jpg".to_string(), "jpeg".to_string()]
    );
}

#[test]
fn scripted_dialog_backend_drives_all_photo_file_operations() {
    let state = scripted_state();
    assert_eq!(
        state
            .dialogs
            .open_file(&open_project_request(&state))
            .expect("project picker"),
        Some(PathBuf::from("opened.loomphoto"))
    );
    assert_eq!(
        state
            .dialogs
            .open_file(&import_image_request(&state))
            .expect("import picker"),
        Some(PathBuf::from("source.png"))
    );
    assert_eq!(
        state
            .dialogs
            .save_file(&save_project_request(&state))
            .expect("save picker"),
        Some(PathBuf::from("saved"))
    );
    assert_eq!(
        state
            .dialogs
            .save_file(&export_request(&state, ExportKind::Png))
            .expect("png picker"),
        Some(PathBuf::from("exported"))
    );
    assert_eq!(
        state
            .dialogs
            .save_file(&export_request(&state, ExportKind::Jpeg))
            .expect("jpeg picker"),
        Some(PathBuf::from("exported-jpeg"))
    );
}

#[test]
fn imported_rasters_never_become_project_save_paths() {
    assert!(is_native_project(Path::new("project.loomphoto")));
    assert!(!is_native_project(Path::new("source.png")));
    assert_eq!(
        ensure_extension(PathBuf::from("project"), "loomphoto"),
        PathBuf::from("project.loomphoto")
    );
    assert_eq!(
        ensure_extension(PathBuf::from("already.jpeg"), "jpg"),
        PathBuf::from("already.jpeg")
    );
}

#[test]
fn pan_tool_is_a_viewport_mode_separate_from_brush() {
    assert_eq!(photo_tool_state("Pan"), (0, true));
    assert_eq!(photo_tool_state("brush"), (1, false));
    assert_eq!(photo_tool_state("WAND"), (2, false));
    assert_eq!(photo_tool_state("unknown"), (0, false));
}

#[test]
fn imported_raster_canvas_preserves_payload_identity_through_reopen() {
    let path =
        std::env::temp_dir().join(format!("loom-photo-import-test-{}.png", std::process::id()));
    let source = sample_raster_payload().expect("sample payload");
    std::fs::write(&path, source).expect("write sample payload");
    let (canvas, _) = load_raster_canvas(&path).expect("decode imported raster");
    let layer = canvas.document.active_layer().expect("imported layer");
    assert!(layer.id.starts_with("layer-imported-"));
    assert_eq!(
        layer.source_digest,
        canvas.layer_image(&layer.id).map(RgbaImage::pixel_digest)
    );
    assert_eq!(canvas.pixel_payload_count(), 1);

    let bytes = save_photo_canvas(&canvas).expect("save imported canvas");
    let reopened = load_photo_canvas(&bytes).expect("reopen imported canvas");
    let reopened_layer = reopened.document.active_layer().expect("reopened layer");
    assert_eq!(reopened_layer.id, layer.id);
    assert_eq!(reopened_layer.source_digest, layer.source_digest);
    assert_eq!(reopened.pixel_payload_count(), 1);
    assert_eq!(
        reopened
            .layer_image(&reopened_layer.id)
            .map(RgbaImage::pixel_digest),
        canvas.layer_image(&layer.id).map(RgbaImage::pixel_digest)
    );
    let _ = std::fs::remove_file(path);
}

#[test]
fn transformed_layer_crop_callback_maps_document_selection_to_source_pixels() {
    set_platform();
    let app = PhotoApp::new().expect("create PhotoApp");
    let document = PhotoDocument::new("crop-callback", "Crop Callback", 4, 1);
    let mut canvas = PhotoCanvas::new(document).expect("create canvas");
    let mut source = RgbaImage::transparent(4, 1).expect("source image");
    source.set_pixel(0, 0, [255, 0, 0, 255]);
    source.set_pixel(1, 0, [0, 255, 0, 255]);
    source.set_pixel(2, 0, [0, 0, 255, 255]);
    source.set_pixel(3, 0, [255, 255, 255, 255]);
    canvas
        .set_layer_image("layer-bg", source)
        .expect("attach source image");
    let state = Rc::new(
        new_gui_state(
            PhotoSession::new(canvas),
            None,
            Rc::new(ScriptedFileDialogs::new(
                std::iter::empty::<Option<PathBuf>>(),
                std::iter::empty::<Option<PathBuf>>(),
            )),
        )
        .expect("create state"),
    );
    wire_transform_callback(&app, &state);
    wire_selection_callbacks(&app, &state);
    refresh_photo_with_state(&app, &state).expect("initial refresh");

    app.invoke_layer_transform_changed(1.0, 0.0, 100.0, 100.0, 0.0);
    state
        .session
        .borrow_mut()
        .set_selection(Some(Rect::new(1.0, 0.0, 1.0, 1.0)))
        .expect("set document selection");
    refresh_photo_with_state(&app, &state).expect("refresh selection");

    app.invoke_crop_active_layer_to_selection();
    assert_eq!(
        state.session.borrow().canvas.document.layers[0].crop,
        Some(Rect::new(0.0, 0.0, 1.0, 1.0))
    );
    let composite = state
        .session
        .borrow()
        .canvas
        .composite()
        .expect("composite cropped layer");
    assert_eq!(composite.pixel(0, 0), Some([0, 0, 0, 0]));
    assert_eq!(composite.pixel(1, 0), Some([255, 0, 0, 255]));
    assert_eq!(composite.pixel(2, 0), Some([0, 0, 0, 0]));
}

#[test]
fn layer_bounds_selection_is_disabled_without_a_pixel_payload() {
    set_platform();
    let app = PhotoApp::new().expect("create PhotoApp");
    let document = PhotoDocument::new("no-payload", "No Payload", 4, 1);
    let state = Rc::new(
        new_gui_state(
            PhotoSession::new(PhotoCanvas::new(document).expect("create canvas")),
            None,
            Rc::new(ScriptedFileDialogs::new(
                std::iter::empty::<Option<PathBuf>>(),
                std::iter::empty::<Option<PathBuf>>(),
            )),
        )
        .expect("create state"),
    );
    wire_selection_callbacks(&app, &state);
    refresh_photo_with_state(&app, &state).expect("initial refresh");

    assert!(!app.get_has_selected_layer_bounds());
    assert_eq!(state.session.borrow().canvas.document.selection, None);
    app.invoke_select_layer_bounds();
    assert!(!app.get_has_selected_layer_bounds());
    assert_eq!(state.session.borrow().canvas.document.selection, None);
    assert!(app
        .get_status_left()
        .as_str()
        .contains("Selection failed: selected layer has no visible bounds"));
    assert!(!state.session.borrow().can_undo());
}

#[test]
fn inspector_scroll_state_accepts_lower_content_positions() {
    set_platform();
    let app = PhotoApp::new().expect("create PhotoApp");
    configure_responsive_layout(&app, (1280, 800));
    let state = Rc::new(scripted_state());
    refresh_photo_with_state(&app, &state).expect("initial refresh");

    app.set_inspector_scroll_y(-460.0);
    assert_eq!(app.get_inspector_scroll_y(), -460.0);
    app.set_inspector_scroll_y(0.0);
    assert_eq!(app.get_inspector_scroll_y(), 0.0);
}

#[test]
fn inspector_tab_change_clamps_scroll_for_shorter_content() {
    set_platform();
    let app = PhotoApp::new().expect("create PhotoApp");
    configure_responsive_layout(&app, (1280, 800));
    let state = Rc::new(scripted_state());
    refresh_photo_with_state(&app, &state).expect("initial refresh");

    app.set_inspector_tab(0);
    app.set_inspector_scroll_y(-460.0);
    assert_eq!(app.get_inspector_scroll_y(), -460.0);

    app.set_inspector_tab(1);
    snapshot_component(&app, 1280.0, 800.0, 1.0).expect("render Layers tab");
    assert_eq!(app.get_inspector_scroll_y(), 0.0);
    app.set_inspector_tab(2);
    snapshot_component(&app, 1280.0, 800.0, 1.0).expect("render Export tab");
    assert_eq!(app.get_inspector_scroll_y(), 0.0);
}

#[test]
fn photo_edit_callbacks_mutate_selection_transform_crop_and_adjustment() {
    set_platform();
    let app = PhotoApp::new().expect("create PhotoApp");
    let state = Rc::new(scripted_state());
    wire_transform_callback(&app, &state);
    wire_selection_callbacks(&app, &state);
    wire_add_adjustment_callback(&app, &state);
    wire_adjustment_callbacks(&app, &state);
    refresh_photo_with_state(&app, &state).expect("initial refresh");

    app.invoke_layer_transform_changed(12.0, 8.0, 125.0, 100.0, 4.0);
    let transformed = state.session.borrow().canvas.document.layers[0].transform;
    assert_eq!(transformed.tx, 12.0);
    assert_eq!(transformed.ty, 8.0);
    assert!(state.session.borrow().can_undo());

    app.invoke_select_layer_bounds();
    assert!(state.session.borrow().canvas.document.selection.is_some());
    app.invoke_crop_to_selection();
    assert!(state.session.borrow().canvas.document.crop.is_some());
    app.invoke_add_adjustment();
    assert_eq!(
        state
            .session
            .borrow()
            .canvas
            .document
            .active_layer()
            .and_then(|layer| layer.adjustment_type.as_deref()),
        Some("brightness")
    );
    app.invoke_brightness_changed(25.0);
    assert!(
        (adjustment_value(&state.session.borrow().canvas.document, "brightness") - 0.25).abs()
            < 0.001
    );

    assert!(state.session.borrow_mut().undo());
    assert!(adjustment_value(&state.session.borrow().canvas.document, "brightness").abs() < 0.001);
    let bytes = save_photo_canvas(&state.session.borrow().canvas).expect("save edits");
    let reopened = load_photo_canvas(&bytes).expect("reopen edits");
    assert_eq!(
        reopened.document.layers[0].transform,
        state.session.borrow().canvas.document.layers[0].transform
    );
    assert_eq!(
        reopened.document.selection,
        state.session.borrow().canvas.document.selection
    );
    assert_eq!(
        reopened.document.crop,
        state.session.borrow().canvas.document.crop
    );
}

#[test]
fn adjustment_callbacks_are_scoped_to_the_active_adjustment_layer() {
    set_platform();
    let app = PhotoApp::new().expect("create PhotoApp");
    let state = Rc::new(scripted_state());
    {
        let mut session = state.session.borrow_mut();
        session.add_adjustment("brightness", "Brightness", "brightness", 0.0);
        session.add_adjustment("contrast", "Contrast", "contrast", 0.0);
        assert!(session.canvas.document.select_layer(1));
    }
    wire_adjustment_callbacks(&app, &state);
    refresh_photo_with_state(&app, &state).expect("initial refresh");
    assert!(app.get_brightness_enabled());
    assert!(!app.get_contrast_enabled());
    app.invoke_brightness_changed(40.0);
    assert!(
        (state.session.borrow().canvas.document.layers[1].adjustment_value - 0.4).abs() < 0.001
    );

    state.session.borrow_mut().canvas.document.select_layer(2);
    refresh_photo_with_state(&app, &state).expect("contrast refresh");
    assert!(!app.get_brightness_enabled());
    assert!(app.get_contrast_enabled());
    app.invoke_brightness_changed(90.0);
    assert!(
        (state.session.borrow().canvas.document.layers[1].adjustment_value - 0.4).abs() < 0.001
    );
    app.invoke_contrast_changed(-30.0);
    assert!(
        (state.session.borrow().canvas.document.layers[2].adjustment_value + 0.3).abs() < 0.001
    );
}

#[test]
fn photo_menu_uses_canonical_commands_and_disables_unhandled_items() {
    set_platform();
    let app = PhotoApp::new().expect("create PhotoApp");
    let menu = build_photo_menu_bar(&app);

    for id in [
        "file.new",
        "file.open",
        "file.save",
        "file.save_as",
        "file.import_image",
        "file.export_png",
        "file.export_jpeg",
        "edit.undo",
        "edit.redo",
        "layer.new",
        "layer.adjustment",
        "layer.delete",
        "layer.move_up",
        "layer.move_down",
        "view.inspector",
        "app.palette",
    ] {
        assert!(
            menu.find_item(id).is_some(),
            "missing Photo menu command {id}"
        );
    }
    for id in ["edit.cut", "edit.copy", "edit.paste"] {
        if let Some(item) = menu.find_item(id) {
            assert!(
                !item.is_enabled(),
                "unhandled Photo command {id} must be disabled"
            );
        }
    }
    for id in [
        "edit.select_all",
        "view.zoom_in",
        "view.zoom_out",
        "view.zoom_actual",
        "layer.duplicate",
    ] {
        let item = menu
            .find_item(id)
            .unwrap_or_else(|| panic!("missing Photo command {id}"));
        assert!(
            item.is_enabled(),
            "handled Photo command {id} must be enabled"
        );
    }
}

#[test]
fn photo_help_menu_is_enabled_and_projected_into_local_menu() {
    set_platform();
    let app = PhotoApp::new().expect("create PhotoApp");
    let menu = build_photo_menu_bar(&app);

    assert!(
        menu.menus.iter().any(|m| m.title == "Help"),
        "Photo menu bar must have a Help menu"
    );
    for id in ["help.welcome_guide", "help.shortcuts", "help.about"] {
        let item = menu
            .find_item(id)
            .unwrap_or_else(|| panic!("missing Photo Help command {id}"));
        assert!(
            item.is_enabled(),
            "handled Photo Help command {id} must be enabled"
        );
    }
    for id in ["help.documentation", "help.feedback"] {
        if let Some(item) = menu.find_item(id) {
            assert!(
                !item.is_enabled(),
                "unwired Photo Help command {id} must stay disabled"
            );
        }
    }

    // The in-window (Linux/Windows) menu is projected from the same installed
    // bar, so Help must appear there too with only the wired entries enabled.
    let state = scripted_state();
    let service = NativeMenuBar::new();
    service.install_menu_bar(&menu).expect("install menu");
    sync_menu_state(&service, &app, &state);

    let labels: Vec<String> = (0..app.get_local_menu_labels().row_count())
        .filter_map(|i| app.get_local_menu_labels().row_data(i))
        .map(|label| label.to_string())
        .collect();
    let help_index = labels
        .iter()
        .position(|label| label == "Help")
        .expect("local menu must expose Help");
    let help_items: Vec<String> = (0..app.get_local_menu_items().row_count())
        .filter_map(|i| app.get_local_menu_items().row_data(i))
        .filter(|item| item.menu_index == help_index as i32 && !item.separator)
        .map(|item| {
            assert!(
                item.enabled,
                "local Help entry {} must be enabled",
                item.command_id
            );
            item.command_id.to_string()
        })
        .collect();
    assert_eq!(
        help_items,
        ["help.welcome_guide", "help.shortcuts", "help.about"],
        "local Help menu must list exactly the wired entries"
    );
}

#[test]
fn about_modal_owns_keyboard_and_card_clicks_do_not_dismiss_it() {
    use slint::platform::{Key, WindowEvent};
    set_platform();
    let app = PhotoApp::new().expect("create PhotoApp");
    let press = |key: Key| {
        let text = slint::SharedString::from(key);
        app.window()
            .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
        app.window()
            .dispatch_event(WindowEvent::KeyReleased { text });
    };
    let click = |x: f32, y: f32| {
        let position = slint::LogicalPosition::new(x, y);
        app.window().dispatch_event(WindowEvent::PointerPressed {
            position,
            button: slint::platform::PointerEventButton::Left,
        });
        app.window().dispatch_event(WindowEvent::PointerReleased {
            position,
            button: slint::platform::PointerEventButton::Left,
        });
    };
    let _ = loom_test_support::capture::snapshot_component(&app, 1280.0, 800.0, 1.0)
        .expect("render PhotoApp");
    assert!(dispatch_command(&app, "help.about"));
    let about = app.global::<PhotoAboutState>();
    assert!(about.get_open());
    // Clicking the card itself (centre of the window) must not dismiss.
    click(640.0, 400.0);
    assert!(about.get_open(), "card click must not dismiss About");
    // Escape dismisses About instead of reaching the canvas behind it.
    press(Key::Escape);
    assert!(!about.get_open(), "Escape must dismiss About");
    // Backdrop click still dismisses.
    assert!(dispatch_command(&app, "help.about"));
    click(8.0, 8.0);
    assert!(!about.get_open(), "backdrop click must dismiss About");
}

#[test]
fn photo_help_dispatch_opens_welcome_about_and_shortcuts_palette() {
    set_platform();
    let app = PhotoApp::new().expect("create PhotoApp");

    assert!(!app.global::<PhotoWelcomeGuideState>().get_open());
    assert!(dispatch_command(&app, "help.welcome_guide"));
    assert!(
        app.global::<PhotoWelcomeGuideState>().get_open(),
        "help.welcome_guide must open the welcome guide"
    );

    assert!(!app.global::<PhotoAboutState>().get_open());
    assert!(dispatch_command(&app, "help.about"));
    let about = app.global::<PhotoAboutState>();
    assert!(about.get_open(), "help.about must open the about dialog");
    assert!(
        !about.get_version().as_str().is_empty(),
        "help.about must present the app version"
    );

    assert!(!app.get_palette_open());
    assert!(dispatch_command(&app, "help.shortcuts"));
    assert!(
        app.get_palette_open(),
        "help.shortcuts must open the command palette"
    );
}

#[test]
fn photo_menu_projection_tracks_history_layer_boundaries_and_inspector() {
    set_platform();
    let app = PhotoApp::new().expect("create PhotoApp");
    configure_responsive_layout(&app, (1280, 800));
    let state = scripted_state();
    let menu = NativeMenuBar::new();
    menu.install_menu_bar(&build_photo_menu_bar(&app))
        .expect("install menu");

    sync_menu_state(&menu, &app, &state);
    let installed = menu.installed_menu_bar().expect("installed menu");
    assert!(matches!(
        installed.find_item("edit.undo"),
        Some(MenuItem::Action { enabled: false, .. })
    ));
    assert!(matches!(
        installed.find_item("edit.redo"),
        Some(MenuItem::Action { enabled: false, .. })
    ));
    assert!(matches!(
        installed.find_item("layer.delete"),
        Some(MenuItem::Action { enabled: false, .. })
    ));
    assert!(matches!(
        installed.find_item("layer.move_up"),
        Some(MenuItem::Action { enabled: false, .. })
    ));
    assert!(matches!(
        installed.find_item("layer.move_down"),
        Some(MenuItem::Action { enabled: false, .. })
    ));
    assert!(matches!(
        installed.find_item("view.inspector"),
        Some(MenuItem::Check {
            checked,
            enabled: true,
            ..
        }) if *checked == app.get_show_inspector()
    ));

    state
        .session
        .borrow_mut()
        .add_pixel_layer("layer-2", "Pixel Layer 2");
    sync_menu_state(&menu, &app, &state);
    let installed = menu.installed_menu_bar().expect("installed menu");
    assert!(matches!(
        installed.find_item("layer.delete"),
        Some(MenuItem::Action { enabled: true, .. })
    ));
    assert!(matches!(
        installed.find_item("layer.move_up"),
        Some(MenuItem::Action { enabled: false, .. })
    ));
    assert!(matches!(
        installed.find_item("layer.move_down"),
        Some(MenuItem::Action { enabled: true, .. })
    ));

    state.session.borrow_mut().canvas.document.select_layer(0);
    sync_menu_state(&menu, &app, &state);
    let installed = menu.installed_menu_bar().expect("installed menu");
    assert!(matches!(
        installed.find_item("layer.move_up"),
        Some(MenuItem::Action { enabled: true, .. })
    ));
    assert!(matches!(
        installed.find_item("layer.move_down"),
        Some(MenuItem::Action { enabled: false, .. })
    ));

    app.set_show_inspector(false);
    sync_menu_state(&menu, &app, &state);
    assert!(matches!(
        menu.installed_menu_bar()
            .and_then(|bar| bar.find_item("view.inspector").cloned()),
        Some(MenuItem::Check {
            checked: false,
            enabled: true,
            ..
        })
    ));
}

#[test]
fn photo_menu_sink_preserves_source_mutates_once_and_guards_boundaries() {
    set_platform();
    let app = PhotoApp::new().expect("create PhotoApp");
    let state = Rc::new(scripted_state());
    let menu = Rc::new(NativeMenuBar::new());
    menu.install_menu_bar(&build_photo_menu_bar(&app))
        .expect("install menu");

    wire_add_layer_callback(&app, &state);
    wire_move_layer_callback(&app, &state);
    let app_ref = app.as_weak();
    let observed_source = std::sync::Arc::new(std::sync::Mutex::new(None));
    let observed_source_ref = observed_source.clone();
    menu.register_action_sink(std::sync::Arc::new(
        move |action: loom_desktop::CommandAction| {
            *observed_source_ref.lock().expect("source lock") = Some(action.source);
            let app = app_ref.upgrade().ok_or_else(|| {
                loom_desktop::DesktopError::InvalidRequest("Photo app was dropped".into())
            })?;
            if dispatch_command(&app, &action.id) {
                Ok(())
            } else {
                Err(loom_desktop::DesktopError::InvalidRequest(format!(
                    "unsupported Photo menu command {}",
                    action.id
                )))
            }
        },
    ))
    .expect("register sink");

    sync_menu_state(&menu, &app, &state);
    let before = state.session.borrow().canvas.document.layers.len();
    menu.dispatch_action_from("layer.new", loom_desktop::CommandSource::Menu)
        .expect("enabled layer.new");
    assert_eq!(
        state.session.borrow().canvas.document.layers.len(),
        before + 1
    );
    assert_eq!(
        *observed_source.lock().expect("source lock"),
        Some(loom_desktop::CommandSource::Menu)
    );

    state.session.borrow_mut().canvas.document.select_layer(0);
    sync_menu_state(&menu, &app, &state);
    let order_before = state
        .session
        .borrow()
        .canvas
        .document
        .layers
        .iter()
        .map(|layer| layer.id.clone())
        .collect::<Vec<_>>();
    assert_eq!(order_before, vec!["layer-bg", "layer-2"]);
    menu.dispatch_action_from("layer.move_up", loom_desktop::CommandSource::Menu)
        .expect("enabled layer.move_up");
    let session = state.session.borrow();
    assert_eq!(session.canvas.document.active_layer_index, 1);
    assert_eq!(
        session
            .canvas
            .document
            .layers
            .iter()
            .map(|layer| layer.id.as_str())
            .collect::<Vec<_>>(),
        vec!["layer-2", "layer-bg"]
    );
    drop(session);

    *state.session.borrow_mut() = PhotoSession::new(blank_canvas().expect("blank canvas"));
    sync_menu_state(&menu, &app, &state);
    let before = state.session.borrow().canvas.document.layers.len();
    assert!(menu
        .dispatch_action_from("layer.delete", loom_desktop::CommandSource::Menu)
        .is_err());
    assert_eq!(
        state.session.borrow().canvas.document.layers.len(),
        before,
        "one-layer delete stays unchanged"
    );
    assert!(menu
        .dispatch_action_from("layer.move_up", loom_desktop::CommandSource::Menu)
        .is_err());
    assert!(menu
        .dispatch_action_from("layer.move_down", loom_desktop::CommandSource::Menu)
        .is_err());
    assert_eq!(
        state.session.borrow().canvas.document.active_layer_index,
        0,
        "one-layer move boundaries stay unchanged"
    );
}

#[test]
fn photo_toolbar_inspector_toggle_reprojects_checked_state() {
    set_platform();
    let app = PhotoApp::new().expect("create PhotoApp");
    configure_responsive_layout(&app, (1280, 800));
    let menu = Rc::new(NativeMenuBar::new());
    menu.install_menu_bar(&build_photo_menu_bar(&app))
        .expect("install menu");
    let mut gui_state = scripted_state();
    gui_state.menu_service = Some(menu.clone());
    let state = Rc::new(gui_state);
    wire_inspector_callback(&app, &state);
    sync_menu_state(&menu, &app, &state);
    assert!(app.get_show_inspector());

    app.invoke_toggle_inspector();

    assert!(!app.get_show_inspector());
    assert!(matches!(
        menu.installed_menu_bar()
            .and_then(|bar| bar.find_item("view.inspector").cloned()),
        Some(MenuItem::Check {
            checked: false,
            enabled: true,
            ..
        })
    ));
}

#[test]
fn photo_palette_move_commands_follow_layer_boundaries() {
    set_platform();
    let app = PhotoApp::new().expect("create PhotoApp");
    let state = scripted_state();

    let has_command = |id: &str| master_palette(&app).iter().any(|command| command.id == id);

    refresh_photo(&app, &state.session.borrow()).expect("refresh first layer");
    assert!(!app.get_can_move_up());
    assert!(!app.get_can_move_down());
    assert!(!has_command("photo.layer.move-up"));
    assert!(!has_command("photo.layer.move-down"));

    state
        .session
        .borrow_mut()
        .add_pixel_layer("layer-2", "Pixel Layer 2");
    refresh_photo(&app, &state.session.borrow()).expect("refresh last layer");
    assert!(!app.get_can_move_up());
    assert!(app.get_can_move_down());
    assert!(!has_command("photo.layer.move-up"));
    assert!(has_command("photo.layer.move-down"));

    state
        .session
        .borrow_mut()
        .add_pixel_layer("layer-3", "Pixel Layer 3");
    state.session.borrow_mut().canvas.document.select_layer(1);
    refresh_photo(&app, &state.session.borrow()).expect("refresh middle layer");
    assert!(app.get_can_move_up());
    assert!(app.get_can_move_down());
    assert!(has_command("photo.layer.move-up"));
    assert!(has_command("photo.layer.move-down"));

    state.session.borrow_mut().canvas.document.select_layer(0);
    refresh_photo(&app, &state.session.borrow()).expect("refresh first layer");
    assert!(app.get_can_move_up());
    assert!(!app.get_can_move_down());
    assert!(has_command("photo.layer.move-up"));
    assert!(!has_command("photo.layer.move-down"));
}

#[test]
fn photo_palette_invocation_uses_visible_action_after_boundary_change() {
    set_platform();
    let app = PhotoApp::new().expect("create PhotoApp");
    let state = Rc::new(scripted_state());
    wire_move_layer_callback(&app, &state);
    wire_palette(&app);

    state
        .session
        .borrow_mut()
        .add_pixel_layer("layer-2", "Pixel Layer 2");
    refresh_photo(&app, &state.session.borrow()).expect("refresh last layer");
    app.set_palette_query("move layer".into());
    rebuild_palette(&app, "move layer");
    assert_eq!(app.get_palette_commands().row_count(), 1);
    assert_eq!(
        app.get_palette_commands()
            .row_data(0)
            .expect("visible move command")
            .id,
        "photo.layer.move-down"
    );

    state.session.borrow_mut().canvas.document.select_layer(0);
    refresh_photo(&app, &state.session.borrow()).expect("refresh first layer");
    assert!(!app.get_can_move_down());
    app.invoke_palette_invoked(0);
    assert_eq!(
        state.session.borrow().canvas.document.active_layer_index,
        0,
        "stale visible move-down must not dispatch move-up"
    );
}

#[test]
fn photo_overflow_palette_exposes_zoom_and_inspector() {
    set_platform();
    let app = PhotoApp::new().expect("create PhotoApp");

    configure_responsive_width(&app, 1180);
    rebuild_palette(&app, "");
    let ids = (0..app.get_palette_commands().row_count())
        .filter_map(|index| app.get_palette_commands().row_data(index))
        .map(|item| item.id.to_string())
        .collect::<Vec<_>>();
    assert!(ids.iter().any(|id| id == "photo.zoom"));
    assert!(ids.iter().any(|id| id == "photo.inspector"));

    configure_responsive_width(&app, 1179);
    rebuild_palette(&app, "inspector");
    assert_eq!(app.get_palette_commands().row_count(), 1);
    assert_eq!(
        app.get_palette_commands()
            .row_data(0)
            .expect("compact inspector command")
            .id,
        "photo.inspector"
    );
}

#[test]
fn photo_overflow_palette_invocation_mutates_zoom_and_inspector_state() {
    set_platform();
    let app = PhotoApp::new().expect("create PhotoApp");
    configure_responsive_width(&app, 1180);
    let state = Rc::new(scripted_state());
    wire_inspector_callback(&app, &state);
    wire_palette(&app);

    app.set_zoom_value(100.0);
    app.set_palette_query("zoom".into());
    rebuild_palette(&app, "zoom");
    assert_eq!(app.get_palette_commands().row_count(), 1);
    assert_eq!(
        app.get_palette_commands()
            .row_data(0)
            .expect("zoom command")
            .id,
        "photo.zoom"
    );
    app.invoke_palette_invoked(0);
    assert_eq!(app.get_zoom_value(), 125.0);

    app.set_palette_query("inspector".into());
    rebuild_palette(&app, "inspector");
    assert_eq!(app.get_palette_commands().row_count(), 1);
    let before = app.get_show_inspector();
    app.invoke_palette_invoked(0);
    assert_ne!(app.get_show_inspector(), before);
}

#[test]
fn failed_backdrop_dependent_merge_pushes_no_undo_entry() {
    let mut document = loom_photo_core::PhotoDocument::new("merge-test", "Merge Test", 4, 4);
    document.add_layer(loom_photo_core::Layer::new_pixel("mid", "Mid"));
    document.add_layer(loom_photo_core::Layer::new_pixel("top", "Top"));
    document.layers[2].blend_mode = loom_photo_core::BlendMode::Screen;
    document.active_layer_index = 2;
    let mut session = loom_photo_core::PhotoSession::new(
        loom_photo_core::PhotoCanvas::new(document).expect("canvas"),
    );
    assert!(!session.can_undo());
    let result = crate::layer_ops::merge_down_active(&mut session);
    assert!(result.is_err(), "backdrop-dependent merge must be rejected");
    assert!(
        !session.can_undo(),
        "a rejected merge must not create an undo entry"
    );
    assert_eq!(session.canvas.document.layers.len(), 3);
}

/// The element that holds the whole window tree.
fn photo_window_root(app: &PhotoApp) -> ElementHandle {
    [
        "Rectangle",
        "PhotoApp",
        "Window",
        "VerticalLayout",
        "FocusScope",
    ]
    .iter()
    .flat_map(|name| ElementHandle::find_by_element_type_name(app, name).collect::<Vec<_>>())
    .max_by_key(|candidate| candidate.query_descendants().find_all().len())
    .expect("root element")
}

fn photo_button_labels(app: &PhotoApp) -> Vec<String> {
    photo_window_root(app)
        .query_descendants()
        .match_accessible_role(AccessibleRole::Button)
        .find_all()
        .into_iter()
        .filter_map(|el| el.accessible_label().map(|label| label.to_string()))
        .collect()
}

/// Regression for the 2026-12-11 AT-SPI walk: every icon-only toolbar and
/// tool-rail button was announced as the shared component's default name
/// "Action" because Photo set `tooltip:` without `label:` on its
/// `LoomIconButton`s. No button in the live tree may carry that generic
/// name, in the wide layout, on the Layers inspector tab, or in the
/// compact toolbar that replaces the tool rail.
#[test]
fn no_photo_icon_button_is_named_action() {
    set_platform();
    let app = PhotoApp::new().expect("create PhotoApp");
    configure_responsive_layout(&app, (1280, 800));
    let state = Rc::new(scripted_state());
    refresh_photo_with_state(&app, &state).expect("initial refresh");
    snapshot_component(&app, 1280.0, 800.0, 1.0).expect("render wide window");

    let assert_clean = |context: &str, expected: &[&str]| {
        let labels = photo_button_labels(&app);
        assert!(
            labels.len() > 10,
            "{context}: walk must reach the toolbar buttons, saw {labels:?}"
        );
        let generic = labels
            .iter()
            .filter(|label| label.as_str() == "Action")
            .count();
        assert_eq!(
            generic, 0,
            "{context}: no icon button may be named \"Action\", labels: {labels:?}"
        );
        for name in expected {
            assert!(
                labels.iter().any(|label| label == name),
                "{context}: expected a button named {name:?}, labels: {labels:?}"
            );
        }
    };

    assert_clean(
        "wide window, Color tab",
        &[
            "Select / Move (V)",
            "Marquee / Crop (M)",
            "Brush (B)",
            "Magic Wand (W)",
            "Text Tool (T)",
            "Shape Tool (U)",
            "Undo",
            "Redo",
            "Add Pixel Layer",
            "Add Adjustment Layer",
            "Duplicate Layer",
            "Delete Layer",
            "Zoom Out",
            "Zoom In",
            "Fit to Window",
        ],
    );
    let labels = photo_button_labels(&app);
    assert!(
        labels
            .iter()
            .any(|label| label.starts_with("Hide ") || label.starts_with("Show ")),
        "layer visibility buttons must name their layer, labels: {labels:?}"
    );

    app.set_inspector_tab(1);
    app.set_inspector_scroll_y(-600.0);
    snapshot_component(&app, 1280.0, 1000.0, 1.0).expect("render Layers tab");
    assert_clean(
        "wide window, Layers tab",
        &[
            "Duplicate Layer",
            "Move Layer Up",
            "Move Layer Down",
            "Delete Layer",
        ],
    );

    configure_responsive_width(&app, 1179);
    app.set_inspector_tab(0);
    snapshot_component(&app, 1024.0, 720.0, 1.0).expect("render compact window");
    assert_clean(
        "compact window",
        &["Selection Tool", "Brush Tool", "Magic Wand Tool", "Pan"],
    );
}

#[cfg(test)]
mod wave_e_tests {
    use super::*;

    #[test]
    fn compare_original_button_fits_inside_1280_window_and_png_defaults_to_72_dpi() {
        i_slint_backend_testing::init_no_event_loop();
        let app = PhotoApp::new().unwrap();
        app.window()
            .set_size(slint::LogicalSize::new(1280.0, 800.0));
        app.set_inspector_tab(0);
        let handles = i_slint_backend_testing::ElementHandle::find_by_accessible_label(
            &app,
            "Compare Original",
        )
        .collect::<Vec<_>>();
        if let Some(btn) = handles.first() {
            let pos = btn.absolute_position();
            let size = btn.size();
            assert!(
                pos.x + size.width <= 1280.0,
                "right edge={}",
                pos.x + size.width
            );
            assert!(size.width >= 100.0, "width={}", size.width);
        }

        let png_path = std::env::temp_dir().join(format!(
            "loom_photo_wave_e_72dpi_{}.png",
            std::process::id()
        ));
        let img = loom_photo_core::RgbaImage::transparent(2, 2).unwrap();
        std::fs::write(&png_path, loom_photo_core::encode_png(&img).unwrap()).unwrap();
        let (canvas, _) = crate::sample_doc::load_raster_canvas(&png_path).unwrap();
        let _ = std::fs::remove_file(&png_path);
        assert_eq!(canvas.document.dpi, 72);
    }
}

#[test]
fn title_marks_unsaved_work_and_a_slider_drag_is_bracketed() {
    use slint::platform::{PointerEventButton, WindowEvent};
    set_platform();
    let app = PhotoApp::new().expect("create PhotoApp");
    // Save writes "saved.loomphoto" into the test's working directory.
    let dir = std::env::temp_dir().join(format!("loom-photo-title-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let state = Rc::new(scripted_state());
    wire_all_callbacks(&app, &state);
    refresh_photo_with_state(&app, &state).expect("refresh");
    assert!(!app.get_document_modified());
    app.invoke_add_layer();
    assert!(app.get_document_modified());
    *state.save_path.borrow_mut() = Some(dir.join("title.loomphoto"));
    assert!(save_current_project(&app, &state, false).expect("save"));
    assert!(!app.get_document_modified());
    let _ = std::fs::remove_dir_all(&dir);

    let drags = Rc::new(std::cell::Cell::new((0, 0)));
    let studio = app.global::<PhotoStudioState>();
    let count = drags.clone();
    studio.on_slider_drag_started(move || count.set((count.get().0 + 1, count.get().1)));
    let count = drags.clone();
    studio.on_slider_drag_ended(move || count.set((count.get().0, count.get().1 + 1)));
    let _ = loom_test_support::capture::snapshot_component(&app, 1280.0, 800.0, 1.0)
        .expect("render PhotoApp");
    let slider = ElementHandle::find_by_accessible_label(&app, "Layer Opacity")
        .find(|element| element.accessible_role() == Some(AccessibleRole::Slider))
        .expect("layer opacity slider");
    let origin = slider.absolute_position();
    let size = slider.size();
    let y = origin.y + size.height / 2.0;
    let at = |fraction: f32| slint::LogicalPosition::new(origin.x + size.width * fraction, y);
    let button = PointerEventButton::Left;
    app.window().dispatch_event(WindowEvent::PointerPressed {
        position: at(0.5),
        button,
    });
    app.window()
        .dispatch_event(WindowEvent::PointerMoved { position: at(0.25) });
    app.window().dispatch_event(WindowEvent::PointerReleased {
        position: at(0.25),
        button,
    });
    assert_eq!(drags.get(), (1, 1));
}

#[test]
fn adding_an_adjustment_after_a_delete_keeps_layer_ids_unique() {
    set_platform();
    let app = PhotoApp::new().expect("create PhotoApp");
    let state = Rc::new(scripted_state());
    wire_all_callbacks(&app, &state);
    app.invoke_add_adjustment();
    app.invoke_add_adjustment();
    let first = 1;
    assert!(state.session.borrow_mut().remove_layer(first));
    app.invoke_add_adjustment();
    let session = state.session.borrow();
    let ids: std::collections::HashSet<_> = session
        .canvas
        .document
        .layers
        .iter()
        .map(|layer| layer.id.clone())
        .collect();
    assert_eq!(ids.len(), session.canvas.document.layers.len());
}
