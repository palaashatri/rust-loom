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
    static PHOTO_RECOVERY_DEADLINE: std::cell::Cell<Option<std::time::Instant>> =
        const { std::cell::Cell::new(None) };
    static PHOTO_RECOVERY_PENDING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

static PHOTO_RECOVERY: std::sync::Mutex<Option<loom_production::snapshot::SnapshotRecovery>> =
    std::sync::Mutex::new(None);

pub(crate) fn initialize_recovery() -> Result<Option<Vec<u8>>, String> {
    let mut recovery = loom_production::snapshot::SnapshotRecovery::open("org.loom.photo")
        .map_err(|e| e.to_string())?;
    let restored = recovery.take_restored_payload();
    if let Ok(mut guard) = PHOTO_RECOVERY.lock() {
        *guard = Some(recovery);
    }
    Ok(restored)
}

pub(crate) fn record_recovery_bytes(bytes: Vec<u8>) -> Result<(), String> {
    let mut guard = PHOTO_RECOVERY
        .lock()
        .map_err(|_| "recovery lock poisoned".to_string())?;
    if let Some(recovery) = guard.as_mut() {
        recovery
            .record("photo state", bytes)
            .map(|_| ())
            .map_err(|e| e.to_string())
    } else {
        Ok(())
    }
}

pub(crate) fn checkpoint_recovery_bytes(bytes: Vec<u8>) -> Result<(), String> {
    let mut guard = PHOTO_RECOVERY
        .lock()
        .map_err(|_| "recovery lock poisoned".to_string())?;
    if let Some(recovery) = guard.as_mut() {
        recovery
            .checkpoint("loom-photo-package/v1", bytes)
            .map_err(|e| e.to_string())
    } else {
        Ok(())
    }
}

pub(crate) fn clear_recovery_on_clean_exit() {
    if let Ok(mut guard) = PHOTO_RECOVERY.lock() {
        if let Some(recovery) = guard.take() {
            let _ = recovery.clear();
        }
    }
}

struct RecoveryWorkerState {
    pending: Option<loom_photo_core::PhotoCanvas>,
}

fn recovery_worker_queue() -> &'static (std::sync::Mutex<RecoveryWorkerState>, std::sync::Condvar) {
    static WORKER: std::sync::OnceLock<(
        std::sync::Mutex<RecoveryWorkerState>,
        std::sync::Condvar,
    )> = std::sync::OnceLock::new();
    WORKER.get_or_init(|| {
        let pair = (
            std::sync::Mutex::new(RecoveryWorkerState { pending: None }),
            std::sync::Condvar::new(),
        );
        std::thread::Builder::new()
            .name("loom-photo-recovery".into())
            .spawn(|| {
                let (lock, cvar) = recovery_worker_queue();
                let mut backoff_ms = 500u64;
                loop {
                    let canvas = {
                        let mut guard = lock.lock().unwrap();
                        while guard.pending.is_none() {
                            guard = cvar.wait(guard).unwrap();
                        }
                        guard.pending.take()
                    };
                    if let Some(canvas) = canvas {
                        let ok = loom_photo_core::save_photo_canvas(&canvas)
                            .and_then(record_recovery_bytes)
                            .is_ok();
                        if ok {
                            backoff_ms = 500;
                        } else {
                            let mut guard = lock.lock().unwrap();
                            if guard.pending.is_none() {
                                guard.pending = Some(canvas);
                            }
                            drop(guard);
                            std::thread::sleep(std::time::Duration::from_millis(backoff_ms));
                            backoff_ms = (backoff_ms * 2).min(8000);
                        }
                    }
                }
            })
            .ok();
        pair
    })
}

fn enqueue_recovery_snapshot(canvas: loom_photo_core::PhotoCanvas) {
    let (lock, cvar) = recovery_worker_queue();
    if let Ok(mut guard) = lock.lock() {
        guard.pending = Some(canvas);
        cvar.notify_one();
    }
}

pub(crate) fn flush_recovery_if_pending(state: &std::rc::Rc<crate::GuiState>) {
    if !state.recovery_enabled.get() || state.in_slider_drag.get() {
        return;
    }
    if PHOTO_RECOVERY_PENDING.replace(false) {
        PHOTO_RECOVERY_DEADLINE.set(None);
        PHOTO_RECOVERY_TIMER.with(|t| t.stop());
        let canvas = state.session.borrow().canvas.clone();
        enqueue_recovery_snapshot(canvas);
    }
}

pub(crate) fn schedule_debounced_recovery(state: std::rc::Rc<crate::GuiState>) {
    if !state.recovery_enabled.get() {
        return;
    }
    PHOTO_RECOVERY_PENDING.set(true);
    let now = std::time::Instant::now();
    let deadline = PHOTO_RECOVERY_DEADLINE
        .get()
        .unwrap_or_else(|| now + std::time::Duration::from_secs(15));
    PHOTO_RECOVERY_DEADLINE.set(Some(deadline));

    if now >= deadline && !state.in_slider_drag.get() {
        flush_recovery_if_pending(&state);
        return;
    }

    let delay = std::time::Duration::from_millis(2000).min(deadline.saturating_duration_since(now));
    PHOTO_RECOVERY_TIMER.with(|timer| {
        timer.stop();
        timer.start(slint::TimerMode::SingleShot, delay, move || {
            flush_recovery_if_pending(&state);
        });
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
