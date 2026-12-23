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
pub fn open_url(url: &'static str) -> std::io::Result<()> {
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
    command.arg(url).spawn().map(drop)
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
mod tests {
    use super::*;

    #[test]
    fn filter_normalizes_dotted_extensions() {
        let filter = FileFilter::new("Writer", [".LOOMDOC", "md"]).expect("valid filter");
        assert_eq!(filter.extensions, ["loomdoc", "md"]);
    }

    #[test]
    fn filter_rejects_path_like_extensions() {
        assert!(matches!(
            FileFilter::new("Invalid", ["../loomdoc"]),
            Err(DesktopError::InvalidRequest(_))
        ));
    }

    #[test]
    fn scripted_dialogs_preserve_cancel_and_paths() {
        let dialogs = ScriptedFileDialogs::new(
            [Some(PathBuf::from("draft.loomdoc")), None],
            [Some(PathBuf::from("export.pdf"))],
        );
        let open = OpenFileRequest {
            title: "Open".into(),
            filters: vec![FileFilter::new("Writer", ["loomdoc"]).expect("filter")],
            ..OpenFileRequest::default()
        };
        let save = SaveFileRequest {
            title: "Export".into(),
            suggested_name: Some("document.pdf".into()),
            filters: vec![FileFilter::new("PDF", ["pdf"]).expect("filter")],
            ..SaveFileRequest::default()
        };

        assert_eq!(
            dialogs.open_file(&open).expect("first open"),
            Some(PathBuf::from("draft.loomdoc"))
        );
        assert_eq!(dialogs.open_file(&open).expect("cancelled open"), None);
        assert_eq!(
            dialogs.save_file(&save).expect("save"),
            Some(PathBuf::from("export.pdf"))
        );
        assert_eq!(
            dialogs.save_file(&save),
            Err(DesktopError::ScriptExhausted("save_file"))
        );
    }

    #[test]
    fn missing_linux_dialog_backend_is_unavailable_not_a_cancellation() {
        // No session bus, no portal service, no zenity: rfd would return
        // None, which every app renders as "Save cancelled". The shared
        // rule must instead produce DialogUnavailable (#110).
        let reason = dialog_unavailable_reason(false, false, false)
            .expect("no backend anywhere must be unavailable");
        let error = DesktopError::DialogUnavailable(reason.to_string());
        let message = error.to_string();
        assert!(message.contains("file dialog unavailable"), "{message}");
        assert!(message.contains("xdg-desktop-portal"), "{message}");
        assert!(
            !message.to_ascii_lowercase().contains("cancelled"),
            "unavailable must not read as a cancellation: {message}"
        );
        // A session bus alone does not help without a portal service.
        assert!(dialog_unavailable_reason(true, false, false).is_some());
        // A portal service without a bus to reach it does not help either.
        assert!(dialog_unavailable_reason(false, true, false).is_some());
    }

    #[test]
    fn present_linux_dialog_backends_are_available() {
        // Portal path: session bus + installed portal service.
        assert_eq!(dialog_unavailable_reason(true, true, false), None);
        // Zenity path: rfd's subprocess fallback, no bus needed.
        assert_eq!(dialog_unavailable_reason(false, false, true), None);
        assert_eq!(dialog_unavailable_reason(true, true, true), None);
    }

    #[test]
    fn menu_bar_item_lookup_and_state_updates() {
        let mut menu_bar = build_standard_menu_bar(
            "Loom Test",
            vec![MenuItem::action("file.export", "Export Custom...")],
            vec![],
            vec![],
            vec![],
        );
        assert!(menu_bar.find_item("file.new").is_some());
        assert!(menu_bar.find_item("file.export").is_some());
        assert_eq!(menu_bar.find_item("nonexistent"), None);

        // Update state
        assert!(menu_bar.update_item_state("file.save", false, None));
        let item = menu_bar.find_item("file.save").unwrap();
        assert!(!item.is_enabled());

        // Update check state
        assert!(menu_bar.update_item_state("view.inspector", true, Some(false)));
        if let Some(MenuItem::Check { checked, .. }) = menu_bar.find_item("view.inspector") {
            assert!(!*checked);
        } else {
            panic!("expected check item");
        }
    }

    #[test]
    fn menu_bar_dbusmenu_json_generation() {
        let menu_bar = build_standard_menu_bar("Loom", vec![], vec![], vec![], vec![]);
        let json = menu_bar.to_dbusmenu_json();
        assert!(json.contains("File"));
        assert!(json.contains("Edit"));
        assert!(json.contains("View"));
        assert!(json.contains("Window"));
        assert!(json.contains("Help"));
    }

    #[test]
    fn scripted_menu_bar_records_install_and_actions() {
        let service = ScriptedMenuBar::new();
        let bar = build_standard_menu_bar("Loom", vec![], vec![], vec![], vec![]);
        service.install_menu_bar(&bar).expect("install");
        service.dispatch_action("file.new").expect("dispatch");
        service.dispatch_action("edit.undo").expect("dispatch");

        assert_eq!(service.installed_bars().len(), 1);
        assert_eq!(
            service.dispatched_actions(),
            vec!["file.new".to_string(), "edit.undo".to_string()]
        );
    }
    #[test]
    fn suggested_name_cannot_escape_the_dialog_directory() {
        let dialogs = ScriptedFileDialogs::default();
        let request = SaveFileRequest {
            suggested_name: Some("../escape.loomdoc".into()),
            ..SaveFileRequest::default()
        };
        assert!(matches!(
            dialogs.save_file(&request),
            Err(DesktopError::InvalidRequest(_))
        ));
    }

    #[test]
    fn command_projection_feeds_menu_toolbar_keyboard_and_accessibility() {
        let projection = CommandStateProjection::new([
            CommandState::action("file.save", "Save").with_shortcut(MenuShortcut::primary("S"))
        ]);

        let menu_item = projection.menu_item("file.save").expect("menu state");
        assert_eq!(menu_item.id(), Some("file.save"));
        assert_eq!(menu_item.label(), Some("Save"));
        assert!(menu_item.is_enabled());
        assert_eq!(
            projection.toolbar_state("file.save"),
            projection.get("file.save").cloned()
        );
        assert_eq!(
            projection.keyboard_action("file.save"),
            Some(CommandAction::new("file.save", CommandSource::Keyboard))
        );
        assert_eq!(
            projection.accessibility_default_action("file.save"),
            Some(CommandAction::new(
                "file.save",
                CommandSource::Accessibility
            ))
        );

        let no_shortcut = CommandState::action("file.close", "Close");
        assert!(no_shortcut.keyboard_action().is_none());
        assert_eq!(
            no_shortcut.accessibility_default_action(),
            Some(CommandAction::new(
                "file.close",
                CommandSource::Accessibility
            ))
        );
    }

    #[test]
    fn standard_document_commands_share_one_projection() {
        let bar = build_standard_menu_bar("Loom", vec![], vec![], vec![], vec![]);
        let projection = bar.command_state_projection();
        for id in [
            "file.new",
            "file.open",
            "file.save",
            "file.save_as",
            "edit.undo",
            "edit.redo",
        ] {
            assert!(
                projection.get(id).is_some(),
                "missing projected command {id}"
            );
            assert!(bar.find_item(id).is_some(), "missing menu command {id}");
        }

        let menu_action = bar
            .dispatch_action("file.save", CommandSource::Menu)
            .expect("menu command enabled");
        let keyboard_action = projection
            .dispatch("file.save", CommandSource::Keyboard)
            .expect("keyboard command enabled");
        assert_eq!(menu_action.id, keyboard_action.id);
        assert_eq!(menu_action.source, CommandSource::Menu);
        assert_eq!(keyboard_action.source, CommandSource::Keyboard);
    }

    #[test]
    fn controller_allowlist_disables_every_unlisted_command() {
        let mut bar = build_standard_menu_bar("Loom", vec![], vec![], vec![], vec![]);
        bar.disable_items_except(["file.new"]);

        for id in [
            "file.open",
            "file.save",
            "file.save_as",
            "edit.cut",
            "edit.copy",
            "edit.paste",
            "edit.select_all",
            "app.palette",
            "view.zoom_in",
            "view.zoom_out",
            "view.zoom_actual",
            "view.inspector",
        ] {
            assert!(
                !bar.find_item(id)
                    .expect("controller command exists")
                    .is_enabled(),
                "unsupported controller command {id} must be disabled"
            );
        }

        for id in [
            "window.minimize",
            "window.zoom",
            "window.bring_all_to_front",
            "help.documentation",
            "help.shortcuts",
            "help.feedback",
        ] {
            assert!(
                !bar.find_item(id)
                    .expect("platform command exists")
                    .is_enabled(),
                "unhandled platform-labelled command {id} must be disabled"
            );
        }

        #[cfg(target_os = "macos")]
        {
            let app_menu = bar
                .menus
                .iter()
                .find(|menu| menu.title == "Loom")
                .expect("macOS application menu");
            assert!(app_menu
                .items
                .iter()
                .filter(|item| item.id().is_some())
                .all(|item| !item.is_enabled()));
        }
    }

    #[test]
    fn disabled_projection_and_menu_never_dispatch() {
        let disabled = CommandState::action("edit.undo", "Undo").with_enabled(false);
        assert!(disabled.keyboard_action().is_none());
        assert!(disabled.accessibility_default_action().is_none());
        let projection = CommandStateProjection::new([disabled]);
        assert!(projection.keyboard_action("edit.undo").is_none());
        assert!(projection
            .accessibility_default_action("edit.undo")
            .is_none());
        assert!(matches!(
            projection.dispatch("edit.undo", CommandSource::Keyboard),
            Err(DesktopError::InvalidRequest(message)) if message.contains("disabled")
        ));

        let mut bar = MenuBar::new([Menu::new(
            "Edit",
            [MenuItem::Action {
                id: "edit.undo".into(),
                label: "Undo".into(),
                shortcut: None,
                enabled: false,
            }],
        )]);
        assert!(bar
            .find_item("edit.undo")
            .expect("item")
            .keyboard_action()
            .is_none());
        assert!(bar
            .find_item("edit.undo")
            .expect("item")
            .accessibility_default_action()
            .is_none());
        assert!(matches!(
            bar.dispatch_action("edit.undo", CommandSource::Menu),
            Err(DesktopError::InvalidRequest(message)) if message.contains("disabled")
        ));
        projection.apply_to_menu_bar(&mut bar);
        assert!(!bar.find_item("edit.undo").expect("item").is_enabled());
    }

    #[test]
    fn scripted_menu_rejects_disabled_actions_and_records_only_successes() {
        let service = ScriptedMenuBar::new();
        let mut bar = MenuBar::new([Menu::new(
            "File",
            [MenuItem::Action {
                id: "file.save".into(),
                label: "Save".into(),
                shortcut: None,
                enabled: false,
            }],
        )]);
        service.install_menu_bar(&bar).expect("install");
        assert!(service.dispatch_action("file.save").is_err());
        assert!(service.dispatched_actions().is_empty());
        bar.update_item_state("file.save", true, None);
        service.install_menu_bar(&bar).expect("reinstall");
        service
            .dispatch_action_from("file.save", CommandSource::Toolbar)
            .expect("enabled toolbar action");
        assert_eq!(service.dispatched_actions(), vec!["file.save"]);
    }

    #[test]
    fn registered_scripted_menu_sink_receives_validated_actions_only() {
        let service = ScriptedMenuBar::new();
        let mut bar = build_standard_menu_bar("Loom", vec![], vec![], vec![], vec![]);
        bar.update_item_state("file.save", false, None);
        service.install_menu_bar(&bar).expect("install");

        let received = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let received_ref = received.clone();
        service
            .register_action_sink(std::sync::Arc::new(move |action| {
                received_ref.lock().unwrap().push(action);
                Ok(())
            }))
            .expect("register sink");

        assert!(service
            .dispatch_action_from("file.save", CommandSource::Menu)
            .is_err());
        assert!(received.lock().unwrap().is_empty());

        let mut enabled_bar = bar;
        enabled_bar.update_item_state("file.save", true, None);
        service.install_menu_bar(&enabled_bar).expect("reinstall");
        service
            .dispatch_action_from("file.save", CommandSource::Menu)
            .expect("enabled action");

        let received = received.lock().unwrap();
        assert_eq!(received.len(), 1);
        assert_eq!(received[0].id, "file.save");
        assert_eq!(received[0].source, CommandSource::Menu);
    }

    #[test]
    fn registered_native_menu_sink_receives_actions_after_state_guard() {
        let service = NativeMenuBar::new();
        let bar = build_standard_menu_bar("Loom", vec![], vec![], vec![], vec![]);
        service.install_menu_bar(&bar).expect("install");

        let received = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let received_ref = received.clone();
        service
            .register_action_sink(std::sync::Arc::new(move |action| {
                received_ref.lock().unwrap().push(action);
                Ok(())
            }))
            .expect("register sink");
        service
            .dispatch_action_from("edit.undo", CommandSource::Keyboard)
            .expect("shortcut action");

        let received = received.lock().unwrap();
        assert_eq!(
            received.as_slice(),
            [CommandAction::new("edit.undo", CommandSource::Keyboard,)]
        );
    }

    #[test]
    fn default_inspector_state_is_closed_and_custom_state_is_not_duplicated() {
        let default_bar = build_standard_menu_bar("Loom", vec![], vec![], vec![], vec![]);
        match default_bar.find_item("view.inspector") {
            Some(MenuItem::Check { checked, .. }) => assert!(!checked),
            other => panic!("expected default inspector check item, got {other:?}"),
        }

        let custom_bar = build_standard_menu_bar(
            "Loom",
            vec![],
            vec![],
            vec![MenuItem::check("view.inspector", "Inspector", true)],
            vec![],
        );
        let inspector_items = custom_bar
            .menus
            .iter()
            .flat_map(|menu| menu.items.iter())
            .filter(|item| item.id() == Some("view.inspector"))
            .count();
        assert_eq!(inspector_items, 1);
        match custom_bar.find_item("view.inspector") {
            Some(MenuItem::Check { checked, .. }) => assert!(*checked),
            other => panic!("expected custom inspector check item, got {other:?}"),
        }
    }

    #[test]
    fn menu_sync_updates_dynamic_label_shortcut_and_enabled_state() {
        let service = ScriptedMenuBar::new();
        let bar = build_standard_menu_bar("Loom", vec![], vec![], vec![], vec![]);
        service.install_menu_bar(&bar).expect("install");

        let projection =
            CommandStateProjection::new([CommandState::action("edit.undo", "Undo Typing")
                .with_shortcut(MenuShortcut::primary_shift("Z"))]);
        service
            .sync_command_states(&projection)
            .expect("sync command projection");

        let synchronized = service.installed_bars().pop().expect("installed menu bar");
        match synchronized.find_item("edit.undo") {
            Some(MenuItem::Action {
                label,
                shortcut: Some(shortcut),
                enabled,
                ..
            }) => {
                assert_eq!(label, "Undo Typing");
                assert_eq!(shortcut, &MenuShortcut::primary_shift("Z"));
                assert!(*enabled);
            }
            other => panic!("expected synchronized undo action, got {other:?}"),
        }
    }

    #[test]
    fn menu_sync_rejects_uninstalled_or_unknown_commands() {
        let projection = CommandStateProjection::new([CommandState::action("edit.undo", "Undo")]);
        let service = ScriptedMenuBar::new();
        assert!(matches!(
            service.sync_command_states(&projection),
            Err(DesktopError::InvalidRequest(message))
                if message.contains("not installed")
        ));

        let bar = build_standard_menu_bar("Loom", vec![], vec![], vec![], vec![]);
        service.install_menu_bar(&bar).expect("install");
        let unknown =
            CommandStateProjection::new([CommandState::action("missing.command", "Missing")]);
        assert!(matches!(
            service.sync_command_states(&unknown),
            Err(DesktopError::InvalidRequest(message))
                if message.contains("not present")
        ));
    }

    #[test]
    fn inspector_deduplication_detects_nested_view_entries() {
        let nested = MenuItem::Submenu(Menu::new(
            "More View",
            [MenuItem::Submenu(Menu::new(
                "Deep View",
                [MenuItem::check("view.inspector", "Inspector", true)],
            ))],
        ));
        assert!(nested.contains_id("view.inspector"));
        let bar = build_standard_menu_bar("Loom", vec![], vec![], vec![nested], vec![]);
        fn count_id(items: &[MenuItem], id: &str) -> usize {
            items
                .iter()
                .map(|item| match item {
                    MenuItem::Submenu(submenu) => count_id(&submenu.items, id),
                    _ => usize::from(item.id() == Some(id)),
                })
                .sum()
        }
        let inspector_items = bar
            .menus
            .iter()
            .map(|menu| count_id(&menu.items, "view.inspector"))
            .sum::<usize>();
        assert_eq!(inspector_items, 1);
        assert!(matches!(
            bar.find_item("view.inspector"),
            Some(MenuItem::Check { checked: true, .. })
        ));
    }

    #[test]
    fn duplicate_ids_are_deduplicated_before_projection() {
        let bar = build_standard_menu_bar(
            "Loom",
            vec![MenuItem::action("file.new", "Custom New")],
            vec![MenuItem::action("edit.undo", "Custom Undo")],
            vec![],
            vec![Menu::new(
                "Nested",
                [MenuItem::action("file.new", "Nested New")],
            )],
        );
        let projection = bar.command_state_projection();
        assert_eq!(projection.len(), projection.iter().count());
        assert_eq!(projection.get("file.new").expect("file.new").label, "New");
        assert_eq!(
            bar.find_item("file.new").expect("file.new").label(),
            Some("New")
        );
        let count = bar
            .menus
            .iter()
            .flat_map(|menu| menu.items.iter())
            .filter(|item| item.id() == Some("file.new"))
            .count();
        assert_eq!(count, 1);
    }
}
