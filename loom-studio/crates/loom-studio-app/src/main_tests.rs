use super::*;
use loom_desktop::ScriptedFileDialogs;

fn test_app_and_state(scripted: ScriptedFileDialogs) -> (StudioApp, Rc<GuiState>) {
    set_platform();
    let app = StudioApp::new().expect("create StudioApp");
    let (session, assets) = sample_session().expect("sample_session");
    let state = Rc::new(GuiState {
        saved_project: RefCell::new(session.project.clone()),
        saved_assets: RefCell::new(assets.clone()),
        assets_dirty: Cell::new(false),
        session: RefCell::new(session),
        assets: RefCell::new(assets),
        save_path: RefCell::new(None),
        dialogs: Rc::new(scripted),
        audio: RefCell::new(None),
        midi_status: RefCell::new("Test MIDI harness".into()),
        metronome_enabled: Cell::new(true),
        gesture: RefCell::new(None),
        job: RefCell::new(JobUiState::default()),
        models: StableModels::new(),
    });
    wire_application(&app, state.clone());
    refresh(&app, &state);
    (app, state)
}

#[test]
fn toggle_metronome_updates_state_and_ui() {
    let scripted = ScriptedFileDialogs::default();
    let (app, state) = test_app_and_state(scripted);
    assert!(state.metronome_enabled.get());
    assert!(app.get_metronome_on());

    app.invoke_toggle_metronome();
    assert!(!state.metronome_enabled.get());
    assert!(!app.get_metronome_on());

    app.invoke_toggle_metronome();
    assert!(state.metronome_enabled.get());
    assert!(app.get_metronome_on());
}

#[test]
fn toggle_loop_command_flips_the_loop_state() {
    // The palette and overflow menu invoke the callback without a toolbar button.
    let (app, _state) = test_app_and_state(ScriptedFileDialogs::default());
    let before = app.get_is_looping();
    app.invoke_toggle_loop();
    assert_eq!(app.get_is_looping(), !before);
    app.invoke_toggle_loop();
    assert_eq!(app.get_is_looping(), before);
}

#[test]
fn toggle_loop_chosen_in_the_overflow_palette_flips_the_loop_state() {
    // Below the measured labeled-row fit (458 px at 1.0 text scale) the toolbar
    // button is hidden; overflow opens this palette.
    let (app, _state) = test_app_and_state(ScriptedFileDialogs::default());
    wire_palette(&app);
    configure_responsive_layout(&app, 400);
    assert!(app.get_overflow_toolbar());
    let before = app.get_is_looping();
    app.invoke_open_palette();
    app.set_palette_query("Toggle Loop".into());
    app.invoke_palette_query_changed("Toggle Loop".into());
    assert_eq!(app.get_palette_commands().row_count(), 1);
    app.invoke_palette_invoked(0);
    assert_eq!(app.get_is_looping(), !before);
    assert!(!app.get_palette_open());
}

#[test]
fn new_song_creates_untitled_clean_state() {
    let scripted = ScriptedFileDialogs::default();
    let (app, state) = test_app_and_state(scripted);
    *state.save_path.borrow_mut() = Some(PathBuf::from("/tmp/existing.loomstudio"));

    app.invoke_new_song();
    assert_eq!(*state.save_path.borrow(), None);
    assert_eq!(state.session.borrow().project.name, "Untitled Session");
    assert_eq!(app.get_song_title().as_str(), "Untitled Session");
}

#[test]
fn open_song_with_dialog_loads_path_and_updates_state() {
    let dir = std::env::temp_dir().join(format!("loom-studio-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("open_test.loomstudio");

    let mut proj = StudioProject::new("loaded-proj", "Loaded Studio Project");
    proj.tracks.clear();
    let assets = AudioAssetStore::default();
    let bytes = save_studio_bundle(&proj, &assets).unwrap();
    std::fs::write(&file, bytes).unwrap();

    let scripted = ScriptedFileDialogs::new(vec![Some(file.clone())], vec![]);

    let (app, state) = test_app_and_state(scripted);
    // Opening a replacement while transport is active must stop the old
    // cursor/recording state before the new project is projected.
    app.set_playhead_seconds(7.25);
    app.set_is_playing(true);
    app.set_is_recording(true);
    app.invoke_open_song();

    assert_eq!(*state.save_path.borrow(), Some(file));
    assert_eq!(state.session.borrow().project.name, "Loaded Studio Project");
    assert_eq!(app.get_song_title().as_str(), "Loaded Studio Project");
    assert_eq!(app.get_playhead_seconds(), 0.0);
    assert!(!app.get_is_playing());
    assert!(!app.get_is_recording());

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn cancelled_open_leaves_current_session_untouched() {
    let scripted = ScriptedFileDialogs::new(vec![None], vec![]);

    let (app, state) = test_app_and_state(scripted);
    let original_name = state.session.borrow().project.name.clone();

    app.invoke_open_song();
    assert_eq!(state.session.borrow().project.name, original_name);
    assert_eq!(app.get_status_left().as_str(), "Open cancelled");
}

#[test]
fn save_untitled_prompts_dialog_and_writes_file() {
    let dir = std::env::temp_dir().join(format!("loom-studio-save-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("saved_project.loomstudio");

    let scripted = ScriptedFileDialogs::new(vec![], vec![Some(file.clone())]);

    let (app, state) = test_app_and_state(scripted);
    assert_eq!(*state.save_path.borrow(), None);

    app.invoke_save_song();

    assert_eq!(*state.save_path.borrow(), Some(file.clone()));
    assert!(file.is_file());
    let read_bytes = std::fs::read(&file).unwrap();
    let (loaded_proj, _) = load_studio_bundle(&read_bytes).unwrap();
    assert_eq!(loaded_proj.name, "Loom Studio Session");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn save_as_prompts_dialog_and_updates_path() {
    let dir = std::env::temp_dir().join(format!("loom-studio-saveas-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file_v1 = dir.join("v1.loomstudio");
    let file_v2 = dir.join("v2.loomstudio");

    let scripted = ScriptedFileDialogs::new(vec![], vec![Some(file_v2.clone())]);

    let (app, state) = test_app_and_state(scripted);
    *state.save_path.borrow_mut() = Some(file_v1);

    app.invoke_save_as_song();

    assert_eq!(*state.save_path.borrow(), Some(file_v2.clone()));
    assert!(file_v2.is_file());

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn compact_layout_boundary_keeps_reference_width_stable() {
    set_platform();
    let app = StudioApp::new().expect("create StudioApp");
    assert!(compact_layout_for_width(&app, 1024));
    assert!(compact_layout_for_width(&app, 1179));
    assert!(!compact_layout_for_width(&app, 1180));
    assert!(!compact_layout_for_width(&app, 1440));
}

#[test]
fn responsive_policy_transition_probes_are_exact() {
    set_platform();
    let app = StudioApp::new().expect("create StudioApp");
    let expected = [
        (457, true, true, false),
        (458, true, false, true),
        (1179, true, false, true),
        (1180, false, false, true),
        (1279, false, false, true),
        (1280, false, false, true),
        (1319, false, false, true),
        (1320, false, false, true),
    ];
    for (width, icon_only, overflow, labeled) in expected {
        assert_eq!(
            responsive_toolbar_state(&app, width),
            ResponsiveToolbarState {
                icon_only,
                overflow,
                labeled,
            }
        );
        configure_responsive_layout(&app, width);
        assert_eq!(app.get_icon_only_toolbar(), icon_only);
        assert_eq!(app.get_overflow_toolbar(), overflow);
        assert_eq!(app.get_labeled_toolbar(), labeled);
    }
}

#[test]
fn export_job_can_be_cancelled_and_preserves_destination() {
    let dir = std::env::temp_dir().join(format!("loom-studio-app-bounce-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let destination = dir.join("existing.wav");
    std::fs::write(&destination, b"existing").unwrap();
    let (app, state) = test_app_and_state(ScriptedFileDialogs::default());
    app.invoke_export_mix(destination.to_string_lossy().into_owned().into());
    assert!(matches!(
        state.job.borrow().state,
        StudioJobState::Running { .. }
    ));
    app.invoke_cancel_job();
    assert!(state
        .job
        .borrow()
        .cancellation
        .as_ref()
        .map(StudioCancellation::is_cancelled)
        .unwrap_or(false));
    wait_for_job(&app, &state, Duration::from_secs(5)).unwrap();
    assert!(matches!(
        state.job.borrow().state,
        StudioJobState::Cancelled { .. }
    ));
    assert_eq!(std::fs::read(&destination).unwrap(), b"existing");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn arrangement_selection_gesture_coalesces_and_cancel_rolls_back() {
    let (app, state) = test_app_and_state(ScriptedFileDialogs::default());
    app.invoke_select_region(0, "region-vocal".into());
    assert_eq!(
        state.session.borrow().selection.region_id.as_deref(),
        Some("region-vocal")
    );
    assert_eq!(app.get_selected_region_id().as_str(), "region-vocal");
    let original_start = state.session.borrow().project.tracks[0].regions[0].start_sample;
    app.invoke_begin_region_gesture(0, "region-vocal".into(), "move".into());
    app.invoke_move_region(0, "region-vocal".into(), 0.25);
    app.invoke_move_region(0, "region-vocal".into(), 0.25);
    app.invoke_end_region_gesture();
    assert_eq!(
        state.session.borrow().project.tracks[0].regions[0].start_sample,
        original_start + 24_000
    );
    assert!(state.session.borrow().can_undo());
    app.invoke_undo();
    assert_eq!(
        state.session.borrow().project.tracks[0].regions[0].start_sample,
        original_start
    );

    app.invoke_begin_region_gesture(0, "region-vocal".into(), "move".into());
    app.invoke_move_region(0, "region-vocal".into(), 0.5);
    app.invoke_cancel_region_gesture();
    assert_eq!(
        state.session.borrow().project.tracks[0].regions[0].start_sample,
        original_start
    );
    assert_eq!(app.get_status_left().as_str(), "Region edit cancelled");
}

#[test]
fn order_changing_gesture_keeps_stable_region_identity() {
    let (app, state) = test_app_and_state(ScriptedFileDialogs::default());
    {
        let mut session = state.session.borrow_mut();
        let track = &mut session.project.tracks[0];
        track.regions.clear();
        track.add_region(AudioRegion {
            id: "region-a".into(),
            name: "A.wav".into(),
            start_sample: 0,
            length_samples: 4_800,
        });
        track.add_region(AudioRegion {
            id: "region-b".into(),
            name: "B.wav".into(),
            start_sample: 24_000,
            length_samples: 4_800,
        });
    }
    refresh(&app, &state);

    // The first update moves A past B, so the indexed repeater must
    // re-order.  The second update still targets A by its captured id.
    app.invoke_select_region(0, "region-a".into());
    app.invoke_begin_region_gesture(0, "region-a".into(), "move".into());
    app.invoke_move_region(0, "region-a".into(), 1.0);
    app.invoke_move_region(0, "region-a".into(), 0.5);
    app.invoke_end_region_gesture();

    let session = state.session.borrow();
    let track = &session.project.tracks[0];
    assert_eq!(track.regions[0].id, "region-b");
    assert_eq!(track.regions[0].start_sample, 24_000);
    assert_eq!(track.regions[1].id, "region-a");
    assert_eq!(track.regions[1].start_sample, 72_000);
    assert_eq!(session.selection.region_id.as_deref(), Some("region-a"));
    drop(session);

    app.invoke_undo();
    let session = state.session.borrow();
    assert_eq!(session.project.tracks[0].regions[0].id, "region-a");
    assert_eq!(session.project.tracks[0].regions[0].start_sample, 0);
    assert_eq!(session.project.tracks[0].regions[1].id, "region-b");
    assert_eq!(session.project.tracks[0].regions[1].start_sample, 24_000);
}

#[test]
fn arrangement_keyboard_dispatch_reaches_region_commands() {
    let (app, state) = test_app_and_state(ScriptedFileDialogs::default());
    let original_start = state.session.borrow().project.tracks[0].regions[0].start_sample;
    app.invoke_select_region(0, "region-vocal".into());
    app.invoke_focus_arrangement();
    app.window()
        .dispatch_event(slint::platform::WindowEvent::KeyPressed {
            text: slint::platform::Key::RightArrow.into(),
        });
    assert_eq!(
        state.session.borrow().project.tracks[0].regions[0].start_sample,
        original_start + 4_800
    );
    assert!(state.session.borrow().can_undo());

    // Split and delete are also routed through the same callbacks as the
    // toolbar/accessibility actions, rather than being UI-only labels.
    app.invoke_focus_arrangement();
    app.window()
        .dispatch_event(slint::platform::WindowEvent::KeyPressed { text: "s".into() });
    assert_eq!(state.session.borrow().project.tracks[0].regions.len(), 2);
    assert_eq!(
        state.session.borrow().selection.region_id.as_deref(),
        Some("region-vocal-b")
    );
    app.invoke_focus_arrangement();
    app.window()
        .dispatch_event(slint::platform::WindowEvent::KeyPressed {
            text: slint::platform::Key::Delete.into(),
        });
    assert_eq!(state.session.borrow().project.tracks[0].regions.len(), 1);
    assert_eq!(
        state.session.borrow().selection,
        loom_studio_core::TimelineSelection::track(0)
    );
}

#[test]
fn physical_arrangement_pointer_selects_and_focuses_region_commands() {
    let (app, state) = test_app_and_state(ScriptedFileDialogs::default());
    // Materialize the deterministic scene before dispatching a native-style
    // pointer event; this is the same software window used by screenshots.
    snapshot_component(&app, 1280.0, 800.0, 1.0).expect("render arrangement");
    let position = slint::LogicalPosition { x: 640.0, y: 170.0 };
    app.window()
        .dispatch_event(slint::platform::WindowEvent::PointerMoved { position });
    app.window()
        .dispatch_event(slint::platform::WindowEvent::PointerPressed {
            position,
            button: slint::platform::PointerEventButton::Left,
        });
    app.window()
        .dispatch_event(slint::platform::WindowEvent::PointerReleased {
            position,
            button: slint::platform::PointerEventButton::Left,
        });
    assert_eq!(
        state.session.borrow().selection.region_id.as_deref(),
        Some("region-vocal")
    );
    assert_eq!(app.get_selected_region_id().as_str(), "region-vocal");

    let original_start = state.session.borrow().project.tracks[0].regions[0].start_sample;
    app.invoke_focus_arrangement();
    app.window()
        .dispatch_event(slint::platform::WindowEvent::KeyPressed {
            text: slint::platform::Key::RightArrow.into(),
        });
    assert_eq!(
        state.session.borrow().project.tracks[0].regions[0].start_sample,
        original_start + 4_800
    );

    app.invoke_focus_arrangement();
    app.window()
        .dispatch_event(slint::platform::WindowEvent::KeyPressed {
            text: slint::platform::Key::Delete.into(),
        });
    assert!(state.session.borrow().project.tracks[0].regions.is_empty());
    assert_eq!(
        state.session.borrow().selection,
        loom_studio_core::TimelineSelection::track(0)
    );
}

#[test]
fn secondary_pointer_opens_context_actions_and_routes_typed_move() {
    let (app, state) = test_app_and_state(ScriptedFileDialogs::default());
    snapshot_component(&app, 1280.0, 800.0, 1.0).expect("render arrangement");
    let position = slint::LogicalPosition { x: 640.0, y: 170.0 };
    app.window()
        .dispatch_event(slint::platform::WindowEvent::PointerMoved { position });
    app.window()
        .dispatch_event(slint::platform::WindowEvent::PointerPressed {
            position,
            button: slint::platform::PointerEventButton::Right,
        });
    assert!(app.get_context_menu_open());
    assert_eq!(
        state.session.borrow().selection.region_id.as_deref(),
        Some("region-vocal")
    );

    let original_start = state.session.borrow().project.tracks[0].regions[0].start_sample;
    app.invoke_move_region(0, "region-vocal".into(), 0.1);
    assert_eq!(
        state.session.borrow().project.tracks[0].regions[0].start_sample,
        original_start + 4_800
    );
    assert!(state.session.borrow().can_undo());
    app.set_context_menu_open(false);
}

#[test]
fn context_menu_dismisses_when_selection_changes() {
    let (app, state) = test_app_and_state(ScriptedFileDialogs::default());
    snapshot_component(&app, 1280.0, 800.0, 1.0).expect("render arrangement");
    let position = slint::LogicalPosition { x: 640.0, y: 170.0 };
    app.window()
        .dispatch_event(slint::platform::WindowEvent::PointerMoved { position });
    app.window()
        .dispatch_event(slint::platform::WindowEvent::PointerPressed {
            position,
            button: slint::platform::PointerEventButton::Right,
        });
    assert!(app.get_context_menu_open());
    assert_eq!(
        state.session.borrow().selection.region_id.as_deref(),
        Some("region-vocal")
    );

    // Selecting another region while the menu is still visible must close
    // it before any stale A-targeted action can be invoked.  Invoke the
    // old callback in the same turn to cover the controller-side guard,
    // before queued Slint property handlers have a chance to run.
    let original_start = state.session.borrow().project.tracks[0].regions[0].start_sample;
    app.invoke_select_region(1, "region-guitar".into());
    app.invoke_move_region(0, "region-vocal".into(), 0.1);
    assert_eq!(
        state.session.borrow().project.tracks[0].regions[0].start_sample,
        original_start
    );
    slint::platform::update_timers_and_animations();
    assert_eq!(
        state.session.borrow().selection.region_id.as_deref(),
        Some("region-guitar")
    );
    assert!(!app.get_context_menu_open());
}

#[test]
fn refresh_updates_bound_region_model_without_replacing_it() {
    let (app, state) = test_app_and_state(ScriptedFileDialogs::default());
    let regions_before = app.get_regions();
    let labels_before = app.get_track_labels();
    {
        let mut session = state.session.borrow_mut();
        session.project.tracks[0].regions[0].start_sample = 9_600;
    }
    refresh(&app, &state);
    assert_eq!(regions_before, app.get_regions());
    assert_eq!(labels_before, app.get_track_labels());
    let region = app.get_regions().row_data(0).expect("region row");
    assert_eq!(region.id.as_str(), "region-vocal");
    assert_eq!(region.start_seconds, 0.2);
}

#[test]
fn new_and_open_record_replacement_recovery_boundaries() {
    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!(
        "loom-studio-recovery-{}-{unique}",
        std::process::id()
    ));
    let recovery_dir = root.join("recovery");
    let project_path = root.join("loaded.loomstudio");
    std::fs::create_dir_all(&root).expect("create recovery fixture");
    let mut loaded = StudioProject::new("loaded-project", "Loaded Replacement");
    loaded.tracks.clear();
    let loaded_bytes = save_studio_bundle(&loaded, &AudioAssetStore::default()).unwrap();
    std::fs::write(&project_path, loaded_bytes).expect("write loaded project");

    let recovery = loom_production::snapshot::SnapshotRecovery::open_at(&recovery_dir)
        .expect("open test recovery journal");
    STUDIO_RECOVERY.with(|slot| *slot.borrow_mut() = Some(recovery));
    let scripted = ScriptedFileDialogs::new(vec![Some(project_path.clone())], vec![]);
    let (app, state) = test_app_and_state(scripted);

    app.invoke_new_song();
    let mut journal = loom_production::snapshot::SnapshotRecovery::open_at(&recovery_dir)
        .expect("read New recovery snapshot");
    let new_payload = journal
        .take_restored_payload()
        .expect("New snapshot payload");
    let (new_project, _) = load_studio_bundle(&new_payload).expect("decode New snapshot");
    assert_eq!(new_project.name, "Untitled Session");

    app.invoke_open_song();
    let mut journal = loom_production::snapshot::SnapshotRecovery::open_at(&recovery_dir)
        .expect("read Open recovery snapshot");
    let open_payload = journal
        .take_restored_payload()
        .expect("Open snapshot payload");
    let (open_project, _) = load_studio_bundle(&open_payload).expect("decode Open snapshot");
    assert_eq!(open_project.name, "Loaded Replacement");
    assert_eq!(state.session.borrow().project.name, "Loaded Replacement");

    STUDIO_RECOVERY.with(|slot| *slot.borrow_mut() = None);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn mixer_and_record_arm_callbacks_update_projection_and_reject_invalid_edits() {
    let (app, state) = test_app_and_state(ScriptedFileDialogs::default());
    app.invoke_toggle_rec_arm(1);
    assert!(state.session.borrow().project.tracks[1].record_arm);
    assert!(app.get_track_arms().row_data(1).unwrap());
    assert_eq!(app.get_active_track_index(), 1);
    app.invoke_volume_changed(0, -9.0);
    app.invoke_pan_changed(0, 0.4);
    assert_eq!(state.session.borrow().project.tracks[0].volume_db, -9.0);
    assert_eq!(state.session.borrow().project.tracks[0].pan, 0.4);
    assert_eq!(app.get_active_track_index(), 0);
    let history_len_before = state.session.borrow().can_undo();
    app.invoke_pan_changed(0, 4.0);
    assert_eq!(state.session.borrow().project.tracks[0].pan, 0.4);
    assert!(history_len_before);
    app.invoke_toggle_mute(-1);
    assert!(app.get_status_left().contains("track index is invalid"));
    app.invoke_toggle_rec_arm(-1);
    assert!(app.get_status_left().contains("track index is invalid"));
}

#[test]
fn import_job_adds_a_selected_region_and_device_failure_is_visible() {
    let dir = std::env::temp_dir().join(format!("loom-studio-app-import-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let source = dir.join("input.wav");
    let bytes = AudioBuffer::sine(48_000, 1, 440.0, 0.05, 0.2)
        .unwrap()
        .to_wav_pcm16()
        .unwrap();
    std::fs::write(&source, bytes).unwrap();
    let (app, state) = test_app_and_state(ScriptedFileDialogs::default());
    let before = state.session.borrow().project.total_regions();
    app.invoke_import_audio(source.to_string_lossy().into_owned().into());
    wait_for_job(&app, &state, Duration::from_secs(5)).unwrap();
    assert_eq!(state.session.borrow().project.total_regions(), before + 1);
    assert!(state.session.borrow().selection.is_region());
    assert!(state.assets.borrow().get("input.wav").is_some());
    app.invoke_undo();
    assert_eq!(state.session.borrow().project.total_regions(), before);
    assert!(state.assets.borrow().get("input.wav").is_none());
    app.invoke_redo();
    assert_eq!(state.session.borrow().project.total_regions(), before + 1);
    assert!(state.assets.borrow().get("input.wav").is_some());
    app.invoke_play_pause();
    assert!(app.get_status_left().contains("No audio output device"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn midi_asset_is_named_and_counted_as_midi_not_audio() {
    let (app, state) = test_app_and_state(ScriptedFileDialogs::default());
    let project = &state.session.borrow().project;
    let assets = state.assets.borrow();
    assert_eq!(
        crate::assets::asset_count_for_kind(project, &assets, TrackKind::Audio),
        2,
        "Vocal Guide and Acoustic Guitar are the audio assets"
    );
    assert_eq!(
        crate::assets::asset_count_for_kind(project, &assets, TrackKind::Midi),
        1,
        "Copper Keys is the single MIDI asset"
    );
    drop(assets);
    let status = app.get_status_left().to_string();
    assert!(status.contains("2 audio assets"), "{status}");
    assert!(status.contains("1 MIDI assets"), "{status}");

    let regions = app.get_regions();
    let synth = regions.row_data(2).expect("synth region");
    assert_eq!(synth.name.as_str(), "Copper Keys (MIDI)");
    assert!(
        regions.row_data(0).expect("vocal region").peaks.row_count() > 0,
        "audio regions carry waveform peaks"
    );
}

#[test]
fn missing_audio_device_shows_friendly_message_not_backend_error() {
    let (app, _state) = test_app_and_state(ScriptedFileDialogs::default());
    assert_eq!(
        app.get_output_device().as_str(),
        "No audio output device available"
    );
    let status_right = app.get_status_right().to_string();
    assert!(status_right.contains("Audio unavailable"), "{status_right}");
    assert!(
        !status_right.contains("test harness") && !status_right.contains("output configuration"),
        "raw backend error must not reach the status bar: {status_right}"
    );
}

#[test]
fn dirty_state_tracks_session_edits_until_saved() {
    let (_app, state) = test_app_and_state(ScriptedFileDialogs::default());
    assert!(!state.is_dirty(), "sample session starts clean");
    state.session.borrow_mut().project.bpm = 99.0;
    assert!(state.is_dirty(), "changing tempo is an unsaved edit");
    state.mark_saved();
    assert!(!state.is_dirty());
}

// UI-25 (#85): a real generated-media fixture built with a pure-Rust
// 16-bit PCM WAV writer in the test (no ffmpeg dependency, no committed
// binary). The bytes are independent of the product encoder, so decoding
// them proves the import path against a known waveform: 0.5 s stereo
// sine at 22_050 Hz, left amplitude 0.5, right amplitude 0.25.
const GENERATED_WAV_SAMPLE_RATE: u32 = 22_050;
const GENERATED_WAV_FRAMES: usize = 11_025; // exactly 0.5 s at 22_050 Hz

fn write_generated_wav_fixture(path: &Path) -> Vec<u8> {
    let channels: u16 = 2;
    let frames = GENERATED_WAV_FRAMES;
    let data_len = (frames * channels as usize * 2) as u32;
    let mut bytes = Vec::with_capacity(44 + data_len as usize);
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes()); // PCM
    bytes.extend_from_slice(&channels.to_le_bytes());
    bytes.extend_from_slice(&GENERATED_WAV_SAMPLE_RATE.to_le_bytes());
    bytes.extend_from_slice(&(GENERATED_WAV_SAMPLE_RATE * channels as u32 * 2).to_le_bytes());
    bytes.extend_from_slice(&(channels * 2).to_le_bytes());
    bytes.extend_from_slice(&16u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&data_len.to_le_bytes());
    for frame in 0..frames {
        let phase = std::f64::consts::TAU * 440.0 * frame as f64 / GENERATED_WAV_SAMPLE_RATE as f64;
        let value = phase.sin();
        for amplitude in [0.5, 0.25] {
            let sample = (value * amplitude * i16::MAX as f64).round() as i16;
            bytes.extend_from_slice(&sample.to_le_bytes());
        }
    }
    std::fs::write(path, &bytes).expect("write generated WAV fixture");
    bytes
}

#[test]
fn generated_wav_fixture_imports_decodes_and_reports_missing_truthfully() {
    let dir = std::env::temp_dir().join(format!(
        "loom-studio-generated-media-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let source = dir.join("generated.wav");
    let fixture_bytes = write_generated_wav_fixture(&source);

    // The fixture itself decodes to the known waveform: sample rate,
    // channels, frame count, duration and per-channel peaks.
    let decoded = decode_wav(&fixture_bytes).expect("decode generated WAV fixture");
    assert_eq!(decoded.sample_rate, GENERATED_WAV_SAMPLE_RATE);
    assert_eq!(decoded.channels, 2);
    assert_eq!(decoded.frames(), GENERATED_WAV_FRAMES as u64);
    assert!((decoded.duration_secs() - 0.5).abs() < 1e-9);
    let channel_peak = |channel: usize| {
        decoded
            .samples
            .iter()
            .skip(channel)
            .step_by(2)
            .map(|sample| sample.abs())
            .fold(0.0f32, f32::max)
    };
    let left_peak = channel_peak(0);
    let right_peak = channel_peak(1);
    assert!(
        (0.45..=0.51).contains(&left_peak),
        "left peak {left_peak} must match the 0.5 fixture amplitude"
    );
    assert!(
        (0.20..=0.26).contains(&right_peak),
        "right peak {right_peak} must match the 0.25 fixture amplitude"
    );

    // Import through the live callback (worker -> poll_job -> session edit).
    let (app, state) = test_app_and_state(ScriptedFileDialogs::default());
    let regions_before = state.session.borrow().project.total_regions();
    app.invoke_import_audio(source.to_string_lossy().into_owned().into());
    wait_for_job(&app, &state, Duration::from_secs(5)).unwrap();
    assert!(
        matches!(state.job.borrow().state, StudioJobState::Completed { .. }),
        "generated WAV import must complete, got {:?}",
        state.job.borrow().state
    );
    let (region_length, region_start) = {
        let session = state.session.borrow();
        assert_eq!(session.project.total_regions(), regions_before + 1);
        let region = session
            .project
            .tracks
            .iter()
            .flat_map(|track| track.regions.iter())
            .find(|region| region.name == "generated.wav")
            .expect("import must create a region for the generated fixture");
        assert!(session.selection.is_region());
        assert_eq!(
            session.selection.region_id.as_deref(),
            Some(region.id.as_str())
        );
        (region.length_samples, region.start_sample)
    };
    // Import resamples to the project rate (48_000): 0.5 s becomes
    // 24_000 frames, and the region spans exactly the decoded fixture.
    assert_eq!(region_start, 0);
    assert_eq!(region_length, 24_000);

    // Playback-prep metadata: the stored asset reports the project rate,
    // preserved stereo channels and the fixture duration, and the mix
    // rendered for playback carries the fixture amplitude (the vocal
    // guide alone peaks near 0.08 after pan gain, so >0.30 in the
    // imported span can only come from the generated signal).
    let project_rate = state.session.borrow().project.sample_rate;
    assert_eq!(project_rate, 48_000);
    {
        let assets = state.assets.borrow();
        let asset = assets
            .get("generated.wav")
            .expect("import must store the decoded asset");
        assert_eq!(asset.sample_rate, project_rate);
        assert_eq!(asset.channels, 2);
        assert_eq!(asset.frames(), 24_000);
        assert!((asset.duration_secs() - 0.5).abs() < 0.01);
        let asset_peak = asset.samples.iter().map(|s| s.abs()).fold(0.0f32, f32::max);
        assert!(
            (0.45..=0.51).contains(&asset_peak),
            "resampled asset peak {asset_peak} must match the fixture"
        );
    }
    let mix = mix_current(&state).expect("mix_current must prepare playback audio");
    assert_eq!(mix.sample_rate, project_rate);
    assert_eq!(mix.channels, 2);
    assert_eq!(
        mix.frames(),
        state.session.borrow().project.duration_samples()
    );
    let imported_span_peak = mix.samples[..24_000 * 2]
        .iter()
        .map(|sample| sample.abs())
        .fold(0.0f32, f32::max);
    assert!(
        imported_span_peak > 0.30,
        "playback mix must carry the generated fixture, peak {imported_span_peak}"
    );

    // Region waveform peaks shown by the arrangement are computed from
    // the decoded fixture samples: 40 buckets, each near the 0.5 peak
    // because every bucket spans several 440 Hz cycles.
    refresh(&app, &state);
    let regions = app.get_regions();
    let imported_row = (0..regions.row_count())
        .filter_map(|index| regions.row_data(index))
        .find(|row| row.name.as_str() == "generated.wav")
        .expect("arrangement must show the imported region");
    assert_eq!(imported_row.peaks.row_count(), 40);
    let peaks: Vec<f32> = (0..imported_row.peaks.row_count())
        .map(|index| imported_row.peaks.row_data(index).expect("peak bucket"))
        .collect();
    assert!(
        peaks.iter().all(|peak| *peak > 0.35 && *peak <= 0.51),
        "peaks must reflect the 0.5-amplitude fixture, got {peaks:?}"
    );

    // Missing-file path: Studio embeds decoded assets, so deleting the
    // source file after import does not lose the stored asset — but
    // re-importing the deleted path fails cleanly and adds no region.
    std::fs::remove_file(&source).unwrap();
    assert!(!source.exists());
    assert!(
        state.assets.borrow().get("generated.wav").is_some(),
        "embedded asset must survive deletion of its source file"
    );
    let regions_before_missing = state.session.borrow().project.total_regions();
    app.invoke_import_audio(source.to_string_lossy().into_owned().into());
    wait_for_job(&app, &state, Duration::from_secs(5)).unwrap();
    assert!(matches!(
        state.job.borrow().state,
        StudioJobState::Failed { .. }
    ));
    assert_eq!(
        state.session.borrow().project.total_regions(),
        regions_before_missing,
        "missing-file import must not add a region"
    );
    assert!(
        app.get_status_left().contains("Import failed"),
        "missing-file import must report failure, got: {}",
        app.get_status_left()
    );

    // Corrupted WAV (truncated header) is a clean error at both the
    // decode seam and the live import callback, with no region added.
    let corrupted = dir.join("corrupted.wav");
    std::fs::write(&corrupted, b"RIFF\x24\x00").unwrap();
    assert!(
        decode_wav(&std::fs::read(&corrupted).unwrap()).is_err(),
        "truncated WAV header must fail to decode"
    );
    app.invoke_import_audio(corrupted.to_string_lossy().into_owned().into());
    wait_for_job(&app, &state, Duration::from_secs(5)).unwrap();
    assert!(matches!(
        state.job.borrow().state,
        StudioJobState::Failed { .. }
    ));
    assert_eq!(
        state.session.borrow().project.total_regions(),
        regions_before_missing,
        "corrupted import must not add a region"
    );
    assert!(app.get_status_left().contains("Import failed"));

    // Missing asset truthfulness: with the stored asset removed, the
    // region renders no peaks and the mix reports the missing asset by
    // name instead of panicking or claiming silence is the fixture.
    state.assets.borrow_mut().remove("generated.wav");
    refresh(&app, &state);
    let regions = app.get_regions();
    let orphaned_row = (0..regions.row_count())
        .filter_map(|index| regions.row_data(index))
        .find(|row| row.name.as_str() == "generated.wav")
        .expect("region must remain after its asset is removed");
    assert_eq!(
        orphaned_row.peaks.row_count(),
        0,
        "a region whose asset is missing must render no waveform peaks"
    );
    let session = state.session.borrow();
    let mixed = session
        .project
        .mix(&state.assets.borrow())
        .expect("mix with a missing asset must warn, not panic");
    assert!(
        mixed
            .warnings
            .iter()
            .any(|warning| warning.contains("missing audio asset generated.wav")),
        "mix must report the missing asset, got {:?}",
        mixed.warnings
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(test)]
mod wave_e_tests {
    use super::*;
    use loom_desktop::{MenuBarService as _, NativeMenuBar};

    #[test]
    fn studio_help_menu_is_enabled_and_projected_into_local_menu() {
        let mut bar = crate::menus::standard_menu_bar();
        bar.disable_items_except(crate::menus::SUPPORTED_COMMANDS.iter().copied());
        let help = bar
            .menus
            .iter()
            .find(|m| m.title == "Help")
            .expect("Help menu");
        assert!(help
            .items
            .iter()
            .find(|i| i.id() == Some("help.shortcuts"))
            .unwrap()
            .is_enabled());
        assert!(help
            .items
            .iter()
            .find(|i| i.id() == Some("help.about"))
            .unwrap()
            .is_enabled());
        assert!(!help
            .items
            .iter()
            .find(|i| i.id() == Some("help.documentation"))
            .unwrap()
            .is_enabled());
        assert!(!help
            .items
            .iter()
            .find(|i| i.id() == Some("help.feedback"))
            .unwrap()
            .is_enabled());

        let service = NativeMenuBar::new();
        service.install_menu_bar(&bar).unwrap();
        loom_test_support::capture::set_platform();
        let app = StudioApp::new().unwrap();
        let _ = crate::menus::sync(&app, &service);
        let labels: Vec<String> = app
            .get_local_menu_labels()
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert!(labels.iter().any(|l| l == "Help"), "{labels:?}");
    }

    #[test]
    fn studio_help_dispatch_opens_shortcuts_palette_and_about_dialog() {
        loom_test_support::capture::set_platform();
        let app = StudioApp::new().unwrap();
        assert!(crate::menus::dispatch_studio_command(
            &app,
            "help.shortcuts"
        ));
        assert!(app.get_palette_open());
        assert!(crate::menus::dispatch_studio_command(&app, "help.about"));
        assert!(app.get_about_open());
        assert!(!app.get_about_version().is_empty());
    }
}

#[test]
fn window_title_marks_unsaved_edits() {
    let (app, state) = test_app_and_state(ScriptedFileDialogs::default());
    let saved = app.get_song_title();
    assert!(!saved.starts_with('\u{2022}'));
    state.session.borrow_mut().project.bpm += 1.0;
    refresh(&app, &state);
    assert_eq!(app.get_song_title(), format!("\u{2022} {saved}"));
}

#[test]
fn asset_only_change_marks_window_unsaved_and_save_clears_it() {
    let (app, state) = test_app_and_state(ScriptedFileDialogs::default());
    refresh(&app, &state);
    assert!(!app.get_song_title().to_string().starts_with("\u{2022} "));
    assert!(state.assets.borrow().names().next().is_some());

    // The project is untouched; only the host audio assets change.
    state.replace_assets(AudioAssetStore::default());
    refresh(&app, &state);
    assert!(app.get_song_title().to_string().starts_with("\u{2022} "));
    assert!(state.is_dirty());

    state.mark_saved();
    refresh(&app, &state);
    assert!(!app.get_song_title().to_string().starts_with("\u{2022} "));
    assert!(!state.is_dirty());
}

/// Labels written in ALL CAPS inside the app's Slint sources, for `text:` and `title:` bindings.
fn all_caps_ui_labels(ui_dir: &std::path::Path) -> Vec<String> {
    let mut labels = Vec::new();
    for entry in std::fs::read_dir(ui_dir).expect("ui directory") {
        let path = entry.expect("ui entry").path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("slint") {
            continue;
        }
        let source = std::fs::read_to_string(&path).expect("slint source");
        for key in ["text: \"", "title: \""] {
            for (at, _) in source.match_indices(key) {
                let rest = &source[at + key.len()..];
                let label = rest.split('"').next().unwrap_or_default();
                let letters = label.chars().filter(char::is_ascii_alphabetic).count();
                if letters >= 4 && !label.chars().any(|c| c.is_ascii_lowercase()) {
                    labels.push(format!("{}: {label}", path.display()));
                }
            }
        }
    }
    labels
}

#[test]
fn ui_section_headings_use_title_case_not_all_caps() {
    let ui = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("ui");
    let labels = all_caps_ui_labels(&ui);
    assert!(labels.is_empty(), "ALL CAPS headings remain: {labels:?}");
}

/// Labeled-row fit (#161): the labeled row is used whenever it fits the window
/// at the contract's measured width, and its primary action never leaves the
/// window at any probe, text scale or direction. Labels never overlap or clip.
#[test]
fn labeled_toolbar_fits_the_window_at_every_probe() {
    use i_slint_backend_testing::{AccessibleRole, ElementQuery};
    set_platform();
    let app = StudioApp::new().expect("create StudioApp");
    const LABELS: [&str; 7] = [
        "Play",
        "Stop",
        "Record",
        "Loop",
        "Metronome",
        "Add Track",
        "Bounce WAV",
    ];
    const PRIMARY: [&str; 2] = ["Play", "Bounce WAV"];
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
