#![cfg(target_os = "windows")]
//! Windows-specific platform safeguards: thin shim over the shared
//! `loom_desktop::windows_platform` bridge, adapting only the Present app
//! type. Call order, logging/status strings and semantics are unchanged.

use slint::ComponentHandle;

/// Select the software renderer automatically on Windows hosts without OpenGL 2.0+ shaders.
pub(crate) fn init_backend_if_needed() -> Result<(), String> {
    loom_desktop::windows_platform::init_backend_if_needed()
}

/// Clear any stale Alt modifier state left behind when Windows modal system
/// menus or move/size loops consume `VK_MENU` release events.
pub(crate) fn install_alt_modifier_guard(app: &crate::PresentApp) {
    loom_desktop::windows_platform::install_alt_modifier_guard(&app.window());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_opengl_probe_and_alt_guard_execute_safely() {
        let _gl = loom_desktop::windows_platform::windows_supports_opengl_shaders();
        let _pending = loom_desktop::windows_platform::has_pending_keyboard_input();
        crate::set_platform();
        let app = crate::PresentApp::new().expect("create PresentApp");
        install_alt_modifier_guard(&app);
        if std::env::var_os("SLINT_BACKEND").is_some() {
            init_backend_if_needed().expect("init backend with explicit SLINT_BACKEND");
        }
    }
}
