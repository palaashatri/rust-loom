// These tests drive a POSIX shell script in place of FFmpeg.
#![cfg(unix)]

use loom_media_runtime::{CompiledRender, GpuBackend, MediaRuntimeError};

fn failing_render(script: &str) -> CompiledRender {
    let dir = std::env::temp_dir().join(format!("render-failure-{}", std::process::id()));
    CompiledRender {
        program: "sh".into(),
        // `execute` puts its progress options before the last argument.
        arguments: vec!["-c".into(), script.into(), "x".into()],
        output: dir.join("out.mp4"),
        backend: GpuBackend::Cpu,
        gpu_stages: Vec::new(),
        cpu_stages: Vec::new(),
    }
}

#[test]
fn a_failed_render_reports_the_encoder_diagnostic_not_only_its_status() {
    let render = failing_render("echo 'Invalid data found when processing input' >&2; exit 3");
    let error = render.execute(|_| {}).unwrap_err();
    let MediaRuntimeError::Process(message) = error else {
        panic!("expected a process failure, got {error:?}");
    };
    assert!(
        message.contains("Invalid data found when processing input"),
        "{message}"
    );
}

#[test]
fn only_a_bounded_tail_of_diagnostics_is_kept() {
    let render =
        failing_render("i=0; while [ $i -lt 100 ]; do echo line$i >&2; i=$((i+1)); done; exit 1");
    let MediaRuntimeError::Process(message) = render.execute(|_| {}).unwrap_err() else {
        panic!("expected a process failure");
    };
    assert!(message.contains("line99"), "{message}");
    assert!(!message.contains("line0;"), "{message}");
}
