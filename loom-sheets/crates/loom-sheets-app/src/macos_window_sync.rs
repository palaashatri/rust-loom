#[cfg(target_os = "macos")]
use slint::ComponentHandle;

#[cfg(target_os = "macos")]
const APP_ICON_PNG: &[u8] =
    include_bytes!("../../../../loom-core/crates/loom-ui/ui/app-icons/loom-sheets.512.png");

pub(crate) fn init_app_icon() {
    #[cfg(target_os = "macos")]
    loom_desktop::macos_window::set_app_icon(APP_ICON_PNG);
}

pub(crate) fn sync_window_state(
    app: &crate::SheetsApp,
    dirty: bool,
    path: Option<&std::path::Path>,
) {
    #[cfg(target_os = "macos")]
    {
        let handle = app.window().window_handle();
        loom_desktop::macos_window::set_document_edited(&handle, dirty);
        loom_desktop::macos_window::set_represented_path(&handle, path);
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (app, dirty, path);
    }
}

thread_local! {
    static SHEETS_TOASTS: std::cell::RefCell<loom_desktop::toast_queue::ToastQueue> =
        std::cell::RefCell::new(loom_desktop::toast_queue::ToastQueue::new());
    static SHEETS_TOAST_TIMER: slint::Timer = slint::Timer::default();
    static SHEETS_PERF_HUD: std::cell::RefCell<loom_desktop::perf_hud::PerfHudSampler> =
        std::cell::RefCell::new(loom_desktop::perf_hud::PerfHudSampler::new(60));
    static SHEETS_PERF_TIMER: slint::Timer = slint::Timer::default();
}

static SHEETS_PERF_ENABLED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

fn sync_toasts(app: &crate::SheetsApp) {
    use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
    let items: Vec<crate::LoomToastItem> = SHEETS_TOASTS.with(|q| {
        q.borrow()
            .entries()
            .iter()
            .map(|e| crate::LoomToastItem {
                id: e.id,
                message: SharedString::from(e.message.as_str()),
                intent: SharedString::from(e.intent.as_str()),
            })
            .collect()
    });
    app.global::<crate::LoomToasts>()
        .set_items(ModelRc::new(VecModel::from(items)));
}

pub(crate) fn push_toast(app: &crate::SheetsApp, message: impl Into<String>, intent: &str) {
    SHEETS_TOASTS.with(|q| {
        q.borrow_mut().push(message, intent);
    });
    sync_toasts(app);
    let weak = slint::ComponentHandle::as_weak(app);
    SHEETS_TOAST_TIMER.with(|timer| {
        timer.start(
            slint::TimerMode::Repeated,
            std::time::Duration::from_millis(500),
            move || {
                let empty = SHEETS_TOASTS.with(|q| {
                    let mut q = q.borrow_mut();
                    let _ = q.prune_expired(std::time::Instant::now());
                    q.entries().is_empty()
                });
                if let Some(app) = weak.upgrade() {
                    sync_toasts(&app);
                }
                if empty {
                    SHEETS_TOAST_TIMER.with(|t| t.stop());
                }
            },
        );
    });
}

pub(crate) fn record_perf_rebuild() {
    if SHEETS_PERF_ENABLED.load(std::sync::atomic::Ordering::Relaxed) {
        SHEETS_PERF_HUD.with(|s| s.borrow_mut().record_rebuild());
    }
}

pub(crate) fn perf_frame_start() -> Option<std::time::Instant> {
    SHEETS_PERF_ENABLED
        .load(std::sync::atomic::Ordering::Relaxed)
        .then(std::time::Instant::now)
}

pub(crate) fn finish_perf_frame(started: Option<std::time::Instant>) {
    if let Some(started) = started {
        let ms = started.elapsed().as_secs_f32() * 1000.0;
        SHEETS_PERF_HUD.with(|s| s.borrow_mut().record_frame_ms(ms));
    }
}

fn sync_perf_hud(app: &crate::SheetsApp) {
    use slint::ComponentHandle;
    let hud = app.global::<crate::LoomPerfHudState>();
    SHEETS_PERF_HUD.with(|s| {
        let s = s.borrow();
        hud.set_fps_text(s.fps_text().into());
        hud.set_p95_text(s.p95_text().into());
        hud.set_rss_text(loom_desktop::perf_hud::PerfHudSampler::rss_text().into());
        hud.set_rebuilds_text(s.rebuilds_text().into());
    });
}

pub(crate) fn wire_desktop_polish(app: &crate::SheetsApp) {
    use slint::ComponentHandle;
    let layout = app.global::<crate::LoomPanelLayout>();
    if let Some(w) = loom_desktop::settings_file::read_panel_width(
        "org.loom.sheets",
        "panel_inspector_width",
        260.0,
        460.0,
    ) {
        layout.set_right_width(w);
    }
    layout.on_right_width_committed(|w| {
        let _ = loom_desktop::settings_file::write_panel_width(
            "org.loom.sheets",
            "panel_inspector_width",
            w,
        );
    });

    let weak = app.as_weak();
    app.global::<crate::LoomToasts>().on_dismiss(move |id| {
        SHEETS_TOASTS.with(|q| {
            q.borrow_mut().dismiss(id);
        });
        if let Some(app) = weak.upgrade() {
            sync_toasts(&app);
        }
    });

    if loom_desktop::perf_hud::PerfHudSampler::is_enabled() {
        SHEETS_PERF_ENABLED.store(true, std::sync::atomic::Ordering::Relaxed);
        app.global::<crate::LoomPerfHudState>().set_enabled(true);
        sync_perf_hud(app);
        let weak = app.as_weak();
        SHEETS_PERF_TIMER.with(|timer| {
            timer.start(
                slint::TimerMode::Repeated,
                std::time::Duration::from_millis(500),
                move || {
                    if let Some(app) = weak.upgrade() {
                        sync_perf_hud(&app);
                    }
                },
            );
        });
    }
}

/// Apply native titlebar appearance, app icon, dirty dot, and proxy icon once
/// the event loop has created the underlying AppKit window.
pub(crate) fn attach_window(app: &crate::SheetsApp, state: &std::rc::Rc<crate::GuiState>) {
    wire_desktop_polish(app);
    #[cfg(target_os = "macos")]
    {
        let weak = app.as_weak();
        let dirty = state.is_dirty();
        let path = state.save_path.borrow().clone();
        slint::invoke_from_event_loop(move || {
            if let Some(app) = weak.upgrade() {
                init_app_icon();
                let handle = app.window().window_handle();
                loom_desktop::macos_window::apply(
                    &handle,
                    app.global::<crate::Theme>().get_active_theme().as_str(),
                );
                loom_desktop::macos_window::set_document_edited(&handle, dirty);
                loom_desktop::macos_window::set_represented_path(&handle, path.as_deref());
            }
        })
        .ok();
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (app, state);
    }
}

#[cfg(test)]
mod desktop_polish_tests {
    use super::*;
    use slint::{ComponentHandle, Model};

    #[test]
    fn toast_push_and_dismiss_updates_global_model() {
        loom_test_support::capture::set_platform();
        let app = crate::SheetsApp::new().expect("create SheetsApp");
        wire_desktop_polish(&app);
        push_toast(&app, "Saved workbook", "success");
        let toasts = app.global::<crate::LoomToasts>();
        let items = toasts.get_items();
        assert_eq!(items.row_count(), 1);
        let first = items.row_data(0).expect("toast item");
        assert_eq!(first.message, "Saved workbook");
        toasts.invoke_dismiss(first.id);
        assert_eq!(toasts.get_items().row_count(), 0);
    }
}
