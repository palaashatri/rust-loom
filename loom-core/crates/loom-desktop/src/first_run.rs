//! First-run onboarding state shared by every Loom desktop application.
//!
//! Before this module each app kept its own copy of the `welcome_guide_seen`
//! settings key and its own read/write helpers (Writer, Present and Sheets),
//! which is how the same first-run defects had to be fixed three times
//! (#88, #91, #96). The rule is now stated once, here:
//!
//! * The Welcome Guide shows on the first launch only.
//! * Showing it consumes the flag immediately: the seen marker is persisted
//!   *before* the guide is presented, so quitting via the window close
//!   button while the guide is open still counts as seen (#88).
//! * The guide stays available on demand (Help menu / shortcut); consuming
//!   the first-run flag never disables the manual entry point.
//! * Later launches go straight to the app's start surface (Start Hub /
//!   Open page) instead of a blank document (#89).
//!
//! Migrating an app is mechanical: delete its local `WELCOME_SEEN_KEY`,
//! `should_show_at` and `mark_seen_at` helpers, then
//! - replace `should_show_on_first_run()` with
//!   [`should_show_welcome_guide`] (or the `_at` variant in tests),
//! - replace every `mark_seen` call with [`mark_welcome_guide_seen`], and
//! - at startup, when no file/surface argument was given, call
//!   [`consume_welcome_guide`] once and open the guide iff it returns
//!   `true`; otherwise open the Start Hub. Sheets (`welcome_guide.rs`)
//!   already follows this pattern; Writer and Present migrate the same way.

use std::io;
use std::path::Path;

use crate::settings_file;

/// Settings key recording that the first-run Welcome Guide has been shown.
pub const WELCOME_GUIDE_SEEN_KEY: &str = "welcome_guide_seen";

/// The only value that counts as seen; anything else (missing, `false`,
/// corrupt) means the guide has not been shown yet.
const SEEN_VALUE: &str = "true";

/// Where startup routing should send a launch with no file argument.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartupDestination {
    /// First launch: present the Welcome Guide.
    WelcomeGuide,
    /// Later launches: go straight to the Start Hub / Open page.
    StartHub,
}

/// True when the settings file at `path` has no seen marker yet.
pub fn should_show_welcome_guide_at(path: &Path) -> bool {
    settings_file::read(path, WELCOME_GUIDE_SEEN_KEY).as_deref() != Some(SEEN_VALUE)
}

/// True when this application has not shown its Welcome Guide yet.
pub fn should_show_welcome_guide(application_id: &str) -> bool {
    should_show_welcome_guide_at(&settings_file::path_for_application(application_id))
}

/// Persists the seen marker at `path`, keeping every other setting.
pub fn mark_welcome_guide_seen_at(path: &Path) -> io::Result<()> {
    settings_file::write(path, WELCOME_GUIDE_SEEN_KEY, SEEN_VALUE)
}

/// Persists the seen marker for `application_id` (best effort).
///
/// Apps whose tests drive the real settings path should call
/// [`mark_welcome_guide_seen_at`] with a temporary path instead, so tests
/// never write the developer's real settings file.
pub fn mark_welcome_guide_seen(application_id: &str) {
    let _ = mark_welcome_guide_seen_at(&settings_file::path_for_application(application_id));
}

/// Atomically (for this process) consumes the first-run flag at `path`:
/// returns `true` exactly once — the first time, when the marker was not
/// yet set — and persists the marker before returning, so the caller can
/// present the guide knowing a window-close quit cannot resurrect it.
pub fn consume_welcome_guide_at(path: &Path) -> bool {
    if !should_show_welcome_guide_at(path) {
        return false;
    }
    let _ = mark_welcome_guide_seen_at(path);
    true
}

/// [`consume_welcome_guide_at`] for an application's real settings file.
pub fn consume_welcome_guide(application_id: &str) -> bool {
    consume_welcome_guide_at(&settings_file::path_for_application(application_id))
}

/// Startup routing for a no-file launch, without consuming the flag.
pub fn startup_destination_at(path: &Path) -> StartupDestination {
    if should_show_welcome_guide_at(path) {
        StartupDestination::WelcomeGuide
    } else {
        StartupDestination::StartHub
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings_file;
    use std::fs;

    fn temporary_path(name: &str) -> std::path::PathBuf {
        let directory =
            std::env::temp_dir().join(format!("loom-first-run-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&directory);
        fs::create_dir_all(&directory).expect("temporary directory");
        directory.join("settings.toml")
    }

    #[test]
    fn fresh_settings_show_the_guide_and_consumption_marks_seen_once() {
        let path = temporary_path("consume-once");
        assert!(should_show_welcome_guide_at(&path));
        assert_eq!(
            startup_destination_at(&path),
            StartupDestination::WelcomeGuide
        );

        assert!(consume_welcome_guide_at(&path), "first consume shows");
        assert!(!should_show_welcome_guide_at(&path));
        assert_eq!(
            settings_file::read(&path, WELCOME_GUIDE_SEEN_KEY).as_deref(),
            Some("true")
        );
        assert_eq!(startup_destination_at(&path), StartupDestination::StartHub);

        assert!(
            !consume_welcome_guide_at(&path),
            "second consume must not show again"
        );
        let _ = fs::remove_dir_all(path.parent().expect("parent"));
    }

    #[test]
    fn consuming_the_guide_preserves_other_settings() {
        let path = temporary_path("keeps-other-keys");
        settings_file::write(&path, "theme", "dark").expect("write theme");
        assert!(consume_welcome_guide_at(&path));
        assert_eq!(settings_file::read(&path, "theme").as_deref(), Some("dark"));
        let _ = fs::remove_dir_all(path.parent().expect("parent"));
    }

    #[test]
    fn only_the_true_marker_counts_as_seen() {
        let path = temporary_path("marker-values");
        for value in ["false", "yes", "1", ""] {
            settings_file::write(&path, WELCOME_GUIDE_SEEN_KEY, value).expect("write marker");
            assert!(
                should_show_welcome_guide_at(&path),
                "marker {value:?} must read as not seen"
            );
        }
        mark_welcome_guide_seen_at(&path).expect("mark seen");
        assert!(!should_show_welcome_guide_at(&path));
        let _ = fs::remove_dir_all(path.parent().expect("parent"));
    }
}
