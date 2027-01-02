use super::*;

#[cfg(test)]
mod tests {
    use super::*;
    use loom_desktop::ScriptedFileDialogs;

    fn test_app_and_state(scripted: ScriptedFileDialogs) -> (EncodeApp, Arc<AppState>) {
        set_platform();
        let app = EncodeApp::new().expect("create EncodeApp");
        let queue = sample_queue();
        let state = Arc::new(AppState {
            saved_queue: Mutex::new(queue.clone()),
            queue: Mutex::new(queue.clone()),
            history: Mutex::new(QueueHistory::default()),
            save_path: Mutex::new(None),
            dialogs: Arc::new(scripted),
            backend: Mutex::new(None),
            cancel: AtomicBool::new(false),
            running: AtomicBool::new(false),
        });
        wire_application(&app, state.clone());
        refresh(&app, &queue, None, false);
        update_history_controls(&app, &state, &queue);
        (app, state)
    }

    // UI-25 (#86): generate a tiny real-media fixture with lavfi and run
    // it through the live Start Queue path when ffmpeg is present,
    // skipping cleanly otherwise. The LOOM_FFMPEG seam mirrors
    // loom-motion/loom-video: a non-empty override names the ffmpeg
    // executable; empty/unset falls back to PATH discovery.
    fn ffmpeg_override_path(value: Option<&std::ffi::OsStr>) -> Option<PathBuf> {
        value.filter(|value| !value.is_empty()).map(PathBuf::from)
    }

    fn backend_for_ffmpeg(path: &Path) -> Result<(EncoderBackend, PathBuf), String> {
        let backend = configured_backend(path)?;
        let sibling = path.with_file_name(if cfg!(windows) {
            "ffprobe.exe"
        } else {
            "ffprobe"
        });
        let ffprobe = if sibling.is_file() {
            sibling
        } else {
            PathBuf::from(if cfg!(windows) {
                "ffprobe.exe"
            } else {
                "ffprobe"
            })
        };
        media_setup::version(&ffprobe, "ffprobe")?;
        Ok((backend, ffprobe))
    }

    fn test_backend() -> Option<(EncoderBackend, PathBuf)> {
        if let Some(path) = ffmpeg_override_path(std::env::var_os("LOOM_FFMPEG").as_deref()) {
            match backend_for_ffmpeg(&path) {
                Ok(pair) => return Some(pair),
                Err(error) => {
                    eprintln!(
                        "LOOM_FFMPEG override unusable ({error}); falling back to PATH discovery"
                    );
                }
            }
        }
        let bare = PathBuf::from(if cfg!(windows) {
            "ffmpeg.exe"
        } else {
            "ffmpeg"
        });
        match backend_for_ffmpeg(&bare) {
            Ok(pair) => Some(pair),
            Err(error) => {
                eprintln!("skipping real-media encode test: {error}");
                None
            }
        }
    }

    fn create_generated_video_fixture(backend: &EncoderBackend, dir: &Path) -> PathBuf {
        let path = dir.join("generated-input.mp4");
        let output = std::process::Command::new(&backend.executable)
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

    fn install_queue(state: &AppState, queue: EncodeQueue) {
        *state.saved_queue.lock().unwrap() = queue.clone();
        *state.queue.lock().unwrap() = queue;
    }

    fn wait_for_queue_idle(state: &AppState) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while state.running.load(Ordering::SeqCst) {
            assert!(
                Instant::now() < deadline,
                "encode worker did not finish within 10 seconds"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn invalid_backend_selection_preserves_queue_and_reports_error() {
        let (app, state) = test_app_and_state(ScriptedFileDialogs::new(
            vec![Some(PathBuf::from("/nonexistent/loom-ffmpeg"))],
            vec![],
        ));
        let before = snapshot(&state).queue_digest();
        app.invoke_choose_backend();
        assert_eq!(snapshot(&state).queue_digest(), before);
        assert!(state.backend().is_none());
        assert!(app.get_setup_error().contains("Cannot run"));
    }

    #[test]
    fn unavailable_backend_guidance_matches_recovery_actions() {
        let (app, _) = test_app_and_state(ScriptedFileDialogs::default());

        assert_eq!(
            app.get_backend_version().as_str(),
            "Choose an FFmpeg executable or use Check again"
        );
    }

    #[test]
    fn window_title_marks_unsaved_queue_edits() {
        let (app, state) = test_app_and_state(ScriptedFileDialogs::default());
        crate::update_history_controls(&app, &state, &crate::snapshot(&state));
        assert!(!app.get_unsaved());
        state.queue.lock().unwrap().name = "Edited Queue".into();
        crate::update_history_controls(&app, &state, &crate::snapshot(&state));
        assert!(app.get_unsaved());
    }

    #[test]
    fn new_queue_creates_untitled_clean_state() {
        let scripted = ScriptedFileDialogs::default();
        let (app, state) = test_app_and_state(scripted);
        *state.save_path.lock().unwrap() = Some(PathBuf::from("/tmp/existing.loomencode"));

        app.invoke_new_queue();
        assert_eq!(*state.save_path.lock().unwrap(), None);
        assert_eq!(state.queue.lock().unwrap().name, "Untitled Batch Queue");
        assert_eq!(app.get_queue_name().as_str(), "Untitled Batch Queue");
    }

    #[test]
    fn open_queue_with_dialog_loads_path_and_updates_state() {
        let dir = std::env::temp_dir().join(format!("loom-encode-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("open_test.loomencode");

        let mut q = EncodeQueue::new("loaded-queue", "Loaded Batch Queue");
        q.jobs.clear();
        let bytes = save_encode_queue(&q).unwrap();
        std::fs::write(&file, bytes).unwrap();

        let scripted = ScriptedFileDialogs::new(vec![Some(file.clone())], vec![]);

        let (app, state) = test_app_and_state(scripted);
        app.invoke_open_queue();

        assert_eq!(*state.save_path.lock().unwrap(), Some(file));
        assert_eq!(state.queue.lock().unwrap().name, "Loaded Batch Queue");
        assert_eq!(app.get_queue_name().as_str(), "Loaded Batch Queue");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cancelled_open_leaves_current_queue_untouched() {
        let scripted = ScriptedFileDialogs::new(vec![None], vec![]);

        let (app, state) = test_app_and_state(scripted);
        let original_name = state.queue.lock().unwrap().name.clone();

        app.invoke_open_queue();
        assert_eq!(state.queue.lock().unwrap().name, original_name);
        assert_eq!(app.get_status_left().as_str(), "Open cancelled");
    }

    #[test]
    fn save_untitled_prompts_dialog_and_writes_file() {
        let dir = std::env::temp_dir().join(format!("loom-encode-save-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("saved_queue.loomencode");

        let scripted = ScriptedFileDialogs::new(vec![], vec![Some(file.clone())]);

        let (app, state) = test_app_and_state(scripted);
        assert_eq!(*state.save_path.lock().unwrap(), None);

        app.invoke_save_queue();

        assert_eq!(*state.save_path.lock().unwrap(), Some(file.clone()));
        assert!(file.is_file());
        let read_bytes = std::fs::read(&file).unwrap();
        let loaded = load_encode_queue(&read_bytes).unwrap();
        assert_eq!(loaded.name, "Local Delivery Queue");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_as_prompts_dialog_and_updates_path() {
        let dir = std::env::temp_dir().join(format!("loom-encode-saveas-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file_v1 = dir.join("v1.loomencode");
        let file_v2 = dir.join("v2.loomencode");

        let scripted = ScriptedFileDialogs::new(vec![], vec![Some(file_v2.clone())]);

        let (app, state) = test_app_and_state(scripted);
        *state.save_path.lock().unwrap() = Some(file_v1);

        app.invoke_save_as_queue();

        assert_eq!(*state.save_path.lock().unwrap(), Some(file_v2.clone()));
        assert!(file_v2.is_file());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn queue_configuration_callbacks_update_typed_fields_and_history() {
        let dir = std::env::temp_dir().join(format!("loom-encode-config-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let source = dir.join("camera.mov");
        let subtitle = dir.join("captions.srt");
        let output = dir.join("camera.mp4");
        let scripted = ScriptedFileDialogs::new(
            [Some(source.clone()), Some(subtitle.clone())],
            [Some(output.clone())],
        );
        let (app, state) = test_app_and_state(scripted);

        app.invoke_choose_source();
        app.invoke_choose_output();
        app.invoke_choose_subtitles();
        app.invoke_audio_codec_changed("opus".into());
        app.invoke_subtitle_mode_changed(3);
        app.invoke_metadata_copy_changed(false);
        app.invoke_collision_policy_changed(1);

        let queue = state.queue.lock().unwrap();
        let job = &queue.jobs[queue.active_job_index];
        assert_eq!(job.source_file, source.to_string_lossy());
        assert_eq!(job.output_file, output.to_string_lossy());
        assert_eq!(
            job.subtitles.path.as_deref(),
            Some(subtitle.to_string_lossy().as_ref())
        );
        assert_eq!(job.audio.codec, "opus");
        assert_eq!(job.subtitles.mode, SubtitleMode::ConvertSrt);
        assert!(!job.metadata.copy);
        assert_eq!(
            job.destination.collision_policy,
            DestinationCollisionPolicy::Rename
        );
        assert!(app.get_can_undo());
        drop(queue);

        // A plain-text DataTransfer is the same payload used by the native
        // DropArea bridge, so this exercises the real drop callback path.
        app.invoke_source_dropped(DataTransfer::from(SharedString::from("/tmp/dropped.mov")));
        assert_eq!(
            state.queue.lock().unwrap().jobs[0].source_file,
            "/tmp/dropped.mov"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn add_move_remove_callbacks_keep_selection_and_undo_coherent() {
        let scripted = ScriptedFileDialogs::default();
        let (app, state) = test_app_and_state(scripted);
        app.invoke_add_job();
        {
            let queue = state.queue.lock().unwrap();
            assert_eq!(queue.active_job_index, 1);
            assert_eq!(queue.selected_job_indices, vec![1]);
        }
        app.invoke_move_job(1, 0);
        {
            let queue = state.queue.lock().unwrap();
            assert_eq!(queue.active_job_index, 0);
            assert_eq!(queue.selected_job_indices, vec![0]);
            assert_eq!(queue.jobs[0].id, "job-2");
        }
        assert!(app.get_can_undo());
        app.invoke_remove_job();
        let queue = state.queue.lock().unwrap();
        assert_eq!(queue.jobs.len(), 1);
        assert_eq!(queue.selected_job_indices, vec![0]);
    }

    #[test]
    fn responsive_layout_switches_at_the_compact_breakpoint() {
        set_platform();
        let app = EncodeApp::new().expect("create EncodeApp");

        configure_responsive_layout(&app, (1179, 800));
        assert!(app.get_compact_layout());

        configure_responsive_layout(&app, (1180, 800));
        assert!(!app.get_compact_layout());
    }

    #[test]
    fn responsive_policy_transition_probes_are_exact() {
        set_platform();
        let app = EncodeApp::new().expect("create EncodeApp");
        let expected = [
            (445, true, true, false),
            (446, true, false, true),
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
            configure_responsive_width(&app, width);
            assert_eq!(app.get_icon_only_toolbar(), icon_only);
            assert_eq!(app.get_overflow_toolbar(), overflow);
            assert_eq!(app.get_labeled_toolbar(), labeled);
        }
    }

    #[test]
    fn dialog_requests_omit_empty_parent_for_bare_filenames() {
        let source = source_file_request(Some(Path::new("source.mov")));
        let subtitle = subtitle_file_request(Some(Path::new("captions.srt")));
        let output = output_file_request(Some(Path::new("output.mp4")), None);
        let queue_open = open_queue_request(Some(Path::new("queue.loomencode")));
        let queue_save = save_queue_request(Some(Path::new("queue.loomencode")));

        assert!(source.initial_directory.is_none());
        assert!(subtitle.initial_directory.is_none());
        assert!(output.initial_directory.is_none());
        assert!(queue_open.initial_directory.is_none());
        assert!(queue_save.initial_directory.is_none());
    }

    #[test]
    fn dropped_file_uri_preserves_root_and_decodes_escapes() {
        let transfer = DataTransfer::from(SharedString::from("file:///tmp/encode%20source.mov"));
        assert_eq!(
            dropped_path(&transfer),
            Some("/tmp/encode source.mov".into())
        );

        let transfer = DataTransfer::from(SharedString::from("file:////tmp/encode.mov"));
        assert_eq!(dropped_path(&transfer), Some("//tmp/encode.mov".into()));
    }

    #[test]
    fn drop_targets_expose_default_accessible_chooser_actions() {
        let inspector = include_str!("../ui/encode_inspector.slint");
        assert!(inspector.contains(
            "accessible-action-default => { if (!root.running) { root.choose-source(); } }"
        ));
        assert!(inspector.contains(
            "accessible-action-default => { if (!root.running) { root.choose-output(); } }"
        ));
    }

    #[test]
    fn dirty_state_tracks_queue_edits_until_saved() {
        let (_app, state) = test_app_and_state(ScriptedFileDialogs::default());
        assert!(!state.is_dirty(), "sample queue starts clean");
        {
            let mut queue = state
                .queue
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            queue.name = "Edited Queue".into();
        }
        assert!(state.is_dirty(), "renaming the queue is an unsaved edit");
        state.mark_saved();
        assert!(!state.is_dirty());
        assert!(!crate::menus::dispatch_encode_command(
            &_app,
            "view.inspector"
        ));
    }

    fn multi_job_queue() -> EncodeQueue {
        let mut queue = EncodeQueue::new("multi-queue", "Multi Job Queue");
        queue.jobs.clear();
        for index in 1..=3 {
            queue.add_job(EncodeJob::new(
                format!("job-{index}"),
                format!("src-{index}.mov"),
                format!("out-{index}.mp4"),
                EncodePreset::h264_1080p(),
            ));
        }
        queue.selected_job_indices = vec![0, 2];
        queue
    }

    #[test]
    fn undo_redo_chain_restores_exact_queues_and_new_edit_clears_redo() {
        let (app, state) = test_app_and_state(ScriptedFileDialogs::default());
        let q0 = snapshot(&state);
        app.invoke_add_job();
        let q1 = snapshot(&state);
        app.invoke_move_job(1, 0);
        let q2 = snapshot(&state);
        assert_ne!(q0, q1);
        assert_ne!(q1, q2);

        app.invoke_undo();
        assert_eq!(snapshot(&state), q1);
        app.invoke_undo();
        assert_eq!(snapshot(&state), q0);
        assert!(!app.get_can_undo());
        assert!(app.get_can_redo());

        app.invoke_redo();
        assert_eq!(snapshot(&state), q1);
        app.invoke_redo();
        assert_eq!(snapshot(&state), q2);
        assert!(!app.get_can_redo());

        // A fresh edit after undo clears the redo stack.
        app.invoke_undo();
        assert_eq!(snapshot(&state), q1);
        assert!(app.get_can_redo());
        app.invoke_source_changed("changed-source.mov".into());
        assert!(!app.get_can_redo());
        let after_edit = snapshot(&state);
        app.invoke_redo();
        assert_eq!(snapshot(&state), after_edit);
        app.invoke_undo();
        assert_eq!(snapshot(&state), q1);
    }

    #[test]
    fn undo_restores_pre_edit_meta_and_redo_restores_selection_drift() {
        let (app, state) = test_app_and_state(ScriptedFileDialogs::default());
        let custom = multi_job_queue();
        *state.queue.lock().unwrap() = custom.clone();
        *state.saved_queue.lock().unwrap() = custom.clone();
        refresh(&app, &custom, None, false);

        app.invoke_add_job();
        // Selection is runtime state: moving it after the edit records no
        // checkpoint, but undo/redo still swap the whole queue state.
        app.invoke_select_job(1);
        let drifted = snapshot(&state);
        assert_eq!(drifted.active_job_index, 1);
        assert_eq!(drifted.selected_job_indices, vec![1]);

        app.invoke_undo();
        assert_eq!(snapshot(&state), custom);
        app.invoke_redo();
        assert_eq!(snapshot(&state), drifted);
    }

    #[test]
    fn undo_after_save_point_marks_dirty_and_redo_cleans() {
        let (app, state) = test_app_and_state(ScriptedFileDialogs::default());
        assert!(!state.is_dirty());
        app.invoke_source_changed("edited.mov".into());
        assert!(state.is_dirty());
        state.mark_saved();
        assert!(!state.is_dirty());

        app.invoke_undo();
        assert!(state.is_dirty(), "undo past the save point re-dirties");
        assert_eq!(snapshot(&state).jobs[0].source_file, "sample-input.mov");
        app.invoke_redo();
        assert!(!state.is_dirty());
        assert_eq!(snapshot(&state).jobs[0].source_file, "edited.mov");
    }

    #[test]
    fn noop_edits_do_not_checkpoint() {
        let (app, state) = test_app_and_state(ScriptedFileDialogs::default());
        let q0 = snapshot(&state);
        app.invoke_retry_job();
        app.invoke_move_job(0, 0);
        app.invoke_source_changed("sample-input.mov".into());
        assert!(!app.get_can_undo());
        assert_eq!(snapshot(&state), q0);
    }

    #[test]
    fn history_cap_evicts_oldest_entries() {
        // 128 mirrors the history limit: after 130 adds only the newest
        // 128 checkpoints survive, so 128 undos land on the 3-job queue.
        let (app, state) = test_app_and_state(ScriptedFileDialogs::default());
        for _ in 0..130 {
            app.invoke_add_job();
        }
        assert_eq!(snapshot(&state).jobs.len(), 131);
        for _ in 0..128 {
            app.invoke_undo();
        }
        assert_eq!(snapshot(&state).jobs.len(), 3);
        assert!(!app.get_can_undo());
        app.invoke_undo();
        assert_eq!(snapshot(&state).jobs.len(), 3);
        app.invoke_redo();
        assert_eq!(snapshot(&state).jobs.len(), 4);
    }

    #[test]
    fn queue_reorder_controls_have_a_non_clipping_hit_target() {
        let queue = include_str!("../ui/encode_queue.slint");
        assert!(queue.contains("min-width: 48px;"));
        assert!(queue.contains("preferred-width: 48px;"));
        assert!(queue.contains("ToolbarIconButton"));
        assert!(!queue.contains("ToolbarButton"));
        assert!(!queue.contains("min-width: 28px;"));
        assert_eq!(queue.matches("horizontal-stretch: 1;").count(), 3);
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

    /// Unique temp directory removed on drop, including assert panics.
    struct IsolatedMediaDir(PathBuf);

    impl IsolatedMediaDir {
        fn new() -> Self {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let dir = std::env::temp_dir().join(format!(
                "loom-encode-generated-{}-{nanos}",
                std::process::id()
            ));
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for IsolatedMediaDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn generated_media_encodes_through_start_queue_and_missing_input_fails_cleanly() {
        // UI-25: real generated media (lavfi) through the media-setup
        // readiness probe and the app's Start Queue execution path
        // (plan -> probe_duration -> execute_job_with_cancel), then a
        // missing-input job. Skips cleanly when ffmpeg/ffprobe absent.
        let Some((backend, ffprobe)) = test_backend() else {
            return;
        };
        assert!(
            backend.version.starts_with("ffmpeg version"),
            "readiness probe must report the ffmpeg version, got {:?}",
            backend.version
        );
        let media_dir = IsolatedMediaDir::new();
        let dir = media_dir.0.clone();
        let source = create_generated_video_fixture(&backend, &dir);
        let output = dir.join("generated-output.mp4");

        let (app, state) = test_app_and_state(ScriptedFileDialogs::default());
        *state.backend.lock().unwrap() = Some(backend.clone());
        let mut job = EncodeJob::new(
            "generated-job",
            source.to_string_lossy(),
            output.to_string_lossy(),
            EncodePreset::h264_1080p(),
        );
        job.video.bitrate_kbps = 200;
        job.audio.bitrate_kbps = 64;
        let mut queue = EncodeQueue::new("generated-queue", "Generated Media Queue");
        queue.jobs.clear();
        queue.add_job(job);
        install_queue(&state, queue.clone());
        refresh(&app, &queue, Some(&backend), false);
        assert!(app.get_backend_available());
        assert_eq!(app.get_backend_version().as_str(), backend.version.as_str());
        assert!(
            app.get_can_start(),
            "ready backend + valid job must enable Start"
        );

        let started = Instant::now();
        app.invoke_start_queue();
        wait_for_queue_idle(&state);
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "generated encode must stay bounded, took {:?}",
            started.elapsed()
        );
        let finished = snapshot(&state)
            .jobs
            .into_iter()
            .next()
            .expect("generated job remains in queue");
        assert_eq!(
            finished.status,
            JobStatus::Complete,
            "real encode must complete, got {:?}",
            finished.status
        );
        assert!(output.is_file(), "encoded output must exist");
        assert!(
            std::fs::metadata(&output).unwrap().len() > 0,
            "encoded output must be non-empty"
        );

        // The app's own probe path (the same probe_duration the Start
        // Queue worker runs before executing) reports a real duration.
        let duration = probe_duration(&backend, &output)
            .expect("probe encoded output")
            .expect("encoded output must report a duration");
        assert!(
            (0.8..1.5).contains(&duration),
            "1 s fixture encoded output probed as {duration} s"
        );
        // Resolution and codec via the sibling ffprobe the probe path uses.
        let probe_output = std::process::Command::new(&ffprobe)
            .args([
                "-v",
                "error",
                "-select_streams",
                "v:0",
                "-show_entries",
                "stream=width,height,codec_name",
                "-of",
                "default=noprint_wrappers=1",
            ])
            .arg(&output)
            .output()
            .expect("run ffprobe on encoded output");
        assert!(probe_output.status.success());
        let probe_text = String::from_utf8_lossy(&probe_output.stdout);
        assert!(
            probe_text.contains("width=160")
                && probe_text.contains("height=90")
                && probe_text.contains("codec_name=h264"),
            "encoded output must be 160x90 h264, got: {probe_text}"
        );

        // Missing-input job: clean failed status, no output claimed.
        let missing = dir.join("missing-input.mp4");
        let missing_output = dir.join("missing-output.mp4");
        assert!(
            probe_duration(&backend, &missing)
                .unwrap_err()
                .to_string()
                .contains("input does not exist"),
            "probe of a missing input must fail truthfully"
        );
        let mut missing_job = EncodeJob::new(
            "missing-job",
            missing.to_string_lossy(),
            missing_output.to_string_lossy(),
            EncodePreset::h264_1080p(),
        );
        missing_job.video.bitrate_kbps = 200;
        let mut missing_queue = EncodeQueue::new("missing-queue", "Missing Media Queue");
        missing_queue.jobs.clear();
        missing_queue.add_job(missing_job);
        install_queue(&state, missing_queue);
        app.invoke_start_queue();
        wait_for_queue_idle(&state);
        let failed = snapshot(&state)
            .jobs
            .into_iter()
            .next()
            .expect("missing-input job remains in queue");
        match &failed.status {
            JobStatus::Failed(message) => assert!(
                message.contains("input does not exist"),
                "missing-input failure must be truthful, got: {message}"
            ),
            other => panic!("missing-input job must fail, got {other:?}"),
        }
        assert!(
            !missing_output.exists(),
            "missing-input job must not claim an output file"
        );
    }

    #[test]
    fn selecting_a_job_updates_the_unsaved_indicator() {
        let (app, state) = test_app_and_state(ScriptedFileDialogs::default());
        install_queue(&state, multi_job_queue());
        crate::update_history_controls(&app, &state, &crate::snapshot(&state));
        assert!(!app.get_unsaved(), "freshly saved queue starts clean");
        app.invoke_select_job(1);
        assert!(
            app.get_unsaved(),
            "changing the active job is an unsaved edit"
        );
    }

    #[test]
    fn worker_progress_refresh_updates_the_unsaved_indicator() {
        let (app, state) = test_app_and_state(ScriptedFileDialogs::default());
        let mut queue = multi_job_queue();
        install_queue(&state, queue.clone());
        crate::update_history_controls(&app, &state, &queue);
        assert!(!app.get_unsaved());
        queue.jobs[0].status = JobStatus::Encoding { progress: 0.5 };
        refresh_running_progress(&app, &state, &queue, None);
        assert!(
            app.get_unsaved(),
            "a progress snapshot that differs from saved is unsaved"
        );
    }

    #[test]
    fn download_page_launch_failure_is_shown_in_ui_with_address() {
        let (app, _state) = test_app_and_state(ScriptedFileDialogs::default());
        crate::media_setup::open_download_page_with(&app, |url, _| {
            assert_eq!(url, crate::media_setup::FFMPEG_DOWNLOAD_PAGE);
            Err(std::io::Error::other("no browser"))
        });
        let message = app.get_setup_error().to_string();
        assert!(
            message.contains("https://ffmpeg.org/download.html"),
            "{message}"
        );
        assert!(message.contains("no browser"), "{message}");
        assert!(message.contains("retry"), "{message}");
    }

    #[test]
    fn download_page_retry_clears_its_own_failure_only() {
        set_platform();
        let app = crate::EncodeApp::new().expect("create EncodeApp");
        crate::media_setup::open_download_page_with(&app, |_, _| {
            Err(std::io::Error::other("no browser"))
        });
        crate::media_setup::open_download_page_with(&app, |_, _| Ok(()));
        assert_eq!(app.get_setup_error().to_string(), "");
        app.set_setup_error("unrelated".into());
        crate::media_setup::open_download_page_with(&app, |_, _| Ok(()));
        assert_eq!(app.get_setup_error().to_string(), "unrelated");
    }

    #[test]
    fn download_page_launch_success_leaves_setup_notice_clear() {
        let (app, _state) = test_app_and_state(ScriptedFileDialogs::default());
        crate::media_setup::open_download_page_with(&app, |_, _| Ok(()));
        assert_eq!(app.get_setup_error().to_string(), "");
    }
}

#[cfg(test)]
mod wave_e_tests {
    use super::*;
    use loom_desktop::NativeMenuBar;

    #[test]
    fn encode_help_menu_is_enabled_and_projected_into_local_menu() {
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
        let app = EncodeApp::new().unwrap();
        let _ = crate::menus::sync(&app, &service);
        let labels: Vec<String> = app
            .get_local_menu_labels()
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert!(labels.iter().any(|l| l == "Help"), "{labels:?}");
    }

    #[test]
    fn encode_help_dispatch_opens_shortcuts_palette_and_about_dialog() {
        loom_test_support::capture::set_platform();
        let app = EncodeApp::new().unwrap();
        assert!(crate::menus::dispatch_encode_command(
            &app,
            "help.shortcuts"
        ));
        assert!(app.get_palette_open());
        assert!(crate::menus::dispatch_encode_command(&app, "help.about"));
        assert!(app.get_about_open());
        assert!(!app.get_about_version().is_empty());
    }

    #[test]
    fn encode_inspector_tabs_fit_and_switch_at_1280_and_900() {
        loom_test_support::capture::set_platform();
        let app = EncodeApp::new().unwrap();
        for (w, h) in [(1280.0_f32, 800.0_f32), (900.0_f32, 680.0_f32)] {
            app.window().set_size(slint::LogicalSize::new(w, h));
            for tab in 0..=3 {
                app.set_inspector_tab(tab);
                assert_eq!(app.get_inspector_tab(), tab);
            }
        }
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

/// One suite minimum (#162): 920 x 680 logical px fits a 1280 x 720 display
/// with platform chrome. Source-checked so the declared window cannot drift.
#[test]
fn window_minimum_matches_the_creative_suite_minimum() {
    let source = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/ui/app.slint"))
        .expect("read root window source");
    let start = source
        .find("export component EncodeApp inherits Window")
        .expect("root window");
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
    let app = EncodeApp::new().expect("create EncodeApp");
    const LABELS: [&str; 3] = ["Add Job", "Remove", "Start Queue"];
    const PRIMARY: [&str; 1] = ["Start Queue"];
    for scale in [1.0_f32, 1.25, 1.5, 2.0] {
        for rtl in [false, true] {
            for width in [920_u32, 1180, 1280] {
                app.global::<Theme>().set_text_scale(scale);
                app.set_rtl(rtl);
                configure_responsive_width(&app, width);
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
