//! Desktop polish: ToastQueue, PerfHudSampler, panel width persistence, and window title sync.

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};

use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use crate::{LoomPanelLayout, LoomPerfHudState, LoomToastItem, LoomToasts, PhotoApp};

thread_local! {
    static PHOTO_TOASTS: RefCell<loom_desktop::toast_queue::ToastQueue> =
        RefCell::new(loom_desktop::toast_queue::ToastQueue::new());
    static PHOTO_TOAST_TIMER: slint::Timer = slint::Timer::default();
    static PHOTO_PERF_HUD: RefCell<loom_desktop::perf_hud::PerfHudSampler> =
        RefCell::new(loom_desktop::perf_hud::PerfHudSampler::new(60));
    static PHOTO_PERF_TIMER: slint::Timer = slint::Timer::default();
    static PHOTO_RECOVERY_TIMER: slint::Timer = slint::Timer::default();
}

pub(crate) fn schedule_debounced_recovery(state: std::rc::Rc<crate::GuiState>) {
    PHOTO_RECOVERY_TIMER.with(|timer| {
        timer.stop();
        timer.start(
            slint::TimerMode::SingleShot,
            std::time::Duration::from_millis(2000),
            move || {
                if !state.recovery_enabled.get() {
                    return;
                }
                if let Ok(bytes) =
                    loom_photo_core::save_photo_canvas(&state.session.borrow().canvas)
                {
                    let _ = crate::record_snapshot_recovery("photo state", bytes);
                }
            },
        );
    });
}

static PHOTO_PERF_ENABLED: AtomicBool = AtomicBool::new(false);

fn sync_toasts(app: &PhotoApp) {
    let items: Vec<LoomToastItem> = PHOTO_TOASTS.with(|q| {
        q.borrow()
            .entries()
            .iter()
            .map(|e| LoomToastItem {
                id: e.id,
                message: SharedString::from(e.message.as_str()),
                intent: SharedString::from(e.intent.as_str()),
            })
            .collect()
    });
    app.global::<LoomToasts>()
        .set_items(ModelRc::new(VecModel::from(items)));
}

pub(crate) fn push_toast(app: &PhotoApp, message: impl Into<String>, intent: &str) {
    PHOTO_TOASTS.with(|q| {
        q.borrow_mut().push(message, intent);
    });
    sync_toasts(app);
    let weak = app.as_weak();
    PHOTO_TOAST_TIMER.with(|timer| {
        timer.start(
            slint::TimerMode::Repeated,
            std::time::Duration::from_millis(500),
            move || {
                let empty = PHOTO_TOASTS.with(|q| {
                    let mut q = q.borrow_mut();
                    let _ = q.prune_expired(std::time::Instant::now());
                    q.entries().is_empty()
                });
                if let Some(app) = weak.upgrade() {
                    sync_toasts(&app);
                }
                if empty {
                    PHOTO_TOAST_TIMER.with(|t| t.stop());
                }
            },
        );
    });
}

pub(crate) fn record_perf_rebuild() {
    if PHOTO_PERF_ENABLED.load(Ordering::Relaxed) {
        PHOTO_PERF_HUD.with(|s| s.borrow_mut().record_rebuild());
    }
}

pub(crate) fn perf_frame_start() -> Option<std::time::Instant> {
    PHOTO_PERF_ENABLED
        .load(Ordering::Relaxed)
        .then(std::time::Instant::now)
}

pub(crate) fn finish_perf_frame(started: Option<std::time::Instant>) {
    if let Some(started) = started {
        let ms = started.elapsed().as_secs_f32() * 1000.0;
        PHOTO_PERF_HUD.with(|s| s.borrow_mut().record_frame_ms(ms));
    }
}

fn sync_perf_hud(app: &PhotoApp) {
    let hud = app.global::<LoomPerfHudState>();
    PHOTO_PERF_HUD.with(|s| {
        let s = s.borrow();
        hud.set_fps_text(s.fps_text().into());
        hud.set_p95_text(s.p95_text().into());
        hud.set_rss_text(loom_desktop::perf_hud::PerfHudSampler::rss_text().into());
        hud.set_rebuilds_text(s.rebuilds_text().into());
    });
}

pub(crate) fn enable_perf_hud(app: &PhotoApp, enabled: bool) {
    PHOTO_PERF_ENABLED.store(enabled, Ordering::Relaxed);
    app.global::<LoomPerfHudState>().set_enabled(enabled);
    if enabled {
        sync_perf_hud(app);
        let weak = app.as_weak();
        PHOTO_PERF_TIMER.with(|timer| {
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
    } else {
        PHOTO_PERF_TIMER.with(|t| t.stop());
    }
}

pub(crate) fn wire_desktop_polish(app: &PhotoApp) {
    let layout = app.global::<LoomPanelLayout>();
    if let Some(w) = loom_desktop::settings_file::read_panel_width(
        "org.loom.photo",
        "panel_layers_width",
        180.0,
        320.0,
    ) {
        layout.set_left_width(w);
        app.set_layers_width(w);
    }
    if let Some(w) = loom_desktop::settings_file::read_panel_width(
        "org.loom.photo",
        "panel_inspector_width",
        260.0,
        380.0,
    ) {
        layout.set_right_width(w);
        app.set_inspector_width(w);
    }
    layout.on_left_width_committed(|w| {
        let _ = loom_desktop::settings_file::write_panel_width(
            "org.loom.photo",
            "panel_layers_width",
            w,
        );
    });
    layout.on_right_width_committed(|w| {
        let _ = loom_desktop::settings_file::write_panel_width(
            "org.loom.photo",
            "panel_inspector_width",
            w,
        );
    });

    let weak = app.as_weak();
    app.global::<LoomToasts>().on_dismiss(move |id| {
        PHOTO_TOASTS.with(|q| {
            q.borrow_mut().dismiss(id);
        });
        if let Some(app) = weak.upgrade() {
            sync_toasts(&app);
        }
    });

    if loom_desktop::perf_hud::PerfHudSampler::is_enabled() {
        enable_perf_hud(app, true);
    }
}
