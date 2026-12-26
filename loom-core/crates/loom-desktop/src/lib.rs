//! Native desktop service contracts and adapters for Loom applications.
//!
//! This crate keeps platform dialogs behind an injectable interface so the
//! production applications can use native system dialogs while deterministic
//! tests use a scripted backend without opening windows.

#![deny(unsafe_code)]
#![warn(missing_docs)]

use std::collections::VecDeque;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub mod appearance;
pub mod appearance_bindings;
pub mod first_run;
pub mod macos_menu;
pub use macos_menu::show_native_context_menu;
#[cfg(target_os = "macos")]
pub mod macos_window;
#[cfg(not(target_os = "macos"))]
pub mod macos_window;
pub mod menu;
pub mod perf_hud;
pub mod settings_file;
pub mod toast_queue;
pub mod ui_bindings;
pub mod ui_font;
pub mod window_frame;
pub mod windows_platform;
pub use appearance::{Appearance, AppearanceStore};
pub use menu::{
    build_standard_menu_bar, standard_command_state_projection, CommandAction, CommandSource,
    CommandState, CommandStateProjection, Menu, MenuActionSink, MenuBar, MenuBarService, MenuItem,
    MenuShortcut, NativeMenuBar, ScriptedMenuBar,
};
pub use ui_bindings::{menu_key_index, project_local_menu, LocalMenuLine};

/// Opens a fixed web address in the default browser.
///
/// Takes a `'static` address so that file or network text can never reach the shell.
///
/// An `Err` means no opener was launched. The opener is reaped in the
/// background, so `Ok` does not mean the page opened.
pub fn open_url(url: &'static str) -> std::io::Result<()> {
    open_url_reporting(url, Box::new(|_| {}))
}

/// Receives why a launched opener failed, on a background thread.
pub type OpenFailure = Box<dyn FnOnce(String) + Send>;

/// [`open_url`], and calls `on_failure` if the opener starts but then exits
/// unsuccessfully, for example when no browser is available.
pub fn open_url_reporting(url: &'static str, on_failure: OpenFailure) -> std::io::Result<()> {
    #[cfg(target_os = "windows")]
    let mut command = {
        let mut command = std::process::Command::new("cmd");
        command.args(["/C", "start", ""]);
        command
    };
    #[cfg(target_os = "macos")]
    let mut command = std::process::Command::new("open");
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    let mut command = std::process::Command::new("xdg-open");
    command.arg(url);
    spawn_reaped(command, on_failure).map(drop)
}

/// Starts `command` and returns its process id. A detached worker owns the
/// child from the moment it exists, waits for it, and so the caller never
/// blocks on process exit and no zombie remains.
///
/// The worker thread is created before the command is launched. If the thread
/// cannot be created, nothing is launched and the error is returned.
fn spawn_reaped(command: std::process::Command, on_failure: OpenFailure) -> std::io::Result<u32> {
    spawn_reaped_with(command, on_failure, |job| {
        std::thread::Builder::new()
            .name("loom-reap-child".into())
            .spawn(job)
            .map(drop)
    })
}

/// [`spawn_reaped`] with the worker start injectable, so tests can make
/// thread creation fail.
fn spawn_reaped_with(
    mut command: std::process::Command,
    on_failure: OpenFailure,
    start_worker: impl FnOnce(Box<dyn FnOnce() + Send>) -> std::io::Result<()>,
) -> std::io::Result<u32> {
    let (report, outcome) = std::sync::mpsc::channel();
    start_worker(Box::new(move || match command.spawn() {
        Ok(mut child) => {
            let _ = report.send(Ok(child.id()));
            // Only the worker waits, so the launch result reaches the caller
            // before any wait on process exit begins.
            match child.wait() {
                Ok(status) if status.success() => {}
                Ok(status) => on_failure(status.to_string()),
                Err(error) => on_failure(error.to_string()),
            }
        }
        Err(error) => {
            let _ = report.send(Err(error));
        }
    }))?;
    match outcome.recv() {
        Ok(result) => result,
        Err(_) => Err(std::io::Error::other(
            "child worker ended without reporting the launch",
        )),
    }
}

#[cfg(all(test, target_os = "linux"))]
mod spawn_reaped_tests {
    use super::{spawn_reaped, spawn_reaped_with};
    use std::process::Command;
    use std::time::{Duration, Instant};

    fn wait_until_gone(pid: u32) -> bool {
        let proc_entry = format!("/proc/{pid}");
        let deadline = Instant::now() + Duration::from_secs(5);
        while std::path::Path::new(&proc_entry).exists() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        !std::path::Path::new(&proc_entry).exists()
    }

    #[test]
    fn only_an_unsuccessful_exit_is_reported() {
        let report = |script: &str| {
            let (send, receive) = std::sync::mpsc::channel();
            let mut command = Command::new("sh");
            command.args(["-c", script]);
            spawn_reaped(command, Box::new(move |why| send.send(why).unwrap())).expect("spawn");
            receive.recv_timeout(Duration::from_secs(5))
        };
        assert!(report("exit 3").expect("reported").contains('3'));
        // A successful exit drops the callback unused.
        assert_eq!(
            report("exit 0"),
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected)
        );
    }

    #[test]
    fn launched_child_is_reaped_without_blocking_the_caller() {
        let started = Instant::now();
        let mut command = Command::new("sh");
        command.args(["-c", "exit 0"]);
        let pid = spawn_reaped(command, Box::new(|_| {})).expect("spawn");
        assert!(started.elapsed() < Duration::from_secs(2));
        // An unreaped child stays visible as a zombie in /proc.
        assert!(wait_until_gone(pid), "child {pid} was not reaped");
    }

    #[test]
    fn caller_returns_at_launch_while_the_child_is_still_running() {
        let started = Instant::now();
        let mut command = Command::new("sh");
        command.args(["-c", "sleep 2"]);
        let pid = spawn_reaped(command, Box::new(|_| {})).expect("spawn");
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "launch must not wait for the child to exit"
        );
        assert!(wait_until_gone(pid), "child {pid} was not reaped");
    }

    #[test]
    fn failed_worker_start_launches_nothing() {
        let marker = std::env::temp_dir().join(format!(
            "loom-spawn-reaped-no-launch-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&marker);
        let mut command = Command::new("sh");
        command.args(["-c", &format!("touch '{}'", marker.display())]);
        let result = spawn_reaped_with(command, Box::new(|_| {}), |_job| {
            Err(std::io::Error::other("thread creation refused"))
        });
        assert!(result.is_err(), "a failed worker start must be an error");
        std::thread::sleep(Duration::from_millis(200));
        assert!(
            !marker.exists(),
            "the command ran despite the failed worker start"
        );
    }

    #[test]
    fn launch_failure_is_reported_to_the_caller() {
        let command = Command::new("/nonexistent/loom-missing-opener");
        let error =
            spawn_reaped(command, Box::new(|_| {})).expect_err("a missing program must fail");
        assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
    }
}

/// A display name and extension list presented by a native file dialog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileFilter {
    /// Human-readable filter name, such as `Loom Writer document`.
    pub name: String,
    /// Extensions without a leading dot, such as `loomdoc` or `pdf`.
    pub extensions: Vec<String>,
}

impl FileFilter {
    /// Creates a validated file filter.
    pub fn new(
        name: impl Into<String>,
        extensions: impl IntoIterator<Item = impl Into<String>>,
    ) -> Result<Self, DesktopError> {
        let name = name.into().trim().to_string();
        if name.is_empty() {
            return Err(DesktopError::InvalidRequest(
                "file-filter name must not be empty".into(),
            ));
        }
        let extensions = extensions
            .into_iter()
            .map(Into::into)
            .map(|extension: String| extension.trim_start_matches('.').to_ascii_lowercase())
            .collect::<Vec<_>>();
        if extensions.is_empty()
            || extensions.iter().any(|extension| {
                extension.is_empty()
                    || !extension
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
            })
        {
            return Err(DesktopError::InvalidRequest(
                "file-filter extensions must be non-empty and contain only ASCII letters, digits, '-' or '_'"
                    .into(),
            ));
        }
        Ok(Self { name, extensions })
    }
}

/// Request for opening one existing file.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OpenFileRequest {
    /// Native dialog title.
    pub title: String,
    /// Initial directory when known.
    pub initial_directory: Option<PathBuf>,
    /// Optional suggested file name.
    pub suggested_name: Option<String>,
    /// Allowed file types.
    pub filters: Vec<FileFilter>,
}

/// Request for choosing an output file.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SaveFileRequest {
    /// Native dialog title.
    pub title: String,
    /// Initial directory when known.
    pub initial_directory: Option<PathBuf>,
    /// Suggested output file name.
    pub suggested_name: Option<String>,
    /// Allowed output file types.
    pub filters: Vec<FileFilter>,
}

/// Desktop-service failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DesktopError {
    /// A request was malformed.
    InvalidRequest(String),
    /// A deterministic test script did not contain another response.
    ScriptExhausted(&'static str),
    /// No dialog backend could show a dialog at all (Linux hosts without a
    /// session bus / portal service / `zenity`). This is distinct from the
    /// user cancelling: callers must not report it as a cancellation (#110).
    DialogUnavailable(String),
}

impl fmt::Display for DesktopError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidRequest(message) => {
                write!(formatter, "invalid desktop request: {message}")
            }
            Self::ScriptExhausted(operation) => {
                write!(
                    formatter,
                    "scripted desktop service exhausted during {operation}"
                )
            }
            Self::DialogUnavailable(reason) => {
                write!(formatter, "file dialog unavailable: {reason}")
            }
        }
    }
}

impl std::error::Error for DesktopError {}

/// Injectable native file-dialog interface.
pub trait FileDialogService: Send + Sync {
    /// Opens a platform file picker. `Ok(None)` means the user cancelled;
    /// `Err(DialogUnavailable)` means no dialog could be shown at all and
    /// must never be reported as a cancellation.
    fn open_file(&self, request: &OpenFileRequest) -> Result<Option<PathBuf>, DesktopError>;

    /// Opens a platform save picker. `Ok(None)` means the user cancelled;
    /// `Err(DialogUnavailable)` means no dialog could be shown at all and
    /// must never be reported as a cancellation.
    fn save_file(&self, request: &SaveFileRequest) -> Result<Option<PathBuf>, DesktopError>;
}

/// Production file dialogs implemented through the operating system.
#[derive(Debug, Default, Clone, Copy)]
pub struct NativeFileDialogs;

impl FileDialogService for NativeFileDialogs {
    fn open_file(&self, request: &OpenFileRequest) -> Result<Option<PathBuf>, DesktopError> {
        validate_open_request(request)?;
        ensure_native_dialog_available()?;
        Ok(configure_open_dialog(request).pick_file())
    }

    fn save_file(&self, request: &SaveFileRequest) -> Result<Option<PathBuf>, DesktopError> {
        validate_save_request(request)?;
        ensure_native_dialog_available()?;
        Ok(configure_save_dialog(request).save_file())
    }
}

/// Rejects the dialog before `rfd` collapses "no backend" into the same
/// `None` as a user cancellation (#110). `rfd`'s `gtk3` feature is not a
/// fallback here: in rfd 0.17 it *replaces* the portal backend on Linux
/// (the portal modules are `cfg(not(feature = "gtk3"))`), so enabling it
/// would drop the portal and add a build-time GTK dependency instead of
/// helping hosts that have neither backend. The portal stays the default
/// and unavailable hosts get a truthful error.
fn ensure_native_dialog_available() -> Result<(), DesktopError> {
    #[cfg(target_os = "linux")]
    if let Some(reason) = linux_dialog_unavailable() {
        return Err(DesktopError::DialogUnavailable(reason));
    }
    Ok(())
}

/// Pure backend-availability rule, separated from the host probes so it can
/// be tested on every platform: a dialog can appear when `zenity` is
/// installed (rfd's subprocess fallback) or when a session bus can reach
/// an installed xdg-desktop-portal service.
#[allow(dead_code)]
fn dialog_unavailable_reason(
    has_session_bus: bool,
    has_portal_service: bool,
    has_zenity_fallback: bool,
) -> Option<&'static str> {
    if has_zenity_fallback || (has_session_bus && has_portal_service) {
        None
    } else {
        Some(
            "no Linux file-dialog backend is available (install \
             xdg-desktop-portal with a backend such as xdg-desktop-portal-gtk, \
             or zenity); the dialog could not be shown",
        )
    }
}

#[cfg(target_os = "linux")]
fn linux_dialog_unavailable() -> Option<String> {
    dialog_unavailable_reason(
        linux_has_session_bus(),
        linux_has_portal_service(),
        linux_has_zenity(),
    )
    .map(str::to_string)
}

#[cfg(target_os = "linux")]
fn linux_has_session_bus() -> bool {
    if std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_some_and(|value| !value.is_empty()) {
        return true;
    }
    std::env::var_os("XDG_RUNTIME_DIR")
        .map(|directory| Path::new(&directory).join("bus").exists())
        .unwrap_or(false)
}

#[cfg(target_os = "linux")]
fn linux_has_portal_service() -> bool {
    const SERVICE_FILE: &str = "org.freedesktop.portal.Desktop.service";
    let mut directories: Vec<PathBuf> = Vec::new();
    if let Some(data_home) = std::env::var_os("XDG_DATA_HOME") {
        directories.push(PathBuf::from(data_home));
    }
    let data_dirs =
        std::env::var_os("XDG_DATA_DIRS").unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    directories.extend(std::env::split_paths(&data_dirs));
    directories.push(PathBuf::from("/usr/share"));
    directories.iter().any(|dir| {
        dir.join("dbus-1")
            .join("services")
            .join(SERVICE_FILE)
            .is_file()
    })
}

#[cfg(target_os = "linux")]
fn linux_has_zenity() -> bool {
    std::env::var_os("PATH")
        .map(|path| {
            std::env::split_paths(&path).any(|directory| directory.join("zenity").is_file())
        })
        .unwrap_or(false)
}

fn configure_open_dialog(request: &OpenFileRequest) -> rfd::FileDialog {
    let mut dialog = rfd::FileDialog::new();
    if !request.title.trim().is_empty() {
        dialog = dialog.set_title(request.title.trim());
    }
    if let Some(directory) = request.initial_directory.as_deref() {
        dialog = dialog.set_directory(directory);
    }
    if let Some(name) = request.suggested_name.as_deref() {
        dialog = dialog.set_file_name(name);
    }
    for filter in &request.filters {
        let extensions = filter
            .extensions
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>();
        dialog = dialog.add_filter(&filter.name, &extensions);
    }
    dialog
}

fn configure_save_dialog(request: &SaveFileRequest) -> rfd::FileDialog {
    let mut dialog = rfd::FileDialog::new();
    if !request.title.trim().is_empty() {
        dialog = dialog.set_title(request.title.trim());
    }
    if let Some(directory) = request.initial_directory.as_deref() {
        dialog = dialog.set_directory(directory);
    }
    if let Some(name) = request.suggested_name.as_deref() {
        dialog = dialog.set_file_name(name);
    }
    for filter in &request.filters {
        let extensions = filter
            .extensions
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>();
        dialog = dialog.add_filter(&filter.name, &extensions);
    }
    dialog
}

fn validate_open_request(request: &OpenFileRequest) -> Result<(), DesktopError> {
    validate_initial_directory(request.initial_directory.as_deref())?;
    validate_suggested_name(request.suggested_name.as_deref())
}

fn validate_save_request(request: &SaveFileRequest) -> Result<(), DesktopError> {
    validate_initial_directory(request.initial_directory.as_deref())?;
    validate_suggested_name(request.suggested_name.as_deref())
}

fn validate_initial_directory(directory: Option<&Path>) -> Result<(), DesktopError> {
    if directory.is_some_and(|directory| directory.as_os_str().is_empty()) {
        return Err(DesktopError::InvalidRequest(
            "initial directory must not be an empty path".into(),
        ));
    }
    Ok(())
}

fn validate_suggested_name(name: Option<&str>) -> Result<(), DesktopError> {
    if let Some(name) = name {
        let name = name.trim();
        if name.is_empty() {
            return Err(DesktopError::InvalidRequest(
                "suggested file name must not be empty".into(),
            ));
        }
        if Path::new(name).components().count() != 1 {
            return Err(DesktopError::InvalidRequest(
                "suggested file name must not contain a directory".into(),
            ));
        }
    }
    Ok(())
}

/// Deterministic dialog backend for unit and application-controller tests.
#[derive(Debug, Default)]
pub struct ScriptedFileDialogs {
    open_results: Mutex<VecDeque<Option<PathBuf>>>,
    save_results: Mutex<VecDeque<Option<PathBuf>>>,
}

impl ScriptedFileDialogs {
    /// Creates a backend with ordered open and save responses.
    pub fn new(
        open_results: impl IntoIterator<Item = Option<PathBuf>>,
        save_results: impl IntoIterator<Item = Option<PathBuf>>,
    ) -> Self {
        Self {
            open_results: Mutex::new(open_results.into_iter().collect()),
            save_results: Mutex::new(save_results.into_iter().collect()),
        }
    }
}

impl FileDialogService for ScriptedFileDialogs {
    fn open_file(&self, request: &OpenFileRequest) -> Result<Option<PathBuf>, DesktopError> {
        validate_open_request(request)?;
        self.open_results
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .pop_front()
            .ok_or(DesktopError::ScriptExhausted("open_file"))
    }

    fn save_file(&self, request: &SaveFileRequest) -> Result<Option<PathBuf>, DesktopError> {
        validate_save_request(request)?;
        self.save_results
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .pop_front()
            .ok_or(DesktopError::ScriptExhausted("save_file"))
    }
}

#[cfg(test)]
mod tests;
