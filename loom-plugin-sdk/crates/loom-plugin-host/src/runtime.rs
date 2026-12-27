use std::fs;
use std::io::{self, ErrorKind, Read, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use crate::{validate_wasm_module, HostError, InstalledPlugin, MAX_CAPTURE_BYTES};

/// A fully validated request to invoke one installed plugin function.
#[derive(Debug, Clone)]
pub struct PluginInvocation {
    /// Installed plugin to execute.
    pub plugin: InstalledPlugin,
    /// Function exported by the guest. This normally equals the manifest entry.
    pub function: String,
    /// Positional string arguments passed after the module path.
    pub arguments: Vec<String>,
    /// Bytes written to guest stdin.
    pub stdin: Vec<u8>,
}

impl PluginInvocation {
    /// Build an invocation for the plugin's declared entry point and validate
    /// that the installed module exports it.
    pub fn declared(plugin: &InstalledPlugin) -> Result<PluginInvocation, HostError> {
        let bytes = fs::read(&plugin.wasm_path)?;
        let info = validate_wasm_module(&bytes, plugin.manifest.resource_limits.max_memory_bytes)?;
        if !info.exports_function(&plugin.manifest.entry.function) {
            return Err(HostError::InvalidWasm(format!(
                "declared entry function {:?} is not exported",
                plugin.manifest.entry.function
            )));
        }
        Ok(PluginInvocation {
            plugin: plugin.clone(),
            function: plugin.manifest.entry.function.clone(),
            arguments: Vec::new(),
            stdin: Vec::new(),
        })
    }
}

/// Captured result of a local plugin invocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvocationResult {
    /// Guest process exit code, or `None` when terminated by a signal.
    pub exit_code: Option<i32>,
    /// Captured standard output.
    pub stdout: Vec<u8>,
    /// Captured standard error.
    pub stderr: Vec<u8>,
    /// Wall-clock duration in milliseconds.
    pub duration_ms: u128,
}

/// Local Wasmtime command-line backend.
///
/// Loom never downloads a runtime. Discovery checks `LOOM_WASMTIME` first,
/// then the current `PATH`. The guest receives no network or filesystem
/// preopens by default, preserving the manifest's deny-by-default contract.
#[derive(Debug, Clone)]
pub struct ExternalWasmtimeRuntime {
    executable: PathBuf,
}

enum WorkerEvent {
    Stdin(io::Result<()>),
    Stdout(Result<Vec<u8>, HostError>),
    Stderr(Result<Vec<u8>, HostError>),
}

impl ExternalWasmtimeRuntime {
    /// Discover a local `wasmtime` executable.
    pub fn discover() -> Result<ExternalWasmtimeRuntime, HostError> {
        if let Some(path) = std::env::var_os("LOOM_WASMTIME") {
            let path = PathBuf::from(path);
            if path.is_file() {
                return Ok(ExternalWasmtimeRuntime { executable: path });
            }
        }
        find_executable("wasmtime")
            .map(|executable| ExternalWasmtimeRuntime { executable })
            .ok_or_else(|| {
                HostError::RuntimeUnavailable(
                    "install Wasmtime locally or set LOOM_WASMTIME".into(),
                )
            })
    }

    /// Construct a backend using an explicit executable path.
    pub fn new(executable: PathBuf) -> Result<ExternalWasmtimeRuntime, HostError> {
        if executable.is_file() {
            Ok(ExternalWasmtimeRuntime { executable })
        } else {
            Err(HostError::RuntimeUnavailable(format!(
                "{} is not a file",
                executable.display()
            )))
        }
    }

    /// Execute an invocation with the manifest CPU limit enforced as a
    /// wall-clock timeout and bounded output capture.
    pub fn invoke(&self, request: &PluginInvocation) -> Result<InvocationResult, HostError> {
        let cancel = AtomicBool::new(false);
        self.invoke_with_cancel(request, &cancel)
    }

    /// Execute an invocation with an external cancellation flag alongside the
    /// manifest wall-clock timeout and bounded output capture.
    pub fn invoke_with_cancel(
        &self,
        request: &PluginInvocation,
        cancel: &AtomicBool,
    ) -> Result<InvocationResult, HostError> {
        let verified = PluginInvocation::declared(&request.plugin)?;
        if verified.function != request.function {
            let bytes = fs::read(&request.plugin.wasm_path)?;
            let info = validate_wasm_module(
                &bytes,
                request.plugin.manifest.resource_limits.max_memory_bytes,
            )?;
            if !info.exports_function(&request.function) {
                return Err(HostError::InvalidWasm(format!(
                    "requested function {:?} is not exported",
                    request.function
                )));
            }
        }
        let mut command = Command::new(&self.executable);
        command
            .arg("run")
            .arg("--invoke")
            .arg(&request.function)
            .arg(&request.plugin.wasm_path)
            .args(&request.arguments)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        let timeout = Duration::from_millis(
            request
                .plugin
                .manifest
                .resource_limits
                .max_cpu_ms_per_call
                .max(1),
        );
        let started = Instant::now();
        let deadline = started + timeout;
        let mut child = command
            .spawn()
            .map_err(|error| HostError::Execution(error.to_string()))?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| HostError::Execution("runtime stdin pipe missing".into()))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| HostError::Execution("runtime stdout pipe missing".into()))?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| HostError::Execution("runtime stderr pipe missing".into()))?;

        let stop = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::channel();

        let stdin_bytes = request.stdin.clone();
        let stop_stdin = Arc::clone(&stop);
        let tx_stdin = tx.clone();
        thread::spawn(move || {
            let res = write_chunked(stdin, &stdin_bytes, &stop_stdin);
            let _ = tx_stdin.send(WorkerEvent::Stdin(res));
        });

        let stop_stdout = Arc::clone(&stop);
        let tx_stdout = tx.clone();
        thread::spawn(move || {
            let res = read_bounded(stdout, MAX_CAPTURE_BYTES, &stop_stdout);
            if res.is_err() {
                stop_stdout.store(true, Ordering::SeqCst);
            }
            let _ = tx_stdout.send(WorkerEvent::Stdout(res));
        });

        let stop_stderr = Arc::clone(&stop);
        thread::spawn(move || {
            let res = read_bounded(stderr, MAX_CAPTURE_BYTES, &stop_stderr);
            if res.is_err() {
                stop_stderr.store(true, Ordering::SeqCst);
            }
            let _ = tx.send(WorkerEvent::Stderr(res));
        });

        let mut stdin_res: Option<io::Result<()>> = None;
        let mut stdout_res: Option<Result<Vec<u8>, HostError>> = None;
        let mut stderr_res: Option<Result<Vec<u8>, HostError>> = None;
        let mut exit_status = None;

        loop {
            if cancel.load(Ordering::Relaxed) {
                stop.store(true, Ordering::SeqCst);
                if exit_status.is_none() {
                    let _ = child.kill();
                    let _ = child.wait();
                }
                return Err(HostError::Execution("invocation cancelled".into()));
            }

            while let Ok(event) = rx.try_recv() {
                match event {
                    WorkerEvent::Stdin(r) => stdin_res = Some(r),
                    WorkerEvent::Stdout(r) => stdout_res = Some(r),
                    WorkerEvent::Stderr(r) => stderr_res = Some(r),
                }
            }

            if matches!(stdout_res, Some(Err(_))) {
                let Some(Err(err)) = stdout_res.take() else {
                    unreachable!();
                };
                stop.store(true, Ordering::SeqCst);
                if exit_status.is_none() {
                    let _ = child.kill();
                    let _ = child.wait();
                }
                return Err(err);
            }
            if matches!(stderr_res, Some(Err(_))) {
                let Some(Err(err)) = stderr_res.take() else {
                    unreachable!();
                };
                stop.store(true, Ordering::SeqCst);
                if exit_status.is_none() {
                    let _ = child.kill();
                    let _ = child.wait();
                }
                return Err(err);
            }

            if exit_status.is_none() {
                exit_status = child
                    .try_wait()
                    .map_err(|error| HostError::Execution(error.to_string()))?;
            }

            if let (Some(status), Some(Ok(out)), Some(Ok(err))) =
                (exit_status, stdout_res.as_ref(), stderr_res.as_ref())
            {
                stop.store(true, Ordering::SeqCst);
                if let Some(Err(stdin_err)) = stdin_res {
                    if stdin_err.kind() != ErrorKind::BrokenPipe {
                        return Err(HostError::Execution(stdin_err.to_string()));
                    }
                }
                return Ok(InvocationResult {
                    exit_code: status.code(),
                    stdout: out.clone(),
                    stderr: err.clone(),
                    duration_ms: started.elapsed().as_millis(),
                });
            }

            let now = Instant::now();
            if now >= deadline {
                stop.store(true, Ordering::SeqCst);
                if exit_status.is_none() {
                    let _ = child.kill();
                    let _ = child.wait();
                }
                return Err(HostError::Execution(format!(
                    "invocation exceeded {} ms limit",
                    timeout.as_millis()
                )));
            }

            let wait = deadline
                .saturating_duration_since(now)
                .min(Duration::from_millis(5));
            match rx.recv_timeout(wait) {
                Ok(WorkerEvent::Stdin(r)) => stdin_res = Some(r),
                Ok(WorkerEvent::Stdout(r)) => stdout_res = Some(r),
                Ok(WorkerEvent::Stderr(r)) => stderr_res = Some(r),
                Err(mpsc::RecvTimeoutError::Timeout)
                | Err(mpsc::RecvTimeoutError::Disconnected) => {}
            }
        }
    }
}

fn write_chunked(mut writer: impl Write, data: &[u8], stop: &AtomicBool) -> io::Result<()> {
    for chunk in data.chunks(8192) {
        if stop.load(Ordering::Relaxed) {
            return Ok(());
        }
        writer.write_all(chunk)?;
    }
    writer.flush()
}

fn read_bounded(
    mut reader: impl Read,
    limit: usize,
    stop: &AtomicBool,
) -> Result<Vec<u8>, HostError> {
    let mut bytes = Vec::new();
    let mut buf = [0_u8; 8192];
    loop {
        if stop.load(Ordering::Relaxed) {
            return Ok(bytes);
        }
        let n = reader.read(&mut buf)?;
        if n == 0 {
            return Ok(bytes);
        }
        if bytes.len() + n > limit {
            return Err(HostError::Execution(
                "runtime output exceeded capture limit".into(),
            ));
        }
        bytes.extend_from_slice(&buf[..n]);
    }
}

fn find_executable(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    for directory in std::env::split_paths(&path) {
        let candidate = directory.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
        #[cfg(windows)]
        {
            let candidate = directory.join(format!("{name}.exe"));
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use loom_plugin_manifest::parse_manifest;
    use std::os::unix::fs::PermissionsExt;
    use tempfile::TempDir;

    fn test_plugin(dir: &std::path::Path, max_cpu_ms: u64) -> InstalledPlugin {
        let manifest_json = format!(
            r#"{{
                "manifest_version": 1,
                "plugin_id": "runtime-test",
                "name": "Runtime Test",
                "version": "0.1.0",
                "license": "MIT",
                "entry": {{
                    "kind": "command",
                    "wasm_module": "module.wasm",
                    "function": "invoke"
                }},
                "capabilities": [],
                "permissions": [],
                "api_min_version": "0.1.0",
                "api_max_version": "0.9.0",
                "resource_limits": {{
                    "max_memory_bytes": 65536,
                    "max_fs_bytes": 1024,
                    "max_fs_entries": 8,
                    "max_cpu_ms_per_call": {max_cpu_ms},
                    "network": false
                }}
            }}"#
        );
        let manifest = parse_manifest(&manifest_json).unwrap();
        let wasm_path = dir.join("module.wasm");
        // Minimal valid wasm exporting "invoke" (func 0).
        let module = b"\0asm\x01\0\0\0\x01\x04\x01\x60\0\0\x03\x02\x01\0\x07\x0a\x01\x06invoke\0\0\x0a\x04\x01\x02\0\x0b";
        fs::write(&wasm_path, module).unwrap();
        InstalledPlugin {
            id: manifest.plugin_id.clone(),
            version: manifest.version.clone(),
            manifest,
            install_dir: dir.to_path_buf(),
            wasm_path,
            manifest_sha256: [0; 32],
        }
    }

    fn write_script(dir: &std::path::Path, name: &str, body: &str) -> PathBuf {
        let path = dir.join(name);
        // The script is made executable by copying it in a child process, so this
        // process never holds a write handle to it. A test on another thread that
        // forks while such a handle is open makes running the script fail with
        // "Text file busy".
        let source = dir.join(format!("{name}.source"));
        fs::write(&source, format!("#!/bin/sh\n{body}\n")).unwrap();
        let copied = Command::new("cp").arg(&source).arg(&path).status().unwrap();
        assert!(copied.success(), "copy {name}");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    #[test]
    fn nonreading_child_with_1mib_stdin_times_out_promptly() {
        let tmp = TempDir::new().unwrap();
        let plugin = test_plugin(tmp.path(), 50);
        let script = write_script(tmp.path(), "fake-wasmtime", "sleep 2");
        let runtime = ExternalWasmtimeRuntime::new(script).unwrap();
        let mut req = PluginInvocation::declared(&plugin).unwrap();
        req.stdin = vec![b'x'; 1024 * 1024];

        let started = Instant::now();
        let err = runtime.invoke(&req).unwrap_err();
        assert!(started.elapsed() < Duration::from_millis(500));
        assert!(err.to_string().contains("exceeded 50 ms limit"), "{err}");
    }

    #[test]
    fn descendant_holding_pipes_does_not_hang_timeout() {
        let tmp = TempDir::new().unwrap();
        let plugin = test_plugin(tmp.path(), 50);
        let script = write_script(tmp.path(), "fake-wasmtime", "sleep 2 & sleep 2");
        let runtime = ExternalWasmtimeRuntime::new(script).unwrap();
        let req = PluginInvocation::declared(&plugin).unwrap();

        let started = Instant::now();
        let err = runtime.invoke(&req).unwrap_err();
        assert!(started.elapsed() < Duration::from_millis(500));
        assert!(err.to_string().contains("exceeded 50 ms limit"), "{err}");
    }

    #[test]
    fn stdout_over_capture_limit_fails_promptly() {
        let tmp = TempDir::new().unwrap();
        let plugin = test_plugin(tmp.path(), 5000);
        let script = write_script(
            tmp.path(),
            "fake-wasmtime",
            "dd if=/dev/zero bs=8192 count=2100 2>/dev/null",
        );
        let runtime = ExternalWasmtimeRuntime::new(script).unwrap();
        let req = PluginInvocation::declared(&plugin).unwrap();

        let started = Instant::now();
        let err = runtime.invoke(&req).unwrap_err();
        assert!(started.elapsed() < Duration::from_millis(1000));
        assert!(err.to_string().contains("exceeded capture limit"), "{err}");
    }

    #[test]
    fn normal_completion_captures_stdin_stdout_stderr() {
        let tmp = TempDir::new().unwrap();
        let plugin = test_plugin(tmp.path(), 2000);
        let script = write_script(tmp.path(), "fake-wasmtime", "echo err-line >&2\ncat");
        let runtime = ExternalWasmtimeRuntime::new(script).unwrap();
        let mut req = PluginInvocation::declared(&plugin).unwrap();
        req.stdin = b"hello-plugin".to_vec();

        let res = runtime.invoke(&req).unwrap();
        assert_eq!(res.exit_code, Some(0));
        assert_eq!(res.stdout, b"hello-plugin");
        assert_eq!(res.stderr, b"err-line\n");
    }

    #[test]
    fn cancellation_stops_running_child_promptly() {
        let tmp = TempDir::new().unwrap();
        let plugin = test_plugin(tmp.path(), 5000);
        let script = write_script(tmp.path(), "fake-wasmtime", "sleep 2");
        let runtime = ExternalWasmtimeRuntime::new(script).unwrap();
        let req = PluginInvocation::declared(&plugin).unwrap();
        let cancel = Arc::new(AtomicBool::new(false));
        let cancel_bg = Arc::clone(&cancel);
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(20));
            cancel_bg.store(true, Ordering::Relaxed);
        });

        let started = Instant::now();
        let err = runtime.invoke_with_cancel(&req, &cancel).unwrap_err();
        assert!(started.elapsed() < Duration::from_millis(500));
        assert!(err.to_string().contains("cancelled"), "{err}");
    }
}
