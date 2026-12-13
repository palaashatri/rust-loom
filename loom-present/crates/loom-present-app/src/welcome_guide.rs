//! Interactive first-run and on-demand Welcome Guide for Loom Present.
//!
//! First-run state lives in the shared `loom_desktop::first_run` primitive
//! (#88/#96): showing the guide consumes the flag *before* it is presented,
//! so quitting via the window close button while the guide is open cannot
//! bring it back on the next launch. Later no-file launches open the Start
//! Hub instead of a blank deck (#89); the guide stays on Help/shortcut.

use std::path::{Path, PathBuf};
use std::rc::Rc;

use loom_desktop::first_run;
use loom_desktop::settings_file;
use slint::{ComponentHandle, SharedString};

use crate::{PresentApp, WelcomeGuideState};

/// The shared first-run key (`loom_desktop::first_run`); kept as a local
/// alias so existing tests keep referring to the one canonical name.
#[cfg(test)]
const WELCOME_SEEN_KEY: &str = first_run::WELCOME_GUIDE_SEEN_KEY;

fn settings_path() -> PathBuf {
    settings_file::path_for_application(crate::appearance::APPLICATION_ID)
}

fn mark_seen() {
    if cfg!(test) {
        return;
    }
    first_run::mark_welcome_guide_seen(crate::appearance::APPLICATION_ID);
}

/// Platform modifier key prefix with trailing `+` preserved (`"Cmd+"` or `"Ctrl+"`).
pub(crate) fn platform_mod_key() -> &'static str {
    if cfg!(target_os = "macos") {
        "Cmd+"
    } else {
        "Ctrl+"
    }
}

/// Opens the 7-step Loom Present Welcome Guide at Step 1 and syncs platform shortcut labels.
pub(crate) fn open(app: &PresentApp) {
    app.set_palette_open(false);
    app.global::<crate::StartHubState>().set_open(false);
    app.global::<crate::PrintPreviewState>().set_open(false);
    app.global::<crate::FindReplaceState>().set_open(false);
    let guide = app.global::<WelcomeGuideState>();
    guide.set_mod_key(SharedString::from(platform_mod_key()));
    guide.set_step(0);
    guide.set_open(true);
    let toggled_focus = !guide.get_focus_request();
    guide.set_focus_request(toggled_focus);
    app.set_status_left("Opened Welcome Guide".into());
}

/// First-launch startup: shows the guide iff this is the first run.
/// Consuming the shared first-run flag persists `welcome_guide_seen`
/// *before* the guide appears, so closing the window while the guide is
/// open cannot bring it back on the next launch (#88). Returns false on
/// later launches, where startup opens the Start Hub instead (#89).
pub(crate) fn show_on_first_run(app: &PresentApp) -> bool {
    show_on_first_run_at(app, &settings_path())
}

fn show_on_first_run_at(app: &PresentApp, settings_path: &Path) -> bool {
    if first_run::consume_welcome_guide_at(settings_path) {
        open(app);
        true
    } else {
        false
    }
}

fn close_without_refocus(app: &PresentApp) {
    let guide = app.global::<WelcomeGuideState>();
    guide.set_open(false);
    mark_seen();
}

pub(crate) type TryActionCb = Rc<dyn Fn(&PresentApp, &str)>;

/// Connects Welcome Guide close and interactive Try callbacks to Present application handlers.
pub(crate) fn wire(app: &PresentApp, on_try_action: TryActionCb) {
    let weak = app.as_weak();
    app.global::<WelcomeGuideState>().on_close_guide(move || {
        let Some(app) = weak.upgrade() else {
            return;
        };
        close_without_refocus(&app);
        app.set_status_left("Closed Welcome Guide".into());
    });

    let weak = app.as_weak();
    app.global::<WelcomeGuideState>()
        .on_try_action(move |action| {
            let Some(app) = weak.upgrade() else {
                return;
            };
            close_without_refocus(&app);
            on_try_action(&app, action.as_str());
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn welcome_guide_seen_persists_via_settings_file() {
        let dir =
            std::env::temp_dir().join(format!("loom-welcome-guide-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("settings.conf");
        assert!(first_run::should_show_welcome_guide_at(&path));
        first_run::mark_welcome_guide_seen_at(&path).expect("mark seen");
        assert!(!first_run::should_show_welcome_guide_at(&path));
        assert_eq!(
            settings_file::read(&path, WELCOME_SEEN_KEY).as_deref(),
            Some("true")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn first_run_shows_the_guide_once_and_marks_seen_before_any_dismissal() {
        crate::set_platform();
        let app = PresentApp::new().expect("create PresentApp");
        let dir = std::env::temp_dir().join(format!(
            "loom-present-welcome-first-run-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let settings_path = dir.join("settings.toml");
        settings_file::write(&settings_path, "theme", "dark").expect("write unrelated setting");

        // First launch: guide appears and seen is already persisted, so a
        // window-close quit with the guide still open cannot reopen it.
        assert!(show_on_first_run_at(&app, &settings_path));
        assert!(app.global::<WelcomeGuideState>().get_open());
        assert_eq!(
            settings_file::read(&settings_path, WELCOME_SEEN_KEY).as_deref(),
            Some("true")
        );
        assert_eq!(
            settings_file::read(&settings_path, "theme").as_deref(),
            Some("dark"),
            "consuming first run must keep other settings"
        );

        // Later launches route to the Start Hub instead of reopening (#89).
        app.global::<WelcomeGuideState>().set_open(false);
        assert_eq!(
            first_run::startup_destination_at(&settings_path),
            first_run::StartupDestination::StartHub
        );
        assert!(!show_on_first_run_at(&app, &settings_path));
        assert!(!app.global::<WelcomeGuideState>().get_open());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn mod_key_preserves_trailing_plus() {
        let key = platform_mod_key();
        assert!(key == "Cmd+" || key == "Ctrl+");
    }
}
