use super::*;

fn fake_capabilities(filters: &[&str], accelerators: &[&str]) -> MediaCapabilities {
    MediaCapabilities {
        ffmpeg: PathBuf::from("/usr/bin/ffmpeg"),
        version: "ffmpeg test".into(),
        hardware_accelerators: accelerators.iter().map(|value| (*value).into()).collect(),
        filters: filters.iter().map(|value| (*value).into()).collect(),
        encoders: BTreeSet::new(),
    }
}

#[test]
fn backend_selection_requires_real_filter_support() {
    let capabilities = fake_capabilities(&["overlay_vulkan"], &["vulkan"]);
    assert_eq!(
        capabilities
            .select_backend(&[GpuBackend::Cuda, GpuBackend::Vulkan], true)
            .expect("backend"),
        GpuBackend::Vulkan
    );
    assert_eq!(
        capabilities
            .select_backend(&[GpuBackend::Cuda], true)
            .expect("fallback"),
        GpuBackend::Cpu
    );
}

#[test]
fn render_graph_compiles_gpu_overlay_and_reports_cpu_effects() {
    let temporary = tempfile::tempdir().expect("tempdir");
    let source = temporary.path().join("source.png");
    fs::write(&source, b"not decoded during planning").expect("source");
    let graph = RenderGraph {
        background_rgba: 0x101010ff,
        layers: vec![RenderLayer {
            id: "foreground".into(),
            source,
            source_start_seconds: 0.0,
            source_duration_seconds: None,
            transform: Transform2D::default(),
            effects: vec![Effect::Contrast(1.2), Effect::Opacity(0.8)],
            visible: true,
        }],
        output: RenderOutput {
            width: 1920,
            height: 1080,
            frames_per_second: 30.0,
            duration_seconds: Some(1.0),
            path: temporary.path().join("out.mp4"),
            codec: "h264_nvenc".into(),
            pixel_format: "yuv420p".into(),
            bitrate: Some("12M".into()),
        },
    };
    let capabilities = fake_capabilities(&["overlay_cuda", "scale_cuda"], &["cuda"]);
    let compiled = graph
        .compile(&capabilities, GpuBackend::Cuda)
        .expect("compile");
    assert!(compiled.gpu_stages.contains(&"overlay_cuda".into()));
    assert!(compiled.gpu_stages.contains(&"scale_cuda".into()));
    assert!(compiled.cpu_stages.contains(&"contrast".into()));
    assert!(compiled
        .arguments
        .iter()
        .any(|argument| argument == "-filter_complex"));
}

#[test]
fn bounded_queue_drops_oldest_and_reports_count() {
    let queue = BoundedQueue::new(2).expect("queue");
    queue.push(1).expect("push");
    queue.push(2).expect("push");
    queue.push(3).expect("push");
    assert_eq!(queue.dropped().expect("dropped"), 1);
    assert_eq!(queue.pop().expect("pop"), Some(2));
    assert_eq!(queue.pop().expect("pop"), Some(3));
}

#[test]
fn audio_master_clock_advances_from_rendered_frames() {
    let mut clock = PlaybackClock::new(48_000, Duration::from_secs(2)).expect("clock");
    clock.start();
    clock.audio_frames_rendered(24_000);
    let position = clock.position();
    assert!(position >= Duration::from_millis(2499));
    assert!(position <= Duration::from_millis(2501));
}

#[test]
fn sync_controller_drops_late_and_holds_early_video() {
    let controller = AvSyncController::default();
    assert_eq!(
        controller.video_action(Duration::from_millis(900), Duration::from_secs(1)),
        SyncAction::DropVideo
    );
    assert!(matches!(
        controller.video_action(Duration::from_millis(1100), Duration::from_secs(1)),
        SyncAction::HoldVideo(_)
    ));
    assert_eq!(
        controller.video_action(Duration::from_secs(2), Duration::from_secs(1)),
        SyncAction::Discontinuity
    );
}

#[test]
fn preview_frame_size_is_checked() {
    let configuration = PreviewConfiguration {
        source: PathBuf::from("missing"),
        width: 1920,
        height: 1080,
        frames_per_second: 30.0,
        sample_rate: 48_000,
        channels: 2,
        start_seconds: 0.0,
        video_queue_frames: 3,
        audio_queue_frames: 8,
    };
    assert_eq!(configuration.video_frame_bytes().expect("bytes"), 8_294_400);
}

#[cfg(unix)]
#[test]
fn a_preview_decoder_blocked_on_its_output_is_stopped_from_another_thread() {
    use std::os::unix::fs::PermissionsExt;
    let temporary = tempfile::tempdir().expect("tempdir");
    // A stand-in FFmpeg that never writes a frame, so reads of its output block.
    let ffmpeg = temporary.path().join("fake-ffmpeg");
    fs::write(&ffmpeg, "#!/bin/sh\nexec sleep 30\n").expect("fake ffmpeg");
    fs::set_permissions(&ffmpeg, fs::Permissions::from_mode(0o755)).expect("permissions");
    let source = temporary.path().join("clip.mp4");
    fs::write(&source, b"not a real clip").expect("clip");
    let capabilities = MediaCapabilities {
        ffmpeg,
        version: String::new(),
        hardware_accelerators: Default::default(),
        filters: Default::default(),
        encoders: Default::default(),
    };
    let configuration = PreviewConfiguration {
        source,
        width: 64,
        height: 64,
        frames_per_second: 25.0,
        sample_rate: 48_000,
        channels: 2,
        start_seconds: 0.0,
        video_queue_frames: 1,
        audio_queue_frames: 1,
    };
    let mut session = PreviewSession::start(capabilities, configuration).expect("start");
    let kill = session.kill_handle();
    let (done_send, done) = std::sync::mpsc::channel::<bool>();
    let reader = std::thread::spawn(move || {
        let ended = session.decode_video_frame().is_err();
        let _ = done_send.send(ended);
    });

    std::thread::sleep(Duration::from_millis(100));
    kill.kill();
    let ended = done.recv_timeout(Duration::from_secs(10));
    assert_eq!(
        ended,
        Ok(true),
        "the blocked read did not return after the kill"
    );
    reader.join().expect("reader thread");
}
