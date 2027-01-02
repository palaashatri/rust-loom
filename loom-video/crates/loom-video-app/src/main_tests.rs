use super::*;

#[cfg(test)]
mod tests {
    use super::*;
    use loom_desktop::{DesktopError, SaveFileRequest, ScriptedFileDialogs};

    #[derive(Default)]
    struct RecordingDialogs {
        save_results: Mutex<VecDeque<Option<PathBuf>>>,
        save_requests: Mutex<Vec<SaveFileRequest>>,
    }

    impl RecordingDialogs {
        fn with_save_results(results: impl IntoIterator<Item = Option<PathBuf>>) -> Self {
            Self {
                save_results: Mutex::new(results.into_iter().collect()),
                save_requests: Mutex::new(Vec::new()),
            }
        }
    }

    impl FileDialogService for RecordingDialogs {
        fn open_file(&self, _request: &OpenFileRequest) -> Result<Option<PathBuf>, DesktopError> {
            Ok(None)
        }

        fn save_file(&self, request: &SaveFileRequest) -> Result<Option<PathBuf>, DesktopError> {
            lock(&self.save_requests).push(request.clone());
            lock(&self.save_results)
                .pop_front()
                .ok_or(DesktopError::ScriptExhausted("save_file"))
        }
    }

    fn test_app_and_state(scripted: ScriptedFileDialogs) -> (VideoApp, Arc<AppState>) {
        test_app_and_state_with_dialogs(Arc::new(scripted))
    }

    // These tests exercise real FFmpeg decoding. Keep the rest of the app
    // suite useful on machines that do not have the optional media tools.
    // The LOOM_FFMPEG seam mirrors loom-motion: a non-empty override names
    // the ffmpeg executable; empty/unset falls back to PATH discovery.
    fn ffmpeg_override_path(value: Option<&std::ffi::OsStr>) -> Option<PathBuf> {
        value.filter(|value| !value.is_empty()).map(PathBuf::from)
    }

    fn media_tools_for_ffmpeg(path: &Path) -> Result<MediaTools, String> {
        let version = media_setup::version(path, "ffmpeg")?;
        let sibling = |name: &str| {
            path.parent()
                .unwrap_or_else(|| Path::new(""))
                .join(if cfg!(windows) {
                    format!("{name}.exe")
                } else {
                    name.to_string()
                })
        };
        let ffprobe = sibling("ffprobe");
        media_setup::version(&ffprobe, "ffprobe")?;
        Ok(MediaTools {
            ffmpeg: path.to_path_buf(),
            ffprobe,
            ffplay: sibling("ffplay"),
            version,
        })
    }

    fn test_media_tools() -> Option<MediaTools> {
        if let Some(path) = ffmpeg_override_path(std::env::var_os("LOOM_FFMPEG").as_deref()) {
            match media_tools_for_ffmpeg(&path) {
                Ok(tools) => return Some(tools),
                Err(error) => {
                    eprintln!(
                        "LOOM_FFMPEG override unusable ({error}); falling back to PATH discovery"
                    );
                }
            }
        }
        match discover_media_tools() {
            Ok(tools) => Some(tools),
            Err(error) => {
                eprintln!("skipping real-media fixture test: {error}");
                None
            }
        }
    }

    // UI-25: generate a tiny real-media fixture with lavfi (1 s testsrc
    // video plus a sine tone) in a temp dir. No committed binary fixtures.
    // Callers only reach this with tools from test_media_tools(), so it
    // runs against real ffmpeg where present and is skipped otherwise.
    fn create_generated_media_fixture(tools: &MediaTools, dir: &Path) -> PathBuf {
        let path = dir.join("generated-fixture.mp4");
        let output = Command::new(&tools.ffmpeg)
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-y",
                "-f",
                "lavfi",
                "-i",
                "testsrc=size=160x90:rate=10",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:sample_rate=48000",
                "-t",
                "1",
                "-c:v",
                "mpeg4",
                "-c:a",
                "aac",
                "-pix_fmt",
                "yuv420p",
                "-shortest",
            ])
            .arg(&path)
            .output()
            .expect("start generated-media fixture generator");
        assert!(
            output.status.success(),
            "generated-media fixture failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(path.is_file(), "generated-media fixture was not written");
        path
    }

    fn test_app_and_state_with_dialogs(
        dialogs: Arc<dyn FileDialogService>,
    ) -> (VideoApp, Arc<AppState>) {
        set_platform();
        let app = VideoApp::new().expect("create VideoApp");
        let state = Arc::new(AppState {
            saved_project: Mutex::new(sample_project()),
            session: Mutex::new(VideoSession::new(sample_project())),
            save_path: Mutex::new(None),
            dialogs,
            selected_clip: Mutex::new(0),
            preview: Mutex::new(Some(procedural_preview())),
            preview_synthetic: AtomicBool::new(true),
            tools: Mutex::new(None),
            exporting: AtomicBool::new(false),
            export_cancel: ExportCancellation::default(),
            preview_generation: PreviewGeneration::default(),
            preview_cancel: Mutex::new(None),
            preview_in_flight: AtomicBool::new(false),
            preview_cache: Mutex::new(PreviewCache::default()),
            preview_cache_hits: AtomicU64::new(0),
            waveform_cache_hits: AtomicU64::new(0),
            gesture: Mutex::new(None),
            playback_clock: Mutex::new(None),
        });
        wire_application(&app, state.clone());
        refresh(&app, &state);
        (app, state)
    }

    fn test_app_and_state_with_project(
        project: VideoProject,
        tools: MediaTools,
    ) -> (VideoApp, Arc<AppState>) {
        set_platform();
        let app = VideoApp::new().expect("create VideoApp");
        let state = Arc::new(AppState {
            saved_project: Mutex::new(project.clone()),
            session: Mutex::new(VideoSession::new(project)),
            save_path: Mutex::new(None),
            dialogs: Arc::new(ScriptedFileDialogs::default()),
            selected_clip: Mutex::new(0),
            preview: Mutex::new(Some(procedural_preview())),
            preview_synthetic: AtomicBool::new(true),
            tools: Mutex::new(Some(tools)),
            exporting: AtomicBool::new(false),
            export_cancel: ExportCancellation::default(),
            preview_generation: PreviewGeneration::default(),
            preview_cancel: Mutex::new(None),
            preview_in_flight: AtomicBool::new(false),
            preview_cache: Mutex::new(PreviewCache::default()),
            preview_cache_hits: AtomicU64::new(0),
            waveform_cache_hits: AtomicU64::new(0),
            gesture: Mutex::new(None),
            playback_clock: Mutex::new(None),
        });
        wire_application(&app, state.clone());
        refresh(&app, &state);
        (app, state)
    }

    #[test]
    fn compact_media_recovery_actions_are_not_clipped() {
        use i_slint_backend_testing::ElementHandle;
        let (app, _) = test_app_and_state(ScriptedFileDialogs::default());
        app.set_backend_available(false);
        configure_responsive_layout(&app, 1024);
        let _ = snapshot_component(&app, 1024.0, 720.0, 1.0).unwrap();

        for label in ["Choose FFmpeg…", "Check again", "Get FFmpeg"] {
            let found: Vec<_> = ElementHandle::find_by_accessible_label(&app, label).collect();
            assert_eq!(found.len(), 1, "one {label} action");
            let (position, size) = (found[0].absolute_position(), found[0].size());
            assert!(
                size.height >= 24.0 && position.x >= 0.0 && position.x + size.width <= 1024.0,
                "{label} is clipped: {position:?} {size:?}"
            );
        }
    }

    #[cfg(slint_debug_info)]
    #[test]
    fn timeline_toolbar_buttons_paint_glyphs_not_accessible_labels() {
        // #140: the shared ToolbarButton painted its accessible label, so
        // the solo button rendered "Solo track" and the zoom buttons
        // rendered "Zoom out/in timeline". Visible captions must stay the
        // short `text` glyphs while the buttons keep their spoken names.
        use i_slint_backend_testing::{AccessibleRole, ElementHandle};
        let (app, _) = test_app_and_state(ScriptedFileDialogs::default());
        configure_responsive_layout(&app, 1280);
        let _image = snapshot_component(&app, 1280.0, 800.0, 1.0).unwrap();

        let caption_width = |label: &str| {
            let button = ElementHandle::find_by_accessible_label(&app, label)
                .find(|item| item.accessible_role() == Some(AccessibleRole::Button))
                .unwrap_or_else(|| panic!("button {label:?}"));
            let origin = button.absolute_position();
            let size = button.size();
            assert!(
                size.width < 70.0,
                "{label:?} button width {} must fit its short caption, not its accessible label",
                size.width
            );
            let captions: Vec<_> =
                ElementHandle::find_by_element_id(&app, "ToolbarButton::label-content")
                    .filter(|caption| {
                        let pos = caption.absolute_position();
                        pos.x >= origin.x
                            && pos.x < origin.x + size.width
                            && pos.y >= origin.y
                            && pos.y < origin.y + size.height
                    })
                    .collect();
            assert_eq!(captions.len(), 1, "{label:?} painted caption count");
            let width = captions[0].size().width;
            assert!(
                width > 0.0 && width < 20.0,
                "{label:?} painted caption width {width} must be the short glyph"
            );
        };
        caption_width("Zoom out timeline");
        caption_width("Zoom in timeline");
        caption_width("Solo track");
    }

    #[test]
    fn new_project_creates_untitled_clean_state() {
        let scripted = ScriptedFileDialogs::default();
        let (app, state) = test_app_and_state(scripted);
        *lock(&state.save_path) = Some(PathBuf::from("/tmp/existing.loomvideo"));

        app.invoke_new_project();
        assert_eq!(*lock(&state.save_path), None);
        assert_eq!(lock(&state.session).project.name, "Untitled Project");
        assert_eq!(app.get_project_name().as_str(), "Untitled Project");
    }

    #[test]
    fn offline_sample_clips_are_labelled_without_source_paths() {
        let mut offline = Clip::new("clip", "Opening Scene", 2.0);
        assert_eq!(
            clip_display_name(&offline),
            "Opening Scene · offline sample"
        );
        offline.source_path = "/tmp/source.mov".into();
        assert_eq!(clip_display_name(&offline), "Opening Scene");
    }

    #[test]
    fn open_project_with_dialog_loads_path_and_updates_state() {
        let dir = std::env::temp_dir().join(format!("loom-video-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("open_test.loomvideo");

        let mut proj = VideoProject::new("loaded-proj", "Loaded Video Project");
        proj.tracks[0].clips.clear();
        let bytes = save_video_project(&proj).unwrap();
        std::fs::write(&file, bytes).unwrap();

        let scripted = ScriptedFileDialogs::new(vec![Some(file.clone())], vec![]);

        let (app, state) = test_app_and_state(scripted);
        app.invoke_open_project();

        assert_eq!(*lock(&state.save_path), Some(file));
        assert_eq!(lock(&state.session).project.name, "Loaded Video Project");
        assert_eq!(app.get_project_name().as_str(), "Loaded Video Project");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cancelled_open_leaves_current_session_untouched() {
        let scripted = ScriptedFileDialogs::new(vec![None], vec![]); // User clicked Cancel in native open dialog

        let (app, state) = test_app_and_state(scripted);
        let original_name = lock(&state.session).project.name.clone();

        app.invoke_open_project();
        assert_eq!(lock(&state.session).project.name, original_name);
        assert_eq!(app.get_status_left().as_str(), "Open cancelled");
    }

    #[test]
    fn save_untitled_prompts_dialog_and_writes_file() {
        let dir = std::env::temp_dir().join(format!("loom-video-save-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("saved_project.loomvideo");

        let scripted = ScriptedFileDialogs::new(vec![], vec![Some(file.clone())]);

        let (app, state) = test_app_and_state(scripted);
        assert_eq!(*lock(&state.save_path), None);

        app.invoke_save_project();

        assert_eq!(*lock(&state.save_path), Some(file.clone()));
        assert!(file.is_file());
        let read_bytes = std::fs::read(&file).unwrap();
        let loaded = load_video_project(&read_bytes).unwrap();
        assert_eq!(loaded.name, "Documentary Assembly");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_as_prompts_dialog_and_updates_path() {
        let dir = std::env::temp_dir().join(format!("loom-video-saveas-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file_v1 = dir.join("v1.loomvideo");
        let file_v2 = dir.join("v2.loomvideo");

        let scripted = ScriptedFileDialogs::new(vec![], vec![Some(file_v2.clone())]);

        let (app, state) = test_app_and_state(scripted);
        *lock(&state.save_path) = Some(file_v1);

        app.invoke_save_as_project();

        assert_eq!(*lock(&state.save_path), Some(file_v2.clone()));
        assert!(file_v2.is_file());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn timeline_callbacks_select_trim_move_split_and_undo() {
        let (app, state) = test_app_and_state(ScriptedFileDialogs::default());

        app.invoke_select_clip(1);
        assert_eq!(*lock(&state.selected_clip), 1);
        assert_eq!(app.get_active_clip_index(), 1);
        assert_eq!(app.get_clip_in_points().row_count(), 2);

        let original = lock(&state.session).project.tracks[0].clips[1].clone();
        app.invoke_trim_selected(0.5, 0.0);
        let trimmed = lock(&state.session).project.tracks[0].clips[1].clone();
        assert!(trimmed.start_time > original.start_time);
        assert!(trimmed.duration < original.duration);

        app.invoke_move_clip(1, 0.75);
        let moved = lock(&state.session).project.tracks[0].clips[1].start_time;
        assert!((moved - (trimmed.start_time + 0.75)).abs() < 1e-6);
        app.invoke_undo();
        let restored = lock(&state.session).project.tracks[0].clips[1].start_time;
        assert!((restored - trimmed.start_time).abs() < 1e-6);

        app.set_playhead_seconds(8.0);
        app.invoke_split_clip();
        assert_eq!(lock(&state.session).project.tracks[0].clips.len(), 3);
        assert!(app.get_can_undo());
    }

    #[test]
    fn timeline_gesture_commits_once_and_cancel_restores_baseline() {
        let (app, state) = test_app_and_state(ScriptedFileDialogs::default());
        app.set_snap_enabled(false);
        let baseline = lock(&state.session).project.clone();

        app.invoke_begin_clip_gesture(1, "Move".into());
        app.invoke_move_clip(1, 0.25);
        app.invoke_move_clip(1, 0.25);
        assert!(!lock(&state.session).can_undo());
        assert_ne!(lock(&state.session).project, baseline);

        app.invoke_end_clip_gesture();
        assert!(lock(&state.session).can_undo());
        app.invoke_undo();
        assert_eq!(lock(&state.session).project, baseline);
        assert!(!lock(&state.session).can_undo());

        app.invoke_begin_clip_gesture(1, "Move".into());
        app.invoke_move_clip(1, 0.5);
        app.invoke_cancel_clip_gesture();
        assert_eq!(lock(&state.session).project, baseline);
        assert!(!lock(&state.session).can_undo());
    }

    #[test]
    fn moving_clip_across_neighbor_keeps_clip_selected_after_sort() {
        let (app, state) = test_app_and_state(ScriptedFileDialogs::default());

        app.invoke_select_clip(0);
        let moved_id = lock(&state.session).project.tracks[0].clips[0].id.clone();
        app.invoke_move_clip(0, 10.0);

        let session = lock(&state.session);
        let clips = &session.project.tracks[0].clips;
        let moved_index = clips
            .iter()
            .position(|clip| clip.id == moved_id)
            .expect("moved clip remains in timeline");
        assert_eq!(moved_index, 1);
        assert_eq!(*lock(&state.selected_clip), moved_index);
        assert_eq!(app.get_active_clip_index(), moved_index as i32);
    }

    #[test]
    fn selecting_offline_clip_restores_synthetic_preview() {
        let (app, state) = test_app_and_state(ScriptedFileDialogs::default());
        state.preview_synthetic.store(false, Ordering::Release);
        app.set_preview_synthetic(false);

        app.invoke_select_clip(0);

        assert!(state.preview_synthetic.load(Ordering::Acquire));
        assert!(app.get_preview_synthetic());
        assert!(app.get_has_preview());
    }

    #[test]
    fn zero_delta_trim_does_not_create_history() {
        let (app, state) = test_app_and_state(ScriptedFileDialogs::default());
        assert!(!lock(&state.session).can_undo());
        app.invoke_trim_selected(0.0, 0.0);
        assert!(!lock(&state.session).can_undo());
    }

    #[test]
    fn preview_cache_reports_thumbnail_progress_and_failure() {
        let dir =
            std::env::temp_dir().join(format!("loom-video-preview-cache-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let source = dir.join("source.mp4");
        std::fs::write(&source, b"fixture").unwrap();
        let mut clip = Clip::new("clip", "Clip", 2.0);
        clip.source_path = source.to_string_lossy().into_owned();
        let identity = source_identity(&source);
        let mut cache = PreviewCache::default();
        assert_eq!(
            cache.status_for(&clip),
            "Thumbnail pending · waveform pending"
        );
        cache.mark_pending_at(&clip.id, &identity, 0.0);
        assert_eq!(
            cache.status_for(&clip),
            "Thumbnail pending · waveform pending"
        );
        cache.mark_thumbnail_ready_at(
            &clip.id,
            &identity,
            0.0,
            VideoFrame {
                width: 2,
                height: 2,
                pixels: vec![255; 16],
            },
        );
        assert_eq!(
            cache.status_for(&clip),
            "Thumbnail ready · waveform pending"
        );
        cache.mark_thumbnail_failed(&clip.id, &identity);
        assert_eq!(
            cache.status_for(&clip),
            "Thumbnail failed · waveform pending · retry on demand"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn empty_export_path_uses_mp4_save_dialog() {
        let dir =
            std::env::temp_dir().join(format!("loom-video-export-dialog-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let output = dir.join("chosen.mp4");
        let dialogs = Arc::new(RecordingDialogs::with_save_results([Some(output)]));
        let (app, _state) = test_app_and_state_with_dialogs(dialogs.clone());

        app.invoke_export_timeline("".into());

        let requests = lock(&dialogs.save_requests);
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].title, "Export Video Timeline");
        assert_eq!(
            requests[0].suggested_name.as_deref(),
            Some("Untitled-export.mp4")
        );
        assert_eq!(requests[0].filters[0].extensions, ["mp4"]);
        assert_eq!(
            app.get_status_left().as_str(),
            "FFmpeg/FFprobe are unavailable"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_reopen_preserves_trimmed_clip_state() {
        let dir = std::env::temp_dir().join(format!("loom-video-reopen-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("edited.loomvideo");
        let scripted = ScriptedFileDialogs::new([Some(file.clone())], []);
        let (app, state) = test_app_and_state(scripted);
        *lock(&state.save_path) = Some(file.clone());

        app.invoke_select_clip(0);
        app.invoke_trim_selected(0.5, 0.0);
        let expected_in = lock(&state.session).project.tracks[0].clips[0].in_point;
        app.invoke_save_project();
        assert!(file.is_file());
        app.invoke_open_project();
        let reopened_in = lock(&state.session).project.tracks[0].clips[0].in_point;
        assert!((reopened_in - expected_in).abs() < 1e-6);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cancel_export_callback_signals_active_worker() {
        let (app, state) = test_app_and_state(ScriptedFileDialogs::default());
        state.exporting.store(true, Ordering::Release);
        app.invoke_cancel_export();
        assert!(state.export_cancel.is_cancelled());
        state.exporting.store(false, Ordering::Release);
    }

    #[test]
    fn compact_layout_boundary_keeps_reference_width_stable() {
        // The breakpoint is owned by the shared Slint policy; the pure helper
        // keeps the boundary test independent from AppKit's main-thread window
        // requirement on macOS.
        assert!(compact_layout_for_breakpoint(1024, 1180.0));
        assert!(compact_layout_for_breakpoint(1179, 1180.0));
        assert!(!compact_layout_for_breakpoint(1180, 1180.0));
        assert!(!compact_layout_for_breakpoint(1440, 1180.0));
    }

    #[test]
    fn responsive_policy_transition_probes_are_exact() {
        set_platform();
        let app = VideoApp::new().expect("create VideoApp");
        let expected = [
            (441, true, true, false),
            (442, true, false, true),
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
            assert_eq!(compact_layout_for_width(&app, width), icon_only);
        }
    }

    #[test]
    fn compact_layout_disables_inspector_without_mutating_preference() {
        set_platform();
        let app = VideoApp::new().expect("create VideoApp");

        assert!(app.get_show_inspector());
        assert!(app.get_inspector_available());
        configure_responsive_layout(&app, 1179);
        assert!(!app.get_inspector_available());
        assert!(app.get_show_inspector());
        assert!(app.get_icon_only_toolbar());

        configure_responsive_layout(&app, 1180);
        assert!(app.get_inspector_available());
        assert!(app.get_show_inspector());
        assert!(!app.get_icon_only_toolbar());
    }

    #[test]
    fn compact_inspector_menu_action_does_not_mutate_preference() {
        set_platform();
        let app = VideoApp::new().expect("create VideoApp");
        configure_responsive_layout(&app, 1179);
        let menu = menus::install_video_menu(
            &app,
            build_standard_menu_bar(
                "Loom Video",
                vec![],
                vec![],
                vec![MenuItem::check("view.inspector", "Inspector", true)],
                vec![],
            ),
        );

        sync_menu_state(&menu, &app);
        assert!(matches!(
            menu.installed_menu_bar()
                .and_then(|bar| bar.find_item("view.inspector").cloned()),
            Some(MenuItem::Check {
                enabled: false,
                checked: false,
                ..
            })
        ));
        assert!(menu.dispatch_action("view.inspector").is_err());
        assert!(app.get_show_inspector());

        configure_responsive_layout(&app, 1180);
        sync_menu_state(&menu, &app);
        assert!(matches!(
            menu.installed_menu_bar()
                .and_then(|bar| bar.find_item("view.inspector").cloned()),
            Some(MenuItem::Check {
                enabled: true,
                checked: true,
                ..
            })
        ));
        menu.dispatch_action("view.inspector")
            .expect("dispatch available inspector menu action");
        assert!(!app.get_show_inspector());
        assert!(matches!(
            menu.installed_menu_bar()
                .and_then(|bar| bar.find_item("view.inspector").cloned()),
            Some(MenuItem::Check {
                enabled: true,
                checked: false,
                ..
            })
        ));
    }

    #[test]
    fn inspector_palette_action_respects_responsive_availability() {
        set_platform();
        let app = VideoApp::new().expect("create VideoApp");
        wire_palette(&app);

        configure_responsive_layout(&app, 1180);
        assert!(app.get_inspector_available());
        app.set_palette_query("inspector".into());
        rebuild_palette(&app, "inspector");
        assert_eq!(app.get_palette_commands().row_count(), 1);
        assert_eq!(
            app.get_palette_commands()
                .row_data(0)
                .expect("visible inspector command")
                .id,
            "video.inspector"
        );
        let before = app.get_show_inspector();
        app.invoke_palette_invoked(0);
        assert_ne!(app.get_show_inspector(), before);

        configure_responsive_layout(&app, 1179);
        assert!(!app.get_inspector_available());
        app.set_show_inspector(true);
        app.set_palette_query("inspector".into());
        rebuild_palette(&app, "inspector");
        assert_eq!(app.get_palette_commands().row_count(), 0);
        app.invoke_palette_invoked(0);
        assert!(app.get_show_inspector());
    }

    #[test]
    fn inspector_toggle_paths_keep_native_menu_check_in_sync() {
        set_platform();
        let app = VideoApp::new().expect("create VideoApp");
        configure_responsive_layout(&app, 1180);
        let menu = menus::install_video_menu(
            &app,
            build_standard_menu_bar(
                "Loom Video",
                vec![],
                vec![],
                vec![MenuItem::check("view.inspector", "Inspector", true)],
                vec![],
            ),
        );
        sync_menu_state(&menu, &app);
        wire_palette(&app);

        app.set_palette_query("inspector".into());
        rebuild_palette(&app, "inspector");
        app.invoke_palette_invoked(0);
        slint::platform::update_timers_and_animations();
        assert!(!app.get_show_inspector());
        assert!(matches!(
            menu.installed_menu_bar()
                .and_then(|bar| bar.find_item("view.inspector").cloned()),
            Some(MenuItem::Check {
                enabled: true,
                checked: false,
                ..
            })
        ));

        app.set_show_inspector(true);
        slint::platform::update_timers_and_animations();
        assert!(matches!(
            menu.installed_menu_bar()
                .and_then(|bar| bar.find_item("view.inspector").cloned()),
            Some(MenuItem::Check {
                enabled: true,
                checked: true,
                ..
            })
        ));
    }

    #[test]
    fn responsive_resize_rebuilds_palette_availability() {
        set_platform();
        let app = VideoApp::new().expect("create VideoApp");
        configure_responsive_layout(&app, 1180);
        let menu = menus::install_video_menu(
            &app,
            build_standard_menu_bar(
                "Loom Video",
                vec![],
                vec![],
                vec![MenuItem::check("view.inspector", "Inspector", true)],
                vec![],
            ),
        );
        wire_responsive_layout(&app, menu);
        wire_palette(&app);

        app.set_palette_query("inspector".into());
        rebuild_palette(&app, "inspector");
        assert_eq!(app.get_palette_commands().row_count(), 1);

        app.invoke_window_resized(1179.0);
        assert_eq!(app.get_palette_commands().row_count(), 0);

        app.invoke_window_resized(1180.0);
        assert_eq!(app.get_palette_commands().row_count(), 1);
    }

    #[test]
    fn monotonic_fallback_clock_exposes_seek_position() {
        let mut clock = PlaybackClock::start(2.0);
        assert_eq!(clock.source(), ClockSource::MonotonicFallback);
        assert!(clock.position() >= 2.0);
        clock.seek(4.5);
        assert!((clock.position() - 4.5).abs() < 0.05);
    }

    #[test]
    fn cross_clip_seek_keeps_source_change_status_through_refresh() {
        let (app, state) = test_app_and_state(ScriptedFileDialogs::default());
        *lock(&state.playback_clock) = Some(PlaybackClock::start_for_clip_with_status(
            0.0,
            Some("clip-1".into()),
            "Audio seek unavailable · monotonic fallback clock",
        ));

        app.invoke_seek(6.0);

        {
            let clock = lock(&state.playback_clock);
            let clock = clock.as_ref().expect("seek should retain a playback clock");
            assert_eq!(clock.source(), ClockSource::MonotonicFallback);
            assert_eq!(clock.active_clip_id(), None);
            assert_eq!(
                clock.audio_status(),
                "Audio source changed · monotonic fallback clock"
            );
        }
        assert_eq!(
            app.get_audio_output_status().as_str(),
            "Audio source changed · monotonic fallback clock"
        );

        refresh(&app, &state);
        assert_eq!(
            app.get_audio_output_status().as_str(),
            "Audio source changed · monotonic fallback clock"
        );
        app.invoke_stop_playback();
    }

    #[test]
    fn preview_generation_rejects_stale_results() {
        let generation = PreviewGeneration::default();
        let first = generation.next();
        let second = generation.next();
        assert!(generation.is_current(second));
        assert!(!generation.is_current(first));
    }

    #[test]
    fn audio_master_clock_tick_consumes_decoded_samples_and_stalls_without_them() {
        let Some(tools) = test_media_tools() else {
            return;
        };
        let dir =
            std::env::temp_dir().join(format!("loom-video-audio-clock-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let source = create_workflow_media(&tools, &dir).expect("create audio/video fixture");
        let probe = probe_media(&tools, &source).expect("probe audio/video fixture");
        assert!(probe.has_audio);
        let sample_rate = probe
            .audio_sample_rate
            .expect("audio fixture must expose a sample rate");

        let stalled_consumer = spawn_decoded_audio_consumer(&tools, &source, 999.0, sample_rate)
            .expect("spawn bounded local audio consumer");
        let mut stalled_clock = PlaybackClock::start_audio(0.0, stalled_consumer);
        std::thread::sleep(Duration::from_millis(100));
        let stalled_position = stalled_clock.position();
        assert_eq!(stalled_clock.tick(), stalled_position);

        let consumer = spawn_decoded_audio_consumer(&tools, &source, 0.0, sample_rate)
            .expect("spawn bounded local audio consumer");
        let mut clock = PlaybackClock::start_audio(0.0, consumer);
        assert_eq!(clock.source(), ClockSource::AudioMaster);
        let first_frame = decode_preview_frame(&tools, &source, clock.position(), 320, 180)
            .expect("decode first preview frame");
        let initial_position = clock.position();
        let deadline = Instant::now() + Duration::from_secs(4);
        let mut advanced_position = initial_position;
        while Instant::now() < deadline {
            advanced_position = clock.tick();
            if advanced_position > initial_position {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(
            advanced_position > initial_position,
            "decoded sample consumer never advanced the audio clock"
        );
        let second_frame = decode_preview_frame(&tools, &source, clock.position(), 320, 180)
            .expect("decode advanced preview frame");
        assert_ne!(first_frame.pixels, second_frame.pixels);
        clock.seek_with_source(1.0, 0.5);
        assert_eq!(clock.source(), ClockSource::AudioMaster);
        assert!((clock.position() - 1.0).abs() < 1e-6);
        assert!(
            (clock
                .audio
                .as_ref()
                .expect("audio clock should retain its consumer after seek")
                .consumer
                .start_time()
                - 0.5)
                .abs()
                < 1e-6
        );
        let seek_position = clock.position();
        let seek_deadline = Instant::now() + Duration::from_secs(4);
        let mut seek_advanced = seek_position;
        while Instant::now() < seek_deadline {
            seek_advanced = clock.tick();
            if seek_advanced > seek_position {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(
            seek_advanced > seek_position,
            "audio clock did not resume after source-aware seek"
        );
        drop(clock);
        drop(stalled_clock);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn terminal_audio_eof_switches_playing_controller_to_monotonic_fallback() {
        let Some(tools) = test_media_tools() else {
            return;
        };
        let dir = std::env::temp_dir().join(format!(
            "loom-video-audio-eof-controller-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let source = create_workflow_media(&tools, &dir).expect("create audio/video fixture");
        let sample_rate = probe_media(&tools, &source)
            .expect("probe audio/video fixture")
            .audio_sample_rate
            .expect("audio fixture must expose a sample rate");

        let mut project = sample_project();
        project.tracks[0].clips[0].source_path = source.to_string_lossy().into_owned();
        project.tracks[0].clips[0].duration = 6.0;
        project.tracks[0].clips[0].out_point = 6.0;
        let (app, state) = test_app_and_state_with_project(project, tools);
        let consumer = spawn_decoded_audio_consumer(
            state.media_tools().as_ref().unwrap(),
            &source,
            999.0,
            sample_rate,
        )
        .expect("spawn bounded local audio consumer");
        *lock(&state.playback_clock) = Some(PlaybackClock::start_audio_for_clip(
            0.0,
            consumer,
            Some("clip-1".into()),
            1.0,
        ));
        app.set_is_playing(true);

        let deadline = Instant::now() + Duration::from_secs(4);
        while Instant::now() < deadline
            && lock(&state.playback_clock)
                .as_ref()
                .is_some_and(|clock| clock.source() == ClockSource::AudioMaster)
        {
            assert!(advance_playback_tick(&app, &state));
            thread::sleep(Duration::from_millis(10));
        }

        assert!(app.get_is_playing());
        assert_eq!(
            lock(&state.playback_clock)
                .as_ref()
                .map(PlaybackClock::source),
            Some(ClockSource::MonotonicFallback)
        );
        assert_eq!(
            app.get_playback_clock_source().as_str(),
            "Monotonic fallback"
        );
        assert!(app
            .get_audio_output_status()
            .to_string()
            .contains("Audio stream ended"));
        app.invoke_stop_playback();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn same_clip_fallback_seek_rebuilds_audio_clock_and_preserves_unavailable_fallback() {
        let Some(tools) = test_media_tools() else {
            return;
        };
        let dir = std::env::temp_dir().join(format!(
            "loom-video-audio-fallback-seek-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let source = create_workflow_media(&tools, &dir).expect("create audio/video fixture");
        let sample_rate = probe_media(&tools, &source)
            .expect("probe audio/video fixture")
            .audio_sample_rate
            .expect("audio fixture must expose a sample rate");

        let mut project = sample_project();
        project.tracks[0].clips[0].source_path = source.to_string_lossy().into_owned();
        let (app, state) = test_app_and_state_with_project(project.clone(), tools.clone());
        let consumer = spawn_decoded_audio_consumer(
            state.media_tools().as_ref().unwrap(),
            &source,
            999.0,
            sample_rate,
        )
        .expect("spawn bounded local audio consumer");
        *lock(&state.playback_clock) = Some(PlaybackClock::start_audio_for_clip(
            0.0,
            consumer,
            Some("clip-1".into()),
            1.0,
        ));
        app.set_is_playing(true);

        let deadline = Instant::now() + Duration::from_secs(4);
        while Instant::now() < deadline
            && lock(&state.playback_clock)
                .as_ref()
                .is_some_and(|clock| clock.source() == ClockSource::AudioMaster)
        {
            assert!(advance_playback_tick(&app, &state));
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            lock(&state.playback_clock)
                .as_ref()
                .map(PlaybackClock::source),
            Some(ClockSource::MonotonicFallback)
        );
        assert_eq!(
            lock(&state.playback_clock)
                .as_ref()
                .and_then(|clock| clock.active_clip_id()),
            Some("clip-1")
        );

        app.invoke_seek(0.75);

        {
            let clock = lock(&state.playback_clock);
            let clock = clock
                .as_ref()
                .expect("same-clip seek should retain a playback clock");
            assert_eq!(clock.source(), ClockSource::AudioMaster);
            assert_eq!(clock.audio_clip_id(), Some("clip-1"));
            assert_eq!(clock.active_clip_id(), Some("clip-1"));
            assert!((clock.position() - 0.75).abs() < 1e-6);
            assert!(
                (clock
                    .audio
                    .as_ref()
                    .expect("same-clip fallback seek should reattach audio")
                    .consumer
                    .start_time()
                    - 0.75)
                    .abs()
                    < 1e-6
            );
        }
        assert_eq!(app.get_playback_clock_source().as_str(), "Audio master");

        let failed_tools = MediaTools {
            ffmpeg: dir.join("missing-ffmpeg"),
            ..tools
        };
        let (fallback_app, fallback_state) = test_app_and_state_with_project(project, failed_tools);
        *lock(&fallback_state.playback_clock) = Some(PlaybackClock::start_for_clip_with_status(
            0.0,
            Some("clip-1".into()),
            "Audio stream ended · monotonic fallback clock",
        ));

        fallback_app.invoke_seek(0.75);

        {
            let clock = lock(&fallback_state.playback_clock);
            let clock = clock
                .as_ref()
                .expect("failed consumer seek should retain a playback clock");
            assert_eq!(clock.source(), ClockSource::MonotonicFallback);
            assert_eq!(clock.active_clip_id(), Some("clip-1"));
            assert_eq!(
                clock.audio_status(),
                "Audio stream detected · decoded consumer unavailable; monotonic fallback clock"
            );
        }
        assert_eq!(
            fallback_app.get_audio_output_status().as_str(),
            "Audio stream detected · decoded consumer unavailable; monotonic fallback clock"
        );

        fallback_app.invoke_stop_playback();
        app.invoke_stop_playback();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn audio_master_boundary_rebuilds_consumer_for_next_clip() {
        let Some(tools) = test_media_tools() else {
            return;
        };
        let dir = std::env::temp_dir().join(format!(
            "loom-video-audio-boundary-controller-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let source = create_workflow_media(&tools, &dir).expect("create audio/video fixture");

        let mut project = sample_project();
        let source_path = source.to_string_lossy().into_owned();
        let first = &mut project.tracks[0].clips[0];
        first.source_path = source_path.clone();
        first.duration = 0.1;
        first.in_point = 0.0;
        first.out_point = 0.1;
        let second = &mut project.tracks[0].clips[1];
        second.source_path = source_path;
        second.start_time = 0.1;
        second.duration = 0.2;
        second.in_point = 1.25;
        second.out_point = 1.65;
        second.playback_rate = 2.0;
        let (app, state) = test_app_and_state_with_project(project, tools);
        let setup = build_playback_clock(&state, 0.0);
        assert_eq!(setup.clock.source(), ClockSource::AudioMaster);
        *lock(&state.playback_clock) = Some(setup.clock);
        app.set_is_playing(true);

        let deadline = Instant::now() + Duration::from_secs(8);
        while Instant::now() < deadline
            && lock(&state.playback_clock)
                .as_ref()
                .and_then(PlaybackClock::audio_clip_id)
                != Some("clip-2")
        {
            assert!(advance_playback_tick(&app, &state));
            thread::sleep(Duration::from_millis(10));
        }

        {
            let clock = lock(&state.playback_clock);
            let clock = clock
                .as_ref()
                .expect("boundary should retain playback clock");
            assert_eq!(clock.source(), ClockSource::AudioMaster);
            assert_eq!(clock.audio_clip_id(), Some("clip-2"));
            let position = clock.position();
            let expected_source_time = 1.25 + (position - 0.1) * 2.0;
            let actual_source_time = clock
                .audio
                .as_ref()
                .expect("next clip should have decoded audio")
                .consumer
                .start_time();
            assert!((actual_source_time - expected_source_time).abs() < 0.08);
        }
        app.invoke_stop_playback();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn waveform_cache_survives_thumbnail_seek_and_invalidates_source() {
        let dir =
            std::env::temp_dir().join(format!("loom-video-waveform-cache-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let source_a = dir.join("source-a.mp4");
        let source_b = dir.join("source-b.mp4");
        std::fs::write(&source_a, b"a").unwrap();
        std::fs::write(&source_b, b"b").unwrap();
        let identity_a = source_identity(&source_a);
        let identity_b = source_identity(&source_b);
        let mut cache = PreviewCache::default();
        let peaks = vec![(-0.5, 0.5), (-0.25, 0.25)];

        cache.mark_pending_at("clip", &identity_a, 0.0);
        cache.mark_waveform_ready("clip", &identity_a, peaks.clone());
        assert_eq!(
            cache.cached_waveform("clip", &identity_a),
            Some(peaks.clone())
        );

        cache.mark_pending_at("clip", &identity_a, 0.75);
        assert_eq!(cache.cached_waveform("clip", &identity_a), Some(peaks));

        cache.mark_pending_at("clip", &identity_b, 0.0);
        assert!(cache.cached_waveform("clip", &identity_b).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn preview_request_generates_waveform_and_serves_cached_frame() {
        set_platform();
        let Some(tools) = test_media_tools() else {
            return;
        };
        let dir = std::env::temp_dir().join(format!(
            "loom-video-preview-cache-hit-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let source = create_workflow_media(&tools, &dir).expect("create preview fixture");
        let app = VideoApp::new().expect("create VideoApp");
        let mut project = sample_project();
        project.tracks[0].clips[0].source_path = source.to_string_lossy().into_owned();
        project.tracks[0].clips[0].duration = 4.0;
        project.tracks[0].clips[0].out_point = 4.0;
        let state = Arc::new(AppState {
            saved_project: Mutex::new(project.clone()),
            session: Mutex::new(VideoSession::new(project)),
            save_path: Mutex::new(None),
            dialogs: Arc::new(ScriptedFileDialogs::default()),
            selected_clip: Mutex::new(0),
            preview: Mutex::new(Some(procedural_preview())),
            preview_synthetic: AtomicBool::new(true),
            tools: Mutex::new(Some(tools)),
            exporting: AtomicBool::new(false),
            export_cancel: ExportCancellation::default(),
            preview_generation: PreviewGeneration::default(),
            preview_cancel: Mutex::new(None),
            preview_in_flight: AtomicBool::new(false),
            preview_cache: Mutex::new(PreviewCache::default()),
            preview_cache_hits: AtomicU64::new(0),
            waveform_cache_hits: AtomicU64::new(0),
            gesture: Mutex::new(None),
            playback_clock: Mutex::new(None),
        });
        let clip = lock(&state.session).project.tracks[0].clips[0].clone();

        request_preview(state.clone(), app.as_weak(), 0.0);
        let deadline = Instant::now() + Duration::from_secs(12);
        loop {
            let ready = lock(&state.preview_cache)
                .entries
                .iter()
                .find(|entry| entry.clip_id == clip.id)
                .map(|entry| {
                    entry.thumbnail == CacheState::Ready
                        && entry.waveform == CacheState::Ready
                        && entry
                            .waveform_peaks
                            .as_ref()
                            .is_some_and(|peaks| !peaks.is_empty())
                })
                .unwrap_or(false);
            if ready || Instant::now() >= deadline {
                assert!(ready, "preview cache did not become ready");
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        let cached = lock(&state.preview_cache)
            .cached_frame(&clip.id, &source_identity(&source), 0.0)
            .expect("generated preview frame should be cached");
        assert!(!cached.pixels.is_empty());

        let identity = source_identity(&source);
        let first_peaks = lock(&state.preview_cache)
            .waveform_for(&clip.id, &identity)
            .map(|peaks| peaks.to_vec())
            .expect("generated waveform peaks should be available");
        assert!(!first_peaks.is_empty());

        request_preview_internal(state.clone(), app.as_weak(), 0.75, true);
        let waveform_hit_deadline = Instant::now() + Duration::from_secs(12);
        loop {
            let ready = lock(&state.preview_cache)
                .entries
                .iter()
                .find(|entry| entry.clip_id == clip.id && entry.source_identity == identity)
                .map(|entry| {
                    entry.thumbnail == CacheState::Ready
                        && (entry.frame_time - 0.75).abs() <= 1e-3
                        && entry.waveform == CacheState::Ready
                })
                .unwrap_or(false);
            if ready || Instant::now() >= waveform_hit_deadline {
                assert!(ready, "seeked preview did not become ready");
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        assert_eq!(
            lock(&state.preview_cache)
                .waveform_for(&clip.id, &identity)
                .expect("waveform should survive thumbnail seek"),
            first_peaks.as_slice()
        );
        assert_eq!(state.waveform_cache_hits.load(Ordering::Acquire), 1);

        // A second request at the same time serves both projections directly
        // from cache; the status text is the user-visible waveform projection.
        request_preview_internal(state.clone(), app.as_weak(), 0.75, true);
        assert_eq!(state.preview_cache_hits.load(Ordering::Acquire), 1);
        assert_eq!(state.waveform_cache_hits.load(Ordering::Acquire), 2);
        assert!(!state.preview_in_flight.load(Ordering::Acquire));
        let served = lock(&state.preview)
            .as_ref()
            .cloned()
            .expect("cached seek frame should be served");
        assert_ne!(served.pixels, cached.pixels);
        assert!(app
            .get_status_left()
            .to_string()
            .contains(&format!("waveform {} bins", first_peaks.len())));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn timeline_zoom_16_scroll_reaches_second_clip_after_refresh() {
        // UI-19 reproduction: the sample project spans 16.5 s with the second
        // clip starting at 6 s. At 16x zoom only ~1.03 s is visible, so the
        // second clip is reachable only if the scroll offset can move across
        // the full [0, duration - visible] range and refresh() does not snap
        // the zoom back to 4x (which would shrink that range and destroy the
        // viewport the user scrolled to).
        let (app, state) = test_app_and_state(ScriptedFileDialogs::default());
        assert_eq!(app.get_timeline_duration(), 16.5);

        app.set_timeline_zoom(16.0);
        // Let the queued zoom-change handler run (it re-anchors scroll on
        // the playhead) before setting the scroll under test, mirroring
        // timeline_zoom_change_keeps_playhead_anchored_in_ui.
        slint::platform::update_timers_and_animations();
        app.set_timeline_scroll(6.0);
        refresh(&app, &state);
        assert_eq!(
            app.get_timeline_zoom(),
            16.0,
            "refresh must preserve the 16x zoom the Slint slider/menu allow"
        );
        assert!(
            (app.get_timeline_scroll() - 6.0).abs() < 1e-4,
            "scroll to the second clip start must survive refresh at 16x, got {}",
            app.get_timeline_scroll()
        );

        app.set_timeline_scroll(999.0);
        refresh(&app, &state);
        assert!(
            (app.get_timeline_scroll() - 15.46875).abs() < 1e-4,
            "scroll must clamp to duration - visible at 16x (16.5 - 1.03125), got {}",
            app.get_timeline_scroll()
        );

        app.set_timeline_scroll(-5.0);
        refresh(&app, &state);
        assert_eq!(app.get_timeline_scroll(), 0.0);
    }

    #[test]
    fn timeline_zoom_change_keeps_playhead_anchored_in_ui() {
        // Playhead at 12 s of 16.5 s: at 1x it sits at fraction 12/16.5 of
        // the lane. Zooming to 16x through the same property the slider,
        // buttons, wheel, and menus all set must re-anchor the scroll so
        // the playhead keeps that fraction (scroll 11.25 at 16x) instead
        // of vanishing past the right edge at scroll 0.
        let (app, state) = test_app_and_state(ScriptedFileDialogs::default());
        app.set_playhead_seconds(12.0);
        app.set_timeline_zoom(16.0);
        slint::platform::update_timers_and_animations();
        assert!(
            (app.get_timeline_scroll() - 11.25).abs() < 1e-3,
            "zoom must anchor on the playhead, got scroll {}",
            app.get_timeline_scroll()
        );
        refresh(&app, &state);
        assert_eq!(app.get_timeline_zoom(), 16.0);
        assert!(
            (app.get_timeline_scroll() - 11.25).abs() < 1e-3,
            "anchored scroll must survive refresh, got {}",
            app.get_timeline_scroll()
        );
    }

    #[test]
    fn timeline_wheel_events_scroll_and_zoom_the_viewport() {
        // Headless wheel path: Slint TouchAreas forward delta_x/delta_y and
        // the lane width to these callbacks; Rust owns the math.
        let (app, _state) = test_app_and_state(ScriptedFileDialogs::default());
        app.set_timeline_zoom(16.0);
        // Pump queued zoom-change handlers first, so no pending anchor
        // pass can overwrite the wheel-scroll assertions below.
        slint::platform::update_timers_and_animations();

        // Plain wheel down (delta_y < 0) scrolls forward by
        // 100/800 of the 1.03125 s visible span at 16x.
        app.invoke_timeline_wheel_scroll(0.0, -100.0, 800.0);
        assert!(
            (app.get_timeline_scroll() - 100.0 / 800.0 * 1.03125).abs() < 1e-4,
            "wheel down must scroll forward, got {}",
            app.get_timeline_scroll()
        );
        app.invoke_timeline_wheel_scroll(0.0, 100.0, 800.0);
        assert!(app.get_timeline_scroll().abs() < 1e-4);

        // Ctrl+wheel (via the zoom callback) zooms in one factor step and
        // re-anchors on the playhead at its lane fraction. Establish that
        // precondition explicitly with handlers pumped at each step: from
        // 1x (whole timeline visible) the playhead sits at 12/16.5, and
        // zooming to 8x anchors it there. (Previously this relied on the
        // queued 16x handler coalescing into the 8x change.)
        app.set_timeline_zoom(1.0);
        slint::platform::update_timers_and_animations();
        app.set_playhead_seconds(12.0);
        app.set_timeline_zoom(8.0);
        slint::platform::update_timers_and_animations();
        let precondition = (12.0 - f64::from(app.get_timeline_scroll())) / (16.5 / 8.0);
        assert!(
            (precondition - 12.0 / 16.5).abs() < 1e-3,
            "setup must anchor the playhead at 8x, got fraction {precondition}"
        );
        app.invoke_timeline_wheel_zoom(120.0);
        slint::platform::update_timers_and_animations();
        let zoom = f64::from(app.get_timeline_zoom());
        assert!((zoom - 8.8).abs() < 1e-3, "wheel zoom must step 8x -> 8.8x");
        let visible = 16.5 / zoom;
        let fraction = (12.0 - f64::from(app.get_timeline_scroll())) / visible;
        assert!(
            (fraction - 12.0 / 16.5).abs() < 1e-3,
            "wheel zoom must keep the playhead fraction, got {fraction}"
        );
    }

    #[test]
    fn dirty_state_tracks_project_edits_until_saved() {
        let (_app, state) = test_app_and_state(ScriptedFileDialogs::default());
        assert!(!state.is_dirty(), "freshly loaded sample project is clean");
        lock(&state.session).project.name = "Edited Timeline".into();
        assert!(state.is_dirty(), "renaming the project is an unsaved edit");
        state.mark_saved();
        assert!(!state.is_dirty(), "saving clears the dirty state");
    }

    #[test]
    fn loom_ffmpeg_override_only_honors_nonempty_values() {
        assert_eq!(
            ffmpeg_override_path(Some(std::ffi::OsStr::new("/opt/ffmpeg/bin/ffmpeg"))),
            Some(PathBuf::from("/opt/ffmpeg/bin/ffmpeg"))
        );
        assert_eq!(ffmpeg_override_path(None), None);
        assert_eq!(ffmpeg_override_path(Some(std::ffi::OsStr::new(""))), None);
    }

    #[test]
    fn generated_media_fixture_probes_imports_thumbnails_trims_and_recovers_missing() {
        // UI-25: real generated media (lavfi) through probe, import,
        // thumbnail decode, and trim, then missing-media recovery on the
        // deleted fixture. Skips cleanly when ffmpeg is absent.
        let Some(tools) = test_media_tools() else {
            return;
        };
        let dir = std::env::temp_dir().join(format!("loom-video-generated-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let source = create_generated_media_fixture(&tools, &dir);

        // Probe metadata matches the generated fixture. MediaProbe has
        // no codec field, so codec names are asserted via ffprobe JSON.
        let probe = probe_media(&tools, &source).expect("probe generated fixture");
        assert_eq!((probe.width, probe.height), (160, 90));
        assert!(
            probe.duration > 0.8 && probe.duration < 1.3,
            "1 s fixture probed as {} s",
            probe.duration
        );
        assert!(probe.has_audio, "sine fixture must probe with audio");
        assert_eq!(probe.audio_sample_rate, Some(48000));
        assert!(
            (probe.frame_rate - 10.0).abs() < 1.0,
            "fixture frame rate probed as {}",
            probe.frame_rate
        );
        let codec_output = Command::new(&tools.ffprobe)
            .args([
                "-v",
                "error",
                "-show_entries",
                "stream=codec_name",
                "-of",
                "json",
            ])
            .arg(&source)
            .output()
            .expect("run ffprobe codec check");
        let codec_text = String::from_utf8_lossy(&codec_output.stdout);
        assert!(
            codec_text.contains("\"mpeg4\"") && codec_text.contains("\"aac\""),
            "expected mpeg4+aac fixture codecs, got: {codec_text}"
        );

        // Thumbnail/preview decode against the real fixture.
        let frame = decode_preview_frame(&tools, &source, 0.0, 160, 90)
            .expect("decode generated thumbnail");
        assert_eq!((frame.width, frame.height), (160, 90));
        assert_eq!(frame.pixels.len(), 160 * 90 * 4);
        assert!(frame.pixels.iter().any(|byte| *byte != 0));

        // Import path: probe-driven clip creation in the controller.
        let (app, state) = test_app_and_state_with_project(sample_project(), tools.clone());
        let clips_before_import = lock(&state.session).project.total_clips();
        app.invoke_import_media(source.to_string_lossy().into_owned().into());
        let imported = {
            let session = lock(&state.session);
            assert_eq!(
                session.project.total_clips(),
                clips_before_import + 1,
                "import must append exactly one clip"
            );
            assert_eq!((session.project.width, session.project.height), (160, 90));
            timeline_clips(&session.project)
                .iter()
                .find(|clip| clip.source_path == source.to_string_lossy())
                .map(|clip| (*clip).clone())
                .expect("imported clip must reference the generated fixture")
        };
        assert!(
            (imported.duration - probe.duration).abs() < 0.05,
            "imported duration {} must match probe {}",
            imported.duration,
            probe.duration
        );

        // Trim path against the imported real-media clip.
        app.invoke_trim_selected(0.2, 0.0);
        let trimmed_duration = {
            let session = lock(&state.session);
            timeline_clips(&session.project)
                .iter()
                .find(|clip| clip.source_path == source.to_string_lossy())
                .map(|clip| clip.duration)
                .expect("trimmed clip must remain on the timeline")
        };
        assert!(
            trimmed_duration < imported.duration - 0.15
                && trimmed_duration > imported.duration - 0.25,
            "trim must shorten the imported clip: {imported} -> {trimmed_duration}",
            imported = imported.duration
        );

        // Missing-media recovery: deleting the fixture makes probe,
        // thumbnail decode, and a repeat import fail truthfully without
        // adding a clip or claiming success.
        std::fs::remove_file(&source).unwrap();
        let probe_error =
            probe_media(&tools, &source).expect_err("deleted fixture must fail to probe");
        assert!(
            probe_error.contains("media does not exist"),
            "unexpected missing-media error: {probe_error}"
        );
        assert!(decode_preview_frame(&tools, &source, 0.0, 160, 90).is_err());
        let clips_before_missing_import = lock(&state.session).project.total_clips();
        app.invoke_import_media(source.to_string_lossy().into_owned().into());
        assert_eq!(
            lock(&state.session).project.total_clips(),
            clips_before_missing_import,
            "missing-media import must not add a clip"
        );
        assert!(
            app.get_status_left().contains("Probe failed"),
            "missing-media import must report the probe failure, got: {}",
            app.get_status_left()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn playback_tick_follows_playhead_past_right_edge_but_seek_does_not_scroll() {
        let (app, state) = test_app_and_state(ScriptedFileDialogs::default());
        app.set_timeline_zoom(16.0);
        app.set_timeline_scroll(0.0);

        // Paused scrubbing: seeking past the right edge never scrolls.
        app.invoke_seek(12.0);
        assert_eq!(app.get_playhead_seconds(), 12.0);
        assert!(
            app.get_timeline_scroll().abs() < 1e-4,
            "paused seek must not auto-scroll, got {}",
            app.get_timeline_scroll()
        );

        // Playing: a tick with the playhead past the right edge (at 16x
        // only ~1.03 s is visible) re-anchors it at 90% of the lane.
        *lock(&state.playback_clock) = Some(PlaybackClock::start_for_clip_with_status(
            5.0,
            Some("clip-1".into()),
            "No audio stream · monotonic fallback clock",
        ));
        app.set_is_playing(true);
        app.set_timeline_scroll(0.0);
        assert!(advance_playback_tick(&app, &state));
        let playhead = f64::from(app.get_playhead_seconds());
        let expected_scroll = playhead - 0.9 * (16.5 / 16.0);
        assert!(
            (f64::from(app.get_timeline_scroll()) - expected_scroll).abs() < 0.02,
            "playing tick must follow the playhead: scroll {} expected ~{expected_scroll} (playhead {playhead})",
            app.get_timeline_scroll()
        );

        // Manual scroll-ahead during playback is respected: with the
        // playhead left of the viewport, the next tick leaves the
        // manual scroll alone (follow resumes on right-edge exit).
        *lock(&state.playback_clock) = Some(PlaybackClock::start_for_clip_with_status(
            2.0,
            Some("clip-1".into()),
            "No audio stream · monotonic fallback clock",
        ));
        app.set_is_playing(true);
        app.set_timeline_scroll(8.0);
        assert!(advance_playback_tick(&app, &state));
        assert!(
            (f64::from(app.get_timeline_scroll()) - 8.0).abs() < 1e-3,
            "manual scroll-ahead during playback must be respected, got {}",
            app.get_timeline_scroll()
        );
        app.invoke_stop_playback();
    }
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

#[cfg(test)]
#[path = "primary_toolbar_tests.rs"]
mod primary_toolbar_tests;
