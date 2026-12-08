//! macOS native chrome, app icon, theme catalog, and window title synchronization for Loom Photo.

use std::path::Path;

use slint::{ComponentHandle, SharedString};

use crate::{PhotoApp, Theme};

pub(crate) fn install_macos_app_icon() {
    let icon_bytes =
        include_bytes!("../../../../loom-core/crates/loom-ui/ui/app-icons/loom-photo.512.png");
    loom_desktop::macos_window::set_app_icon(icon_bytes);
}

pub(crate) fn apply_theme_name(app: &PhotoApp, theme: &str) {
    let normalized = match theme.trim().to_ascii_lowercase().as_str() {
        "light" => "light",
        "dark" => "dark",
        "high-contrast" | "hc-dark" => "high-contrast",
        "high-contrast-light" | "hc-light" => "high-contrast-light",
        "monokai-dark" => "monokai-dark",
        "monokai-light" => "monokai-light",
        "solarized-dark" => "solarized-dark",
        "solarized-light" => "solarized-light",
        "nord" => "nord",
        "catppuccin-mocha" => "catppuccin-mocha",
        "catppuccin-latte" => "catppuccin-latte",
        "system" => "system",
        _ => "dark",
    };
    let theme_global = app.global::<Theme>();
    theme_global.set_appearance(SharedString::from(normalized));
    let resolved = if normalized == "system" {
        loom_desktop::appearance::Appearance::System.resolve(theme_global.get_is_dark())
    } else {
        normalized
    };
    theme_global.set_active_theme(SharedString::from(resolved));
    if cfg!(target_os = "macos") {
        let handle = app.window().window_handle();
        loom_desktop::macos_window::apply(&handle, theme_global.get_active_theme().as_str());
    }
}

loom_desktop::ui_font_bindings!(PhotoApp, crate::Theme);

pub(crate) fn sync_macos_window(app: &PhotoApp, dirty: bool, save_path: Option<&Path>) {
    if cfg!(target_os = "macos") {
        let handle = app.window().window_handle();
        loom_desktop::macos_window::set_document_edited(&handle, dirty);
        loom_desktop::macos_window::set_represented_path(&handle, save_path);
    }
}
