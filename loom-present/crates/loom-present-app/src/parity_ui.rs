//! Wiring for Present P0 parity features: StyleEffectsPanel, AnimationInspector,
//! Hidden Slide toggle, Group/Ungroup, Lock/Unlock, Flip H/V, and Lists.

use std::cell::RefCell;
use std::rc::Rc;

use loom_present_core::animations::{
    add_animation, remove_animation, AnimationEffect, AnimationPhase, BuildTrigger,
};
use loom_present_core::group_lock::{flip_elements, group_elements, set_locked, ungroup_elements};
use loom_present_core::list_text::{format_list_paragraphs, parse_list_paragraphs, ListStyle};
use loom_present_core::rich_style::{DropShadowConfig, ElementEffects, GradientFill, StrokeDash};
use loom_present_core::{PresentationSession, SlideElement};
use slint::ComponentHandle;

use crate::{refresh, set_status, ElementInk, GuiState, PresentApp};

pub(crate) fn publish_slide_meta(app: &PresentApp, session: &PresentationSession) {
    let ink = app.global::<ElementInk>();
    if let Some(slide) = session.document.active_slide() {
        ink.set_build_count(slide.animations.len() as i32);
        ink.set_slide_hidden(slide.hidden);
        ink.set_comment_count(slide.comments.len() as i32);
        let summary = slide
            .comments
            .last()
            .map(|c| format!("{}: {}", c.author, c.text))
            .unwrap_or_default();
        ink.set_active_comment_text(summary.into());
    }
    ink.set_slide_footer_text(session.document.footer_text.as_str().into());
    ink.set_show_slide_number(session.document.show_slide_number);
    ink.set_active_slide_number((session.document.active_index + 1) as i32);
    crate::animation_playback::sync_build_order(app, session);
}

pub(crate) fn publish_selection_effects(app: &PresentApp, session: &PresentationSession) {
    let ink = app.global::<ElementInk>();
    let Some(slide) = session.document.active_slide() else {
        return;
    };
    let selected: Vec<&SlideElement> = slide
        .elements
        .iter()
        .filter(|e| session.selected_elements.contains(&e.id))
        .collect();
    if let Some(first) = selected.first() {
        let eff = first.effects.clone().unwrap_or_default();
        ink.set_effects_opacity_pct((eff.opacity * 100.0).round() as i32);
        ink.set_effects_corner_radius_px(eff.corner_radius.round() as i32);
        ink.set_effects_stroke_width_px(eff.stroke_width.round() as i32);
        ink.set_effects_stroke_dash(match eff.stroke_dash {
            StrokeDash::Solid => 0,
            StrokeDash::Dashed => 1,
            StrokeDash::Dotted => 2,
        });
        ink.set_effects_has_shadow(eff.shadow.is_some());
        ink.set_effects_has_gradient(eff.gradient.is_some());
        ink.set_selection_locked(selected.iter().any(|e| e.locked));
        ink.set_selection_grouped(selected.iter().any(|e| e.group_id.is_some()));
    } else {
        ink.set_selection_locked(false);
        ink.set_selection_grouped(false);
    }
}

fn mutate_selected_effects(
    app: &PresentApp,
    state: &Rc<GuiState>,
    label: &str,
    mut f: impl FnMut(&mut ElementEffects),
) {
    let mut session = state.session.borrow_mut();
    let ids = session.selected_elements.clone();
    if ids.is_empty() {
        return;
    }
    session.checkpoint();
    let mut changed = false;
    if let Some(slide) = session.document.active_slide_mut() {
        for el in &mut slide.elements {
            if ids.contains(&el.id) && !el.locked {
                let mut eff = el.effects.clone().unwrap_or_default();
                f(&mut eff);
                el.effects = if eff.is_default() { None } else { Some(eff) };
                changed = true;
            }
        }
    }
    if changed {
        drop(session);
        refresh(app, state);
        set_status(app, label);
    } else {
        set_status(app, "Selection is locked");
        push_toast(app, "Selection is locked", "warning");
    }
}

pub(crate) fn handle_arrange_parity(app: &PresentApp, state: &Rc<GuiState>, action: &str) -> bool {
    if let Some(op) = loom_present_core::BooleanOp::from_action(action) {
        let mut session = state.session.borrow_mut();
        let ok = session.boolean_combine_selected(op);
        let msg = if ok {
            format!("Applied boolean {}", op.label())
        } else {
            "Select 2+ unlocked shapes to combine".to_string()
        };
        drop(session);
        if ok {
            refresh(app, state);
        }
        set_status(app, msg);
        return true;
    }
    if !matches!(
        action,
        "group" | "ungroup" | "toggle-lock" | "flip-h" | "flip-v"
    ) {
        return false;
    }
    let mut session = state.session.borrow_mut();
    let ids: Vec<String> = session.selected_elements.to_vec();
    if ids.is_empty() {
        return false;
    }
    session.checkpoint();
    let Some(slide) = session.document.active_slide_mut() else {
        return false;
    };
    let msg = match action {
        "group" => {
            if group_elements(slide, &ids).is_some() {
                "Grouped elements"
            } else {
                "Select 2+ elements to group"
            }
        }
        "ungroup" => {
            let gids: Vec<String> = slide
                .elements
                .iter()
                .filter(|e| ids.contains(&e.id))
                .filter_map(|e| e.group_id.clone())
                .collect();
            let mut n = 0;
            for gid in gids {
                n += ungroup_elements(slide, &gid);
            }
            if n > 0 {
                "Ungrouped elements"
            } else {
                "Selection is not grouped"
            }
        }
        "toggle-lock" => {
            let any_locked = slide
                .elements
                .iter()
                .any(|e| ids.contains(&e.id) && e.locked);
            set_locked(slide, &ids, !any_locked);
            if !any_locked {
                "Locked selection"
            } else {
                "Unlocked selection"
            }
        }
        "flip-h" => {
            if flip_elements(slide, &ids, true) > 0 {
                "Flipped horizontally"
            } else {
                "Selection is locked"
            }
        }
        "flip-v" => {
            if flip_elements(slide, &ids, false) > 0 {
                "Flipped vertically"
            } else {
                "Selection is locked"
            }
        }
        _ => return false,
    };
    drop(session);
    refresh(app, state);
    set_status(app, msg);
    true
}

pub(crate) fn toggle_list_style(app: &PresentApp, state: &Rc<GuiState>, style: ListStyle) {
    let mut session = state.session.borrow_mut();
    let ids = session.selected_elements.clone();
    if ids.is_empty() {
        return;
    }
    session.checkpoint();
    let mut changed = false;
    if let Some(slide) = session.document.active_slide_mut() {
        for el in &mut slide.elements {
            if ids.contains(&el.id) && !el.locked {
                let mut paras = parse_list_paragraphs(&el.content);
                for p in &mut paras {
                    p.style = if p.style == style {
                        ListStyle::None
                    } else {
                        style
                    };
                }
                let updated = format_list_paragraphs(&paras);
                if updated != el.content {
                    el.content = updated;
                    el.runs.clear();
                    changed = true;
                }
            }
        }
    }
    if changed {
        drop(session);
        refresh(app, state);
    } else {
        session.cancel_checkpoint();
    }
}

thread_local! {
    static PRESENT_TOASTS: RefCell<loom_desktop::toast_queue::ToastQueue> =
        RefCell::new(loom_desktop::toast_queue::ToastQueue::new());
    static PRESENT_TOAST_TIMER: slint::Timer = slint::Timer::default();
    static PRESENT_PERF_HUD: RefCell<loom_desktop::perf_hud::PerfHudSampler> =
        RefCell::new(loom_desktop::perf_hud::PerfHudSampler::new(60));
    static PRESENT_PERF_TIMER: slint::Timer = slint::Timer::default();
}

static PRESENT_PERF_ENABLED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

fn sync_toasts(app: &PresentApp) {
    use slint::{ModelRc, SharedString, VecModel};
    let items: Vec<crate::LoomToastItem> = PRESENT_TOASTS.with(|q| {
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

pub(crate) fn push_toast(app: &PresentApp, message: impl Into<String>, intent: &str) {
    PRESENT_TOASTS.with(|q| {
        q.borrow_mut().push(message, intent);
    });
    sync_toasts(app);
    let weak = app.as_weak();
    PRESENT_TOAST_TIMER.with(|timer| {
        timer.start(
            slint::TimerMode::Repeated,
            std::time::Duration::from_millis(500),
            move || {
                let empty = PRESENT_TOASTS.with(|q| {
                    let mut q = q.borrow_mut();
                    let _ = q.prune_expired(std::time::Instant::now());
                    q.entries().is_empty()
                });
                if let Some(app) = weak.upgrade() {
                    sync_toasts(&app);
                }
                if empty {
                    PRESENT_TOAST_TIMER.with(|t| t.stop());
                }
            },
        );
    });
}

pub(crate) fn record_perf_rebuild() {
    if PRESENT_PERF_ENABLED.load(std::sync::atomic::Ordering::Relaxed) {
        PRESENT_PERF_HUD.with(|s| s.borrow_mut().record_rebuild());
    }
}

pub(crate) fn perf_frame_start() -> Option<std::time::Instant> {
    PRESENT_PERF_ENABLED
        .load(std::sync::atomic::Ordering::Relaxed)
        .then(std::time::Instant::now)
}

pub(crate) fn finish_perf_frame(started: Option<std::time::Instant>) {
    if let Some(started) = started {
        let ms = started.elapsed().as_secs_f32() * 1000.0;
        PRESENT_PERF_HUD.with(|s| s.borrow_mut().record_frame_ms(ms));
    }
}

fn sync_perf_hud(app: &PresentApp) {
    let hud = app.global::<crate::LoomPerfHudState>();
    PRESENT_PERF_HUD.with(|s| {
        let s = s.borrow();
        hud.set_fps_text(s.fps_text().into());
        hud.set_p95_text(s.p95_text().into());
        hud.set_rss_text(loom_desktop::perf_hud::PerfHudSampler::rss_text().into());
        hud.set_rebuilds_text(s.rebuilds_text().into());
    });
}

pub(crate) fn enable_perf_hud(app: &PresentApp) {
    PRESENT_PERF_ENABLED.store(true, std::sync::atomic::Ordering::Relaxed);
    app.global::<crate::LoomPerfHudState>().set_enabled(true);
    sync_perf_hud(app);
    let weak = app.as_weak();
    PRESENT_PERF_TIMER.with(|timer| {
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

pub(crate) fn wire_desktop_polish(app: &PresentApp) {
    let layout = app.global::<crate::LoomPanelLayout>();
    if let Some(w) = loom_desktop::settings_file::read_panel_width(
        "org.loom.present",
        "panel_navigator_width",
        180.0,
        360.0,
    ) {
        layout.set_left_width(w);
    }
    if let Some(w) = loom_desktop::settings_file::read_panel_width(
        "org.loom.present",
        "panel_inspector_width",
        240.0,
        420.0,
    ) {
        layout.set_right_width(w);
    }
    layout.on_left_width_committed(|w| {
        let _ = loom_desktop::settings_file::write_panel_width(
            "org.loom.present",
            "panel_navigator_width",
            w,
        );
    });
    layout.on_right_width_committed(|w| {
        let _ = loom_desktop::settings_file::write_panel_width(
            "org.loom.present",
            "panel_inspector_width",
            w,
        );
    });

    let weak = app.as_weak();
    app.global::<crate::LoomToasts>().on_dismiss(move |id| {
        PRESENT_TOASTS.with(|q| {
            q.borrow_mut().dismiss(id);
        });
        if let Some(app) = weak.upgrade() {
            sync_toasts(&app);
        }
    });

    if loom_desktop::perf_hud::PerfHudSampler::is_enabled() {
        enable_perf_hud(app);
    }
}

pub(crate) fn wire(app: &PresentApp, state: &Rc<GuiState>) {
    wire_desktop_polish(app);
    let ink = app.global::<ElementInk>();

    {
        let app_ref = app.as_weak();
        let state = state.clone();
        ink.on_effects_set_opacity(move |pct| {
            if let Some(app) = app_ref.upgrade() {
                let op = (pct.clamp(10, 100) as f32) / 100.0;
                mutate_selected_effects(&app, &state, "Updated opacity", |e| e.opacity = op);
            }
        });
    }
    {
        let app_ref = app.as_weak();
        let state = state.clone();
        ink.on_effects_set_corner_radius(move |px| {
            if let Some(app) = app_ref.upgrade() {
                let r = px.clamp(0, 48) as f32;
                mutate_selected_effects(&app, &state, "Updated corner radius", |e| {
                    e.corner_radius = r
                });
            }
        });
    }
    {
        let app_ref = app.as_weak();
        let state = state.clone();
        ink.on_effects_set_stroke_width(move |px| {
            if let Some(app) = app_ref.upgrade() {
                let w = px.clamp(0, 12) as f32;
                mutate_selected_effects(&app, &state, "Updated stroke width", |e| {
                    e.stroke_width = w;
                    if w > 0.0 && e.stroke_color.is_none() {
                        e.stroke_color = Some("#1d1d1f".into());
                    }
                });
            }
        });
    }
    {
        let app_ref = app.as_weak();
        let state = state.clone();
        ink.on_effects_cycle_stroke_dash(move || {
            if let Some(app) = app_ref.upgrade() {
                mutate_selected_effects(&app, &state, "Cycled stroke dash", |e| {
                    e.stroke_dash = match e.stroke_dash {
                        StrokeDash::Solid => StrokeDash::Dashed,
                        StrokeDash::Dashed => StrokeDash::Dotted,
                        StrokeDash::Dotted => StrokeDash::Solid,
                    };
                });
            }
        });
    }
    {
        let app_ref = app.as_weak();
        let state = state.clone();
        ink.on_effects_toggle_shadow(move || {
            if let Some(app) = app_ref.upgrade() {
                mutate_selected_effects(&app, &state, "Toggled drop shadow", |e| {
                    e.shadow = if e.shadow.is_some() {
                        None
                    } else {
                        Some(DropShadowConfig::default())
                    };
                });
            }
        });
    }
    {
        let app_ref = app.as_weak();
        let state = state.clone();
        ink.on_effects_toggle_gradient(move || {
            if let Some(app) = app_ref.upgrade() {
                mutate_selected_effects(&app, &state, "Toggled gradient fill", |e| {
                    e.gradient = if e.gradient.is_some() {
                        None
                    } else {
                        Some(GradientFill::default())
                    };
                });
            }
        });
    }
    {
        let app_ref = app.as_weak();
        let state = state.clone();
        ink.on_add_build(move |phase_idx, trigger_idx| {
            if let Some(app) = app_ref.upgrade() {
                let mut session = state.session.borrow_mut();
                let Some(el_id) = session.selected_elements.first().cloned() else {
                    return;
                };
                session.checkpoint();
                let phase = match phase_idx {
                    1 => AnimationPhase::Action,
                    2 => AnimationPhase::BuildOut,
                    _ => AnimationPhase::BuildIn,
                };
                let trigger = match trigger_idx {
                    1 => BuildTrigger::WithPrevious,
                    2 => BuildTrigger::AfterPrevious,
                    _ => BuildTrigger::OnClick,
                };
                let mut changed = false;
                if let Some(slide) = session.document.active_slide_mut() {
                    add_animation(slide, el_id, AnimationEffect::FadeIn, phase, trigger, 350);
                    changed = true;
                }
                if changed {
                    drop(session);
                    refresh(&app, &state);
                    set_status(&app, "Added build animation");
                } else {
                    session.cancel_checkpoint();
                }
            }
        });
    }
    {
        let app_ref = app.as_weak();
        let state = state.clone();
        ink.on_remove_last_build(move || {
            if let Some(app) = app_ref.upgrade() {
                let mut session = state.session.borrow_mut();
                session.checkpoint();
                let mut changed = false;
                if let Some(slide) = session.document.active_slide_mut() {
                    if !slide.animations.is_empty() {
                        let last = slide.animations.len() - 1;
                        remove_animation(slide, last);
                        changed = true;
                    }
                }
                if changed {
                    drop(session);
                    refresh(&app, &state);
                    set_status(&app, "Removed build animation");
                } else {
                    session.cancel_checkpoint();
                }
            }
        });
    }
    {
        let app_ref = app.as_weak();
        ink.on_cycle_build_phase(move || {
            if let Some(app) = app_ref.upgrade() {
                let g = app.global::<ElementInk>();
                g.set_build_phase((g.get_build_phase() + 1) % 3);
            }
        });
    }
    {
        let app_ref = app.as_weak();
        ink.on_cycle_build_trigger(move || {
            if let Some(app) = app_ref.upgrade() {
                let g = app.global::<ElementInk>();
                g.set_build_trigger((g.get_build_trigger() + 1) % 3);
            }
        });
    }
    {
        let app_ref = app.as_weak();
        let state = state.clone();
        ink.on_toggle_slide_hidden(move || {
            if let Some(app) = app_ref.upgrade() {
                let mut session = state.session.borrow_mut();
                session.checkpoint();
                let mut hidden = false;
                let mut changed = false;
                if let Some(slide) = session.document.active_slide_mut() {
                    slide.hidden = !slide.hidden;
                    hidden = slide.hidden;
                    changed = true;
                }
                if changed {
                    drop(session);
                    refresh(&app, &state);
                    set_status(
                        &app,
                        if hidden {
                            "Slide hidden"
                        } else {
                            "Slide visible"
                        },
                    );
                } else {
                    session.cancel_checkpoint();
                }
            }
        });
    }
    wire_p1_controls(app, state);
}

pub(crate) fn select_prev_slide(app: &PresentApp, state: &Rc<GuiState>) {
    let (from_slide, target) = {
        let session = state.session.borrow();
        let index = session.document.active_index;
        let from = session.document.active_slide().cloned();
        let next = if app.get_is_preview_mode() {
            loom_present_core::animations::prev_visible_slide(&session.document.slides, index)
        } else {
            index.checked_sub(1)
        };
        (from, next)
    };
    if let Some(target) = target {
        let (to_slide, is_morph) = {
            let mut session = state.session.borrow_mut();
            session.end_table_text_edit();
            if session.document.select_slide(target) {
                session.clear_selection();
            }
            let to = session.document.active_slide().cloned();
            let morph = to.as_ref().is_some_and(|s| {
                session.transition_for(&s.id) == loom_present_core::TransitionKind::Morph
            });
            (to, morph)
        };
        state.selected_element.set(0);
        refresh(app, state);
        if app.get_is_preview_mode() && is_morph {
            if let (Some(from), Some(to)) = (from_slide, to_slide) {
                crate::morph_playback::start(app, state, from, to);
            }
        } else {
            crate::morph_playback::cancel();
        }
        if app.get_is_preview_mode() {
            crate::animation_playback::start_slide_builds(app, state, false);
        }
    }
}

pub(crate) fn select_next_slide(app: &PresentApp, state: &Rc<GuiState>) {
    if app.get_is_preview_mode() && crate::animation_playback::advance_click_build(app, state) {
        return;
    }
    let (from_slide, target) = {
        let session = state.session.borrow();
        let index = session.document.active_index;
        let from = session.document.active_slide().cloned();
        let next = if app.get_is_preview_mode() {
            loom_present_core::animations::next_visible_slide(&session.document.slides, index)
        } else if index + 1 < session.document.len() {
            Some(index + 1)
        } else {
            None
        };
        (from, next)
    };
    if let Some(target) = target {
        let (to_slide, is_morph) = {
            let mut session = state.session.borrow_mut();
            session.end_table_text_edit();
            if session.document.select_slide(target) {
                session.clear_selection();
            }
            let to = session.document.active_slide().cloned();
            let morph = to.as_ref().is_some_and(|s| {
                session.transition_for(&s.id) == loom_present_core::TransitionKind::Morph
            });
            (to, morph)
        };
        state.selected_element.set(0);
        refresh(app, state);
        if app.get_is_preview_mode() && is_morph {
            if let (Some(from), Some(to)) = (from_slide, to_slide) {
                crate::morph_playback::start(app, state, from, to);
            }
        } else {
            crate::morph_playback::cancel();
        }
        if app.get_is_preview_mode() {
            crate::animation_playback::start_slide_builds(app, state, false);
        }
    }
}

pub(crate) fn handle_element_moved(app: &PresentApp, state: &Rc<GuiState>, dx: f32, dy: f32) {
    if app.get_is_preview_mode() {
        return;
    }
    let mut drag = state.drag_state.borrow_mut();
    if drag.mode != Some(crate::HandleKind::Move) {
        return;
    }
    let (targets, guides, spacing_guides) = {
        let session = state.session.borrow();
        crate::move_targets(&session, &drag.elements, dx, dy)
    };
    let changed = {
        let session = state.session.borrow();
        targets.iter().any(|(id, x, y, width, height)| {
            session
                .document
                .active_slide()
                .and_then(|slide| slide.elements.iter().find(|element| element.id == *id))
                .filter(|element| !element.locked)
                .map(|element| {
                    (element.x - *x).abs() > f32::EPSILON
                        || (element.y - *y).abs() > f32::EPSILON
                        || (element.width - *width).abs() > f32::EPSILON
                        || (element.height - *height).abs() > f32::EPSILON
                })
                .unwrap_or(false)
        })
    };
    if changed {
        let mut session = state.session.borrow_mut();
        if !drag.checkpointed {
            session.checkpoint();
            drag.checkpointed = true;
        }
        for (id, x, y, width, height) in &targets {
            let locked = session
                .document
                .active_slide()
                .is_some_and(|s| loom_present_core::group_lock::is_element_locked(s, id));
            if !locked {
                session.transform_element_no_checkpoint(id, *x, *y, *width, *height);
            }
        }
        if let Some((_, x, y, w, _)) = targets.first() {
            drag.hud_text = format!("X: {:.0}  Y: {:.0}", x, y);
            drag.hud_x = (x + w * 0.5).clamp(40.0, 960.0);
            drag.hud_y = (y - 26.0).max(8.0);
        }
        drag.guides = guides;
        drag.spacing_guides = spacing_guides;
    }
    drop(drag);
    crate::refresh_without_recovery(app, state);
}

thread_local! {
    static FORMAT_PAINTER: RefCell<Option<(loom_present_core::ElementStyle, Option<ElementEffects>)>> = const { RefCell::new(None) };
}

pub(crate) fn wire_p1_controls(app: &PresentApp, state: &Rc<GuiState>) {
    let ink = app.global::<ElementInk>();
    {
        let app_ref = app.as_weak();
        let state = Rc::clone(state);
        ink.on_toggle_slide_sorter(move || {
            if let Some(app) = app_ref.upgrade() {
                let ink = app.global::<ElementInk>();
                ink.set_slide_sorter_open(!ink.get_slide_sorter_open());
                app.invoke_view_state_changed();
                refresh(&app, &state);
            }
        });
    }
    {
        let app_ref = app.as_weak();
        let state = Rc::clone(state);
        app.global::<crate::ObjectParts>()
            .on_sorter_select_slide(move |idx| {
                if let Some(app) = app_ref.upgrade() {
                    if idx >= 0 {
                        let mut session = state.session.borrow_mut();
                        if session.document.select_slide(idx as usize) {
                            session.clear_selection();
                            crate::morph_playback::cancel();
                            app.set_reveal(1.0);
                        }
                        drop(session);
                        state.selected_element.set(0);
                        refresh(&app, &state);
                    }
                }
            });
    }
    {
        let app_ref = app.as_weak();
        let state = Rc::clone(state);
        ink.on_set_slide_footer(move |text| {
            if let Some(app) = app_ref.upgrade() {
                let mut session = state.session.borrow_mut();
                session.checkpoint();
                session.document.footer_text = text.to_string();
                drop(session);
                refresh(&app, &state);
            }
        });
    }
    {
        let app_ref = app.as_weak();
        let state = Rc::clone(state);
        ink.on_toggle_slide_number(move || {
            if let Some(app) = app_ref.upgrade() {
                let mut session = state.session.borrow_mut();
                session.checkpoint();
                session.document.show_slide_number = !session.document.show_slide_number;
                drop(session);
                refresh(&app, &state);
            }
        });
    }
    {
        let app_ref = app.as_weak();
        let state = Rc::clone(state);
        ink.on_copy_format_style(move || {
            if let Some(app) = app_ref.upgrade() {
                let session = state.session.borrow();
                if let Some(el) = session.document.active_slide().and_then(|s| {
                    s.elements
                        .iter()
                        .find(|e| session.selected_elements.contains(&e.id))
                }) {
                    FORMAT_PAINTER.with(|fp| {
                        *fp.borrow_mut() = Some((el.style.clone(), el.effects.clone()));
                    });
                    app.global::<ElementInk>().set_format_painter_active(true);
                    set_status(&app, "Copied element style");
                }
            }
        });
    }
    {
        let app_ref = app.as_weak();
        let state = Rc::clone(state);
        ink.on_apply_format_style(move || {
            if let Some(app) = app_ref.upgrade() {
                let copied = FORMAT_PAINTER.with(|fp| fp.borrow().clone());
                if let Some((style, effects)) = copied {
                    let mut session = state.session.borrow_mut();
                    let ids = session.selected_elements.clone();
                    if !ids.is_empty() {
                        session.checkpoint();
                        if let Some(slide) = session.document.active_slide_mut() {
                            for el in &mut slide.elements {
                                if ids.contains(&el.id) && !el.locked {
                                    el.style = style.clone();
                                    el.effects = effects.clone();
                                    for run in &mut el.runs {
                                        run.bold = style.bold;
                                        run.italic = Some(style.italic);
                                        run.underline = Some(style.underline);
                                        run.strikethrough = Some(style.strikethrough);
                                        run.font_family = style.font_family.clone();
                                        run.font_size_pt = style.font_size_pt;
                                        run.color = style.color.clone();
                                    }
                                }
                            }
                        }
                        drop(session);
                        refresh(&app, &state);
                        set_status(&app, "Applied element style");
                    }
                }
            }
        });
    }
    crate::animation_playback::wire_build_order(app, state);
    wire_keynote_parity_callbacks(app, state);
}

fn wire_keynote_parity_callbacks(app: &PresentApp, state: &Rc<GuiState>) {
    let ink = app.global::<ElementInk>();
    {
        let app_ref = app.as_weak();
        ink.on_cycle_transition_direction(move || {
            if let Some(app) = app_ref.upgrade() {
                let g = app.global::<ElementInk>();
                g.set_transition_direction((g.get_transition_direction() + 1) % 4);
            }
        });
    }
    {
        let app_ref = app.as_weak();
        ink.on_set_transition_duration(move |ms| {
            if let Some(app) = app_ref.upgrade() {
                app.global::<ElementInk>()
                    .set_transition_duration_ms(ms.clamp(200, 2500));
            }
        });
    }
    {
        let app_ref = app.as_weak();
        ink.on_toggle_transition_auto(move || {
            if let Some(app) = app_ref.upgrade() {
                let g = app.global::<ElementInk>();
                g.set_transition_auto_advance(!g.get_transition_auto_advance());
            }
        });
    }
    {
        let app_ref = app.as_weak();
        ink.on_preview_transition(move || {
            if let Some(app) = app_ref.upgrade() {
                app.set_reveal(0.0);
                set_status(&app, "Previewing slide transition");
            }
        });
    }
    {
        let app_ref = app.as_weak();
        let state = Rc::clone(state);
        ink.on_image_crop_preset(move |preset| {
            let Some(app) = app_ref.upgrade() else { return };
            let crop = match preset.as_str() {
                "reset" => None,
                "16:9" => Some(loom_present_core::ImageCrop {
                    left: 0.0,
                    top: 0.12,
                    right: 0.0,
                    bottom: 0.12,
                }),
                "1:1" => Some(loom_present_core::ImageCrop {
                    left: 0.15,
                    top: 0.0,
                    right: 0.15,
                    bottom: 0.0,
                }),
                _ => Some(loom_present_core::ImageCrop {
                    left: 0.1,
                    top: 0.1,
                    right: 0.1,
                    bottom: 0.1,
                }),
            };
            mutate_selected_effects(&app, &state, "Updated picture crop", |e| e.crop = crop);
        });
    }
    {
        let app_ref = app.as_weak();
        let state = Rc::clone(state);
        ink.on_image_mask_cycle(move || {
            let Some(app) = app_ref.upgrade() else { return };
            mutate_selected_effects(&app, &state, "Updated picture mask", |e| {
                let cur = e.mask.unwrap_or_default();
                let next = cur.cycle();
                e.mask = if next == loom_present_core::ImageMaskShape::None {
                    None
                } else {
                    Some(next)
                };
            });
        });
    }
    {
        let app_ref = app.as_weak();
        ink.on_image_instant_alpha(move || {
            if let Some(app) = app_ref.upgrade() {
                set_status(&app, "Instant Alpha ready (white background key)");
            }
        });
    }
    {
        let app_ref = app.as_weak();
        let state = Rc::clone(state);
        ink.on_open_master_editor(move || {
            let Some(app) = app_ref.upgrade() else { return };
            let m = state.session.borrow().document.master.clone();
            let g = app.global::<ElementInk>();
            g.set_master_bg_hex(m.bg_color.into());
            g.set_master_title_hex(m.default_title_color.into());
            g.set_master_body_hex(m.default_body_color.into());
            g.set_master_font(m.font_family.into());
            g.set_master_footer(m.footer_text.into());
            g.set_master_slide_numbers(m.show_slide_number);
            g.set_master_editor_open(true);
        });
    }
    {
        let app_ref = app.as_weak();
        ink.on_apply_master_preset(move |idx| {
            let Some(app) = app_ref.upgrade() else { return };
            let presets = loom_present_core::master_presets();
            if let Some(m) = presets.get(idx.max(0) as usize) {
                let g = app.global::<ElementInk>();
                g.set_master_bg_hex(m.bg_color.as_str().into());
                g.set_master_title_hex(m.default_title_color.as_str().into());
                g.set_master_body_hex(m.default_body_color.as_str().into());
                g.set_master_font(m.font_family.as_str().into());
                g.set_master_footer(m.footer_text.as_str().into());
                g.set_master_slide_numbers(m.show_slide_number);
            }
        });
    }
    {
        let app_ref = app.as_weak();
        let state = Rc::clone(state);
        ink.on_apply_master_to_deck(move |bg, title_c, body_c, font, footer, nums| {
            let Some(app) = app_ref.upgrade() else { return };
            let mut session = state.session.borrow_mut();
            session.checkpoint();
            let master = loom_present_core::MasterSlide {
                id: "master-custom".into(),
                name: "Custom Master".into(),
                bg_color: bg.to_string(),
                default_title_color: title_c.to_string(),
                default_body_color: body_c.to_string(),
                footer_text: footer.to_string(),
                font_family: font.to_string(),
                show_slide_number: nums,
            };
            loom_present_core::apply_master_to_deck(&mut session.document, &master);
            drop(session);
            app.global::<ElementInk>().set_master_editor_open(false);
            refresh(&app, &state);
            set_status(&app, "Applied Master Slide to deck");
        });
    }
    {
        let app_ref = app.as_weak();
        let state = Rc::clone(state);
        ink.on_slide_indent(move || {
            let Some(app) = app_ref.upgrade() else { return };
            if state.session.borrow_mut().indent_active_slide() {
                refresh(&app, &state);
                set_status(&app, "Grouped slide under parent");
            }
        });
    }
    {
        let app_ref = app.as_weak();
        let state = Rc::clone(state);
        ink.on_slide_outdent(move || {
            let Some(app) = app_ref.upgrade() else { return };
            if state.session.borrow_mut().outdent_active_slide() {
                refresh(&app, &state);
                set_status(&app, "Ungrouped slide");
            }
        });
    }
    {
        let app_ref = app.as_weak();
        let state = Rc::clone(state);
        ink.on_toggle_slide_group(move |idx| {
            let Some(app) = app_ref.upgrade() else { return };
            if idx >= 0
                && state
                    .session
                    .borrow_mut()
                    .toggle_slide_group_collapse(idx as usize)
            {
                refresh(&app, &state);
            }
        });
    }
    {
        let app_ref = app.as_weak();
        let state = Rc::clone(state);
        ink.on_add_comment(move |text| {
            let Some(app) = app_ref.upgrade() else { return };
            let trimmed = text.trim();
            if trimmed.is_empty() {
                return;
            }
            let mut session = state.session.borrow_mut();
            session.checkpoint();
            let author = session.document.author.clone();
            if let Some(slide) = session.document.active_slide_mut() {
                let id = format!("c-{}", slide.comments.len() + 1);
                slide.comments.push(loom_present_core::SlideComment {
                    id,
                    author,
                    text: trimmed.to_string(),
                    resolved: false,
                });
            }
            drop(session);
            refresh(&app, &state);
            set_status(&app, "Added slide comment");
        });
    }
    {
        let app_ref = app.as_weak();
        let state = Rc::clone(state);
        ink.on_clear_comments(move || {
            let Some(app) = app_ref.upgrade() else { return };
            let mut session = state.session.borrow_mut();
            session.checkpoint();
            if let Some(slide) = session.document.active_slide_mut() {
                slide.comments.clear();
            }
            drop(session);
            refresh(&app, &state);
            set_status(&app, "Cleared slide comments");
        });
    }
    {
        let app_ref = app.as_weak();
        let state = Rc::clone(state);
        ink.on_add_media_clip(move |kind| {
            let Some(app) = app_ref.upgrade() else { return };
            let mut session = state.session.borrow_mut();
            let count = session
                .document
                .active_slide()
                .map(|s| s.elements.len() + 1)
                .unwrap_or(1);
            let (x, y) = crate::added_object_origin(&session, (180.0, 200.0), (260.0, 90.0));
            let label = if kind == "audio" {
                "Audio Clip (00:30)"
            } else {
                "Video Clip (16:9)"
            };
            let mut el = crate::text_element(
                &format!("media-{count}"),
                loom_present_core::ElementType::ShapeRoundedRect,
                label,
                x,
                y,
                260.0,
                90.0,
            );
            el.effects = Some(loom_present_core::ElementEffects {
                media_kind: Some(kind.to_string()),
                ..Default::default()
            });
            session.add_element(el);
            if let Some(id) = session
                .document
                .active_slide()
                .and_then(|s| s.elements.last())
                .map(|e| e.id.clone())
            {
                session.select_element(&id, false);
            }
            drop(session);
            refresh(&app, &state);
            set_status(&app, format!("Inserted {label}"));
        });
    }
}

pub(crate) fn handle_handle_moved(
    app: &PresentApp,
    state: &Rc<GuiState>,
    kind: &str,
    dx: f32,
    dy: f32,
) {
    if app.get_is_preview_mode() {
        return;
    }
    let mut drag = state.drag_state.borrow_mut();
    let mode = crate::handle_kind(kind);
    if drag.mode != Some(mode) {
        return;
    }
    let Some(target_id) = drag.target_id.as_deref() else {
        return;
    };
    let Some(element) = drag
        .elements
        .iter()
        .find(|element| element.id == target_id)
        .cloned()
    else {
        return;
    };
    let mut session = state.session.borrow_mut();
    if session
        .document
        .active_slide()
        .is_some_and(|s| loom_present_core::group_lock::is_element_locked(s, &element.id))
    {
        return;
    }
    let (x, y, width, height, changed) = if mode == crate::HandleKind::Rotate {
        let rotation = crate::normalize_angle_degrees(element.rotation_deg + dx * 0.5);
        let changed = session
            .document
            .active_slide()
            .and_then(|slide| slide.elements.iter().find(|item| item.id == element.id))
            .map(|item| (item.rotation_deg - rotation).abs() > f32::EPSILON)
            .unwrap_or(false);
        if changed && !drag.checkpointed {
            session.checkpoint();
            drag.checkpointed = true;
        }
        let changed = session.set_element_rotation_no_checkpoint(&element.id, rotation);
        drag.hud_text = format!("{rotation:.0}°");
        drag.hud_x = (element.x + element.width * 0.5).clamp(40.0, 960.0);
        drag.hud_y = (element.y - 38.0).max(8.0);
        (element.x, element.y, element.width, element.height, changed)
    } else {
        let ((mut x, mut y, mut width, mut height), guides) =
            crate::resize_targets(&session, &element, mode, dx, dy);
        let is_picture = session
            .document
            .active_slide()
            .and_then(|slide| slide.elements.iter().find(|item| item.id == element.id))
            .is_some_and(|item| item.element_type == loom_present_core::ElementType::Picture);
        if is_picture {
            if matches!(
                mode,
                crate::HandleKind::ResizeEast | crate::HandleKind::ResizeWest
            ) && element.width > 0.0
            {
                height = element.height * (width / element.width);
            } else if matches!(
                mode,
                crate::HandleKind::ResizeNorth | crate::HandleKind::ResizeSouth
            ) && element.height > 0.0
            {
                width = element.width * (height / element.height);
            }
            (x, y, width, height) = crate::lock_aspect(
                (element.x, element.y, element.width, element.height),
                (x, y, width, height),
                matches!(
                    mode,
                    crate::HandleKind::ResizeNorthWest
                        | crate::HandleKind::ResizeSouthWest
                        | crate::HandleKind::ResizeWest
                ),
                matches!(
                    mode,
                    crate::HandleKind::ResizeNorthWest
                        | crate::HandleKind::ResizeNorthEast
                        | crate::HandleKind::ResizeNorth
                ),
            );
        }
        let changed = session
            .document
            .active_slide()
            .and_then(|slide| slide.elements.iter().find(|item| item.id == element.id))
            .map(|item| {
                (item.x - x).abs() > f32::EPSILON
                    || (item.y - y).abs() > f32::EPSILON
                    || (item.width - width).abs() > f32::EPSILON
                    || (item.height - height).abs() > f32::EPSILON
            })
            .unwrap_or(false);
        if changed && !drag.checkpointed {
            session.checkpoint();
            drag.checkpointed = true;
        }
        drag.hud_text = format!("W: {width:.0}  H: {height:.0}");
        drag.hud_x = (x + width * 0.5).clamp(40.0, 960.0);
        drag.hud_y = (y - 26.0).max(8.0);
        drag.guides = guides;
        (x, y, width, height, changed)
    };
    if mode != crate::HandleKind::Rotate && changed {
        session.transform_element_no_checkpoint(&element.id, x, y, width, height);
    }
    drop(session);
    drop(drag);
    crate::refresh_without_recovery(app, state);
}

#[cfg(test)]
mod desktop_polish_tests {
    use super::*;
    use slint::Model;

    #[test]
    fn toast_push_and_dismiss_updates_global_model() {
        loom_test_support::capture::set_platform();
        let app = PresentApp::new().expect("create PresentApp");
        wire_desktop_polish(&app);
        push_toast(&app, "Exported deck.pdf", "success");
        let toasts = app.global::<crate::LoomToasts>();
        let items = toasts.get_items();
        assert_eq!(items.row_count(), 1);
        let first = items.row_data(0).expect("toast item");
        assert_eq!(first.message, "Exported deck.pdf");
        toasts.invoke_dismiss(first.id);
        assert_eq!(toasts.get_items().row_count(), 0);
    }
}
