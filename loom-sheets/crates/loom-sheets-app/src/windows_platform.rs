//! Windows-specific platform safeguards: thin shim over the shared
//! `loom_desktop::windows_platform` bridge, adapting only the Sheets app
//! type. Call order, logging/status strings and semantics are unchanged.
//!
//! Drift notes (vs the former per-app copies): this copy historically had
//! no in-file `cfg` attribute (the `mod` declaration in `main.rs` was
//! already `#[cfg(target_os = "windows")]`-gated, and still is), probed
//! pending keyboard input through an uninitialized `Msg` buffer instead
//! of the Writer/Present zero-initialized one (semantically identical —
//! only `PeekMessageW`'s return value is consulted), and carried no
//! Windows-only integration test. The first two are preserved here as
//! documentation; the shared bridge carries the zero-initialized probe.

use slint::ComponentHandle;

/// Select the software renderer automatically on Windows hosts without OpenGL 2.0+ shaders.
pub(crate) fn init_backend_if_needed() -> Result<(), String> {
    loom_desktop::windows_platform::init_backend_if_needed()
}

/// Clear any stale Alt modifier state left behind when Windows modal system
/// menus or move/size loops consume `VK_MENU` release events.
pub(crate) fn install_alt_modifier_guard(app: &crate::SheetsApp) {
    loom_desktop::windows_platform::install_alt_modifier_guard(&app.window());
}
