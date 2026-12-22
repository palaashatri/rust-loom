//! Windows-specific platform safeguards shared by every Loom desktop app:
//! - Fall back to Slint's software renderer when the system lacks OpenGL 2.0+
//!   shader support (e.g. Microsoft GDI Generic 1.1 in VMs or RDP sessions).
//! - Clear Slint's tracked Alt modifier if Win32 modal menu/resize loops
//!   (such as `Alt+Space -> Size -> Enter`) consume the `VK_MENU` release event.
//!
//! Historically each application carried its own copy of this module. The
//! copies differed only in the application type handed to the Alt guard,
//! Sheets' uninitialized-versus-zeroed pending-input message buffer (both
//! are only consulted through `PeekMessageW`'s return value, so the
//! zero-initialized form used here is semantically identical), Sheets'
//! missing in-file `cfg` attribute (its `mod` declaration was already
//! gated), and Writer/Present carrying a Windows-only integration test
//! that Sheets lacked. None of that was application-specific behaviour;
//! the implementation lives here once and each app keeps a thin shim in
//! its own `windows_platform.rs` that adapts its app type.

/// Whether a `wglGetProcAddress` result names a real shader entry point.
/// `wglGetProcAddress` returns 0, 1, 2, 3, or -1 (`usize::MAX`) on failure.
#[allow(dead_code)]
pub fn shader_proc_address_is_valid(proc_addr: usize) -> bool {
    proc_addr > 3 && proc_addr != usize::MAX
}

/// Whether the software-renderer fallback must be installed: only when the
/// user has not pinned a backend via `SLINT_BACKEND` and the host lacks
/// OpenGL 2.0+ shader support.
pub fn needs_software_fallback(slint_backend_env_set: bool, supports_opengl_shaders: bool) -> bool {
    !slint_backend_env_set && !supports_opengl_shaders
}

/// Why the Alt-release guard is considering a resync for a window event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AltGuardTrigger {
    /// The tracked modifiers show Alt released (`ModifiersChanged` with no
    /// Alt bit); Win32 modal loops may have swallowed the real `VK_MENU`
    /// release behind it.
    ModifiersAltReleased,
    /// A window-activity event (resize, move, focus gain, or mouse input)
    /// arrived with no keyboard input queued behind it.
    WindowActivity,
    /// Any other event; never resyncs.
    Other,
}

/// Pure Alt-guard decision: resync only for the triggering event kinds,
/// never while keyboard input is pending behind a window-activity event,
/// and never while `VK_MENU` is still physically down.
pub fn should_sync_alt_release(
    trigger: AltGuardTrigger,
    has_pending_keyboard_input: bool,
    vk_menu_down: bool,
) -> bool {
    if vk_menu_down {
        return false;
    }
    match trigger {
        AltGuardTrigger::ModifiersAltReleased => true,
        AltGuardTrigger::WindowActivity => !has_pending_keyboard_input,
        AltGuardTrigger::Other => false,
    }
}

/// Whether an Alt resync decision needs the native `VK_MENU` state at all:
/// only triggers that can sync (`should_sync_alt_release` with the menu
/// reportedly up) need it, so `Other` events and window activity with
/// keyboard input pending skip the native query.
pub fn alt_resync_needs_menu_query(
    trigger: AltGuardTrigger,
    has_pending_keyboard_input: bool,
) -> bool {
    match trigger {
        AltGuardTrigger::ModifiersAltReleased => true,
        AltGuardTrigger::WindowActivity => !has_pending_keyboard_input,
        AltGuardTrigger::Other => false,
    }
}

/// Whether a `GetAsyncKeyState(VK_MENU)` result shows Alt still held
/// (high bit set).
pub fn vk_menu_is_down(state: i16) -> bool {
    (state as u16 & 0x8000) != 0
}

/// Select the software renderer automatically on Windows hosts without
/// OpenGL 2.0+ shaders. No-op when `SLINT_BACKEND` pins a backend.
#[cfg(target_os = "windows")]
pub fn init_backend_if_needed() -> Result<(), String> {
    let backend_env_set = std::env::var_os("SLINT_BACKEND").is_some();
    // Short-circuit keeps the probe lazy: an explicit backend never pays
    // for the WGL preflight.
    let supports = backend_env_set || windows_supports_opengl_shaders();
    if backend_env_set {
        return Ok(());
    }
    // Spike: pin GPU Skia (the default picks Skia-software on some hosts).
    let renderer = if needs_software_fallback(backend_env_set, supports) { "software" } else { "skia-opengl" };
    let backend = i_slint_backend_winit::Backend::builder()
        .with_renderer_name(renderer)
        .build()
        .map_err(|error| error.to_string())?;
    slint::platform::set_platform(Box::new(backend)).map_err(|error| error.to_string())
}

/// No-op off Windows: there is no WGL preflight or software fallback to
/// select.
#[cfg(not(target_os = "windows"))]
pub fn init_backend_if_needed() -> Result<(), String> {
    Ok(())
}

/// Clear any stale Alt modifier state left behind when Windows modal system
/// menus or move/size loops consume `VK_MENU` release events.
#[cfg(target_os = "windows")]
#[allow(unsafe_code)]
pub fn install_alt_modifier_guard(window: &slint::Window) {
    use i_slint_backend_winit::winit::event::WindowEvent as WinitWindowEvent;
    use i_slint_backend_winit::{EventResult, WinitWindowAccessor};

    window.on_winit_window_event(|window, event| {
        let trigger = match event {
            WinitWindowEvent::ModifiersChanged(mods) => {
                if mods.state().alt_key() {
                    AltGuardTrigger::Other
                } else {
                    AltGuardTrigger::ModifiersAltReleased
                }
            }
            WinitWindowEvent::Resized(_)
            | WinitWindowEvent::Moved(_)
            | WinitWindowEvent::Focused(true)
            | WinitWindowEvent::MouseInput { .. } => AltGuardTrigger::WindowActivity,
            _ => AltGuardTrigger::Other,
        };
        // Short-circuit preserves the original laziness: pending keyboard
        // input is only probed behind window-activity triggers.
        let pending =
            matches!(trigger, AltGuardTrigger::WindowActivity) && has_pending_keyboard_input();
        // Short-circuit: events that cannot resync skip the native query.
        let menu_down = alt_resync_needs_menu_query(trigger, pending)
            && vk_menu_is_down(unsafe { GetAsyncKeyState(VK_MENU) });
        if should_sync_alt_release(trigger, pending, menu_down) {
            let _ = window.try_dispatch_event(slint::platform::WindowEvent::KeyReleased {
                text: slint::platform::Key::Alt.into(),
            });
            let _ = window.try_dispatch_event(slint::platform::WindowEvent::KeyReleased {
                text: slint::platform::Key::AltGr.into(),
            });
        }
        EventResult::Propagate
    });
}

/// No-op off Windows: no Win32 modal loop can swallow an Alt release.
#[cfg(not(target_os = "windows"))]
pub fn install_alt_modifier_guard<W: ?Sized>(_window: &W) {}

#[cfg(not(target_os = "windows"))]
/// Whether the host supports OpenGL 2.0+ shaders. Always true off Windows,
/// where no WGL preflight exists.
pub fn windows_supports_opengl_shaders() -> bool {
    true
}

#[cfg(not(target_os = "windows"))]
/// Whether keyboard input is queued on the platform message queue.
/// Always false off Windows.
pub fn has_pending_keyboard_input() -> bool {
    false
}

#[cfg(target_os = "windows")]
mod windows_impl {
    use std::ffi::{c_int, c_void};
    use std::ptr::null_mut;

    pub(crate) type Hwnd = *mut c_void;
    type Hdc = *mut c_void;
    type Hglrc = *mut c_void;

    const WS_POPUP: u32 = 0x8000_0000;
    const PFD_DOUBLEBUFFER: u32 = 0x0000_0001;
    const PFD_DRAW_TO_WINDOW: u32 = 0x0000_0004;
    const PFD_SUPPORT_OPENGL: u32 = 0x0000_0020;
    const PFD_TYPE_RGBA: u8 = 0;
    const PFD_MAIN_PLANE: u8 = 0;
    pub(crate) const VK_MENU: c_int = 0x12;
    const WM_KEYFIRST: u32 = 0x0100;
    const WM_KEYLAST: u32 = 0x0109;
    const PM_NOREMOVE: u32 = 0x0000;

    #[repr(C)]
    struct Point {
        x: i32,
        y: i32,
    }

    #[repr(C)]
    struct Msg {
        hwnd: Hwnd,
        message: u32,
        w_param: usize,
        l_param: isize,
        time: u32,
        pt: Point,
    }

    #[repr(C)]
    struct PixelFormatDescriptor {
        n_size: u16,
        n_version: u16,
        dw_flags: u32,
        i_pixel_type: u8,
        c_color_bits: u8,
        c_red_bits: u8,
        c_red_shift: u8,
        c_green_bits: u8,
        c_green_shift: u8,
        c_blue_bits: u8,
        c_blue_shift: u8,
        c_alpha_bits: u8,
        c_alpha_shift: u8,
        c_accum_bits: u8,
        c_accum_red_bits: u8,
        c_accum_green_bits: u8,
        c_accum_blue_bits: u8,
        c_accum_alpha_bits: u8,
        c_depth_bits: u8,
        c_stencil_bits: u8,
        c_aux_buffers: u8,
        i_layer_type: u8,
        b_reserved: u8,
        dw_layer_mask: u32,
        dw_visible_mask: u32,
        dw_damage_mask: u32,
    }

    #[allow(unsafe_code)]
    #[link(name = "user32")]
    unsafe extern "system" {
        fn CreateWindowExW(
            ex_style: u32,
            class_name: *const u16,
            window_name: *const u16,
            style: u32,
            x: c_int,
            y: c_int,
            width: c_int,
            height: c_int,
            parent: Hwnd,
            menu: *mut c_void,
            instance: *mut c_void,
            param: *mut c_void,
        ) -> Hwnd;
        fn DestroyWindow(hwnd: Hwnd) -> c_int;
        fn GetDC(hwnd: Hwnd) -> Hdc;
        fn ReleaseDC(hwnd: Hwnd, hdc: Hdc) -> c_int;
        pub(crate) fn GetAsyncKeyState(vkey: c_int) -> i16;
        fn PeekMessageW(
            msg: *mut Msg,
            hwnd: Hwnd,
            msg_filter_min: u32,
            msg_filter_max: u32,
            remove_msg: u32,
        ) -> c_int;
    }

    #[allow(unsafe_code)]
    #[link(name = "gdi32")]
    unsafe extern "system" {
        fn ChoosePixelFormat(hdc: Hdc, ppfd: *const PixelFormatDescriptor) -> c_int;
        fn SetPixelFormat(hdc: Hdc, format: c_int, ppfd: *const PixelFormatDescriptor) -> c_int;
    }

    #[allow(unsafe_code)]
    #[link(name = "opengl32")]
    unsafe extern "system" {
        fn wglCreateContext(hdc: Hdc) -> Hglrc;
        fn wglDeleteContext(hglrc: Hglrc) -> c_int;
        fn wglMakeCurrent(hdc: Hdc, hglrc: Hglrc) -> c_int;
        fn wglGetCurrentContext() -> Hglrc;
        fn wglGetCurrentDC() -> Hdc;
        fn wglGetProcAddress(name: *const u8) -> *const c_void;
    }

    #[allow(unsafe_code)]
    pub(crate) fn supports_opengl_shaders() -> bool {
        const STATIC_CLASS: [u16; 7] = [
            b'S' as u16,
            b'T' as u16,
            b'A' as u16,
            b'T' as u16,
            b'I' as u16,
            b'C' as u16,
            0,
        ];
        const EMPTY_TITLE: [u16; 1] = [0];

        let pfd = PixelFormatDescriptor {
            n_size: size_of::<PixelFormatDescriptor>() as u16,
            n_version: 1,
            dw_flags: PFD_DRAW_TO_WINDOW | PFD_SUPPORT_OPENGL | PFD_DOUBLEBUFFER,
            i_pixel_type: PFD_TYPE_RGBA,
            c_color_bits: 32,
            c_red_bits: 0,
            c_red_shift: 0,
            c_green_bits: 0,
            c_green_shift: 0,
            c_blue_bits: 0,
            c_blue_shift: 0,
            c_alpha_bits: 0,
            c_alpha_shift: 0,
            c_accum_bits: 0,
            c_accum_red_bits: 0,
            c_accum_green_bits: 0,
            c_accum_blue_bits: 0,
            c_accum_alpha_bits: 0,
            c_depth_bits: 24,
            c_stencil_bits: 8,
            c_aux_buffers: 0,
            i_layer_type: PFD_MAIN_PLANE,
            b_reserved: 0,
            dw_layer_mask: 0,
            dw_visible_mask: 0,
            dw_damage_mask: 0,
        };

        // Probe OpenGL 2.0+ shader support on an invisible dummy window so
        // systems with only GDI Generic OpenGL 1.1 select software rendering
        // instead of failing after the real window opens.
        unsafe {
            let hwnd = CreateWindowExW(
                0,
                STATIC_CLASS.as_ptr(),
                EMPTY_TITLE.as_ptr(),
                WS_POPUP,
                0,
                0,
                1,
                1,
                null_mut(),
                null_mut(),
                null_mut(),
                null_mut(),
            );
            if hwnd.is_null() {
                return false;
            }
            let hdc = GetDC(hwnd);
            let mut supported = false;
            if !hdc.is_null() {
                let format = ChoosePixelFormat(hdc, &pfd);
                if format != 0 && SetPixelFormat(hdc, format, &pfd) != 0 {
                    let hglrc = wglCreateContext(hdc);
                    if !hglrc.is_null() {
                        // Preserve the caller's current context: the probe
                        // may run on a thread that already has one bound,
                        // and `wglMakeCurrent` failure also clears it.
                        let prev_hglrc = wglGetCurrentContext();
                        let prev_hdc = wglGetCurrentDC();
                        if wglMakeCurrent(hdc, hglrc) != 0 {
                            let proc_addr =
                                wglGetProcAddress(c"glCreateShader".as_ptr().cast()) as usize;
                            // wglGetProcAddress returns 0, 1, 2, 3, or -1 on failure.
                            supported = super::shader_proc_address_is_valid(proc_addr);
                            wglMakeCurrent(null_mut(), null_mut());
                        }
                        let _ = wglMakeCurrent(prev_hdc, prev_hglrc);
                        wglDeleteContext(hglrc);
                    }
                }
                ReleaseDC(hwnd, hdc);
            }
            DestroyWindow(hwnd);
            supported
        }
    }

    #[allow(unsafe_code)]
    pub(crate) fn pending_keyboard_input() -> bool {
        let mut msg = Msg {
            hwnd: null_mut(),
            message: 0,
            w_param: 0,
            l_param: 0,
            time: 0,
            pt: Point { x: 0, y: 0 },
        };
        unsafe { PeekMessageW(&mut msg, null_mut(), WM_KEYFIRST, WM_KEYLAST, PM_NOREMOVE) != 0 }
    }
}

#[cfg(target_os = "windows")]
use windows_impl::{GetAsyncKeyState, VK_MENU};

#[cfg(target_os = "windows")]
/// Whether the host supports OpenGL 2.0+ shaders, probed through a WGL
/// dummy-window preflight.
pub fn windows_supports_opengl_shaders() -> bool {
    windows_impl::supports_opengl_shaders()
}

#[cfg(target_os = "windows")]
/// Whether keyboard input is queued on the Win32 message queue.
pub fn has_pending_keyboard_input() -> bool {
    windows_impl::pending_keyboard_input()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shader_proc_address_rejects_failure_sentinels() {
        for failure in [0_usize, 1, 2, 3, usize::MAX] {
            assert!(!shader_proc_address_is_valid(failure), "{failure}");
        }
        assert!(shader_proc_address_is_valid(4));
        assert!(shader_proc_address_is_valid(0x7ff0_0000));
    }

    #[test]
    fn software_fallback_only_when_unpinned_and_unsupported() {
        assert!(needs_software_fallback(false, false));
        assert!(!needs_software_fallback(true, false));
        assert!(!needs_software_fallback(false, true));
        assert!(!needs_software_fallback(true, true));
    }

    #[test]
    fn alt_release_syncs_only_for_triggers_with_menu_up() {
        use AltGuardTrigger::*;
        // Alt released per modifiers: sync unless VK_MENU is down again.
        assert!(should_sync_alt_release(ModifiersAltReleased, false, false));
        assert!(!should_sync_alt_release(ModifiersAltReleased, false, true));
        // Window activity: sync only with nothing queued and Alt up.
        assert!(should_sync_alt_release(WindowActivity, false, false));
        assert!(!should_sync_alt_release(WindowActivity, true, false));
        assert!(!should_sync_alt_release(WindowActivity, false, true));
        assert!(!should_sync_alt_release(WindowActivity, true, true));
        // Anything else never syncs.
        assert!(!should_sync_alt_release(Other, false, false));
        assert!(!should_sync_alt_release(Other, true, true));
    }

    #[test]
    fn menu_query_skipped_when_resync_impossible() {
        use AltGuardTrigger::*;
        // Mirrors should_sync_alt_release with the menu reportedly up.
        assert!(alt_resync_needs_menu_query(ModifiersAltReleased, false));
        assert!(alt_resync_needs_menu_query(WindowActivity, false));
        assert!(!alt_resync_needs_menu_query(WindowActivity, true));
        assert!(!alt_resync_needs_menu_query(Other, false));
        assert!(!alt_resync_needs_menu_query(Other, true));
    }

    #[test]
    fn vk_menu_high_bit_means_down() {
        assert!(vk_menu_is_down(-32768));
        assert!(vk_menu_is_down(-1));
        assert!(!vk_menu_is_down(0));
        assert!(!vk_menu_is_down(1));
        assert!(!vk_menu_is_down(0x7fff));
    }

    #[test]
    fn non_windows_stubs_are_noops() {
        #[cfg(not(target_os = "windows"))]
        {
            assert!(windows_supports_opengl_shaders());
            assert!(!has_pending_keyboard_input());
            init_backend_if_needed().expect("stub init is a no-op");
            install_alt_modifier_guard(&());
        }
    }
}
