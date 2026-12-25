//! Build Order list sync, effect/duration/delay editing, and live slide
//! animation playback during `is_preview_mode` and Animate preview.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use loom_present_core::animations::{
    add_animation, animation_progress, remove_animation, AnimationEffect, AnimationEntry,
    AnimationPhase, BuildTrigger,
};
use loom_present_core::{PresentationSession, Slide};
use slint::{ComponentHandle, Model, ModelRc, SharedString, Timer, TimerMode, VecModel};

use crate::{refresh, set_status, BuildOrderEntry, ElementInk, GuiState, ObjectParts, PresentApp};

pub(crate) fn effect_from_index(idx: i32) -> AnimationEffect {
    match idx {
        0 => AnimationEffect::Appear,
        1 => AnimationEffect::FadeIn,
        2 => AnimationEffect::FlyFromLeft,
        3 => AnimationEffect::FlyFromRight,
        4 => AnimationEffect::ZoomIn,
        5 => AnimationEffect::FadeOut,
        6 => AnimationEffect::FlyToLeft,
        7 => AnimationEffect::FlyToRight,
        8 => AnimationEffect::ZoomOut,
        _ => AnimationEffect::Pulse,
    }
}

pub(crate) fn effect_label(eff: AnimationEffect) -> &'static str {
    match eff {
        AnimationEffect::Appear => "Appear",
        AnimationEffect::FadeIn => "Fade In",
        AnimationEffect::FlyFromLeft => "Fly In Left",
        AnimationEffect::FlyFromRight => "Fly In Right",
        AnimationEffect::ZoomIn => "Zoom In",
        AnimationEffect::FadeOut => "Fade Out",
        AnimationEffect::FlyToLeft => "Fly Out Left",
        AnimationEffect::FlyToRight => "Fly Out Right",
        AnimationEffect::ZoomOut => "Zoom Out",
        AnimationEffect::Pulse => "Pulse",
    }
}

pub(crate) fn trigger_label(t: BuildTrigger) -> &'static str {
    match t {
        BuildTrigger::OnClick => "On Click",
        BuildTrigger::WithPrevious => "With Prev",
        BuildTrigger::AfterPrevious => "After Prev",
    }
}

pub(crate) fn phase_label(p: AnimationPhase) -> &'static str {
    match p {
        AnimationPhase::BuildIn => "Build In",
        AnimationPhase::Action => "Action",
        AnimationPhase::BuildOut => "Build Out",
    }
}

pub(crate) fn sync_build_order(app: &PresentApp, session: &PresentationSession) {
    let ink = app.global::<ElementInk>();
    let Some(slide) = session.document.active_slide() else {
        ink.set_build_order_items(ModelRc::new(VecModel::default()));
        return;
    };
    let items: Vec<BuildOrderEntry> = slide
        .animations
        .iter()
        .enumerate()
        .map(|(i, entry)| {
            let target_name = slide
                .elements
                .iter()
                .find(|e| e.id == entry.element_id)
                .map(|e| {
                    let s = e.content.trim();
                    if s.is_empty() {
                        crate::element_type_name(&e.element_type).to_string()
                    } else {
                        s.chars().take(18).collect::<String>()
                    }
                })
                .unwrap_or_else(|| entry.element_id.clone());
            BuildOrderEntry {
                index: i as i32,
                target: SharedString::from(target_name),
                effect: SharedString::from(effect_label(entry.effect)),
                phase: SharedString::from(phase_label(entry.phase)),
                trigger: SharedString::from(trigger_label(entry.trigger)),
                duration_ms: entry.duration_ms as i32,
                delay_ms: entry.delay_ms as i32,
            }
        })
        .collect();
    ink.set_build_order_items(ModelRc::new(VecModel::from(items)));
}

#[derive(Default)]
struct BuildPlayback {
    active: bool,
    slide_id: String,
    /// Number of OnClick groups revealed so far (`0` = before first click).
    click_stage: usize,
    stage_started: Option<Instant>,
    entries: Vec<AnimationEntry>,
}

thread_local! {
    static PLAYBACK: RefCell<BuildPlayback> = RefCell::new(BuildPlayback::default());
    static BUILD_TIMER: Timer = Timer::default();
}

/// Computes `(opacity_mul, dx_units, dy_units)` for each element at the current playback instant.
fn compute_element_offsets(
    slide: &Slide,
    pb: &BuildPlayback,
    now: Instant,
) -> Vec<(f32, f32, f32)> {
    let mut out = vec![(1.0_f32, 0.0_f32, 0.0_f32); slide.elements.len()];
    if !pb.active || pb.entries.is_empty() {
        return out;
    }

    // Group entries into OnClick stages.
    let mut stages: Vec<Vec<&AnimationEntry>> = Vec::new();
    for entry in &pb.entries {
        if stages.is_empty() || entry.trigger == BuildTrigger::OnClick {
            stages.push(vec![entry]);
        } else if let Some(last) = stages.last_mut() {
            last.push(entry);
        }
    }

    // Determine visibility before current stage and progress within active stage.
    let elapsed_ms = pb
        .stage_started
        .map_or(0, |t| now.saturating_duration_since(t).as_millis() as u32);

    for (idx, elem) in slide.elements.iter().enumerate() {
        // Default: any element with a BuildIn starts hidden until its BuildIn stage plays.
        let has_build_in = pb
            .entries
            .iter()
            .any(|e| e.element_id == elem.id && e.phase == AnimationPhase::BuildIn);
        if has_build_in {
            out[idx].0 = 0.0;
        }
    }

    for (s_idx, group) in stages.iter().enumerate() {
        if s_idx > pb.click_stage {
            break;
        }
        let mut after_offset = 0u32;
        for entry in group {
            let p = if s_idx < pb.click_stage {
                1.0_f32
            } else {
                let start_ms = if entry.trigger == BuildTrigger::AfterPrevious {
                    after_offset
                } else {
                    0
                };
                let adj = elapsed_ms.saturating_sub(start_ms);
                animation_progress(entry, adj) as f32
            };
            after_offset = after_offset
                .saturating_add(entry.delay_ms)
                .saturating_add(entry.duration_ms);

            if let Some(el_idx) = slide.elements.iter().position(|e| e.id == entry.element_id) {
                match entry.effect {
                    AnimationEffect::Appear => {
                        out[el_idx].0 = if p > 0.01 { 1.0 } else { 0.0 };
                    }
                    AnimationEffect::FadeIn => {
                        out[el_idx].0 = p;
                    }
                    AnimationEffect::FlyFromLeft => {
                        out[el_idx].0 = p.min(1.0);
                        out[el_idx].1 = -160.0 * (1.0 - p);
                    }
                    AnimationEffect::FlyFromRight => {
                        out[el_idx].0 = p.min(1.0);
                        out[el_idx].1 = 160.0 * (1.0 - p);
                    }
                    AnimationEffect::ZoomIn => {
                        out[el_idx].0 = p;
                        out[el_idx].2 = -18.0 * (1.0 - p);
                    }
                    AnimationEffect::FadeOut => {
                        out[el_idx].0 = 1.0 - p;
                    }
                    AnimationEffect::FlyToLeft => {
                        out[el_idx].0 = 1.0 - p;
                        out[el_idx].1 = -160.0 * p;
                    }
                    AnimationEffect::FlyToRight => {
                        out[el_idx].0 = 1.0 - p;
                        out[el_idx].1 = 160.0 * p;
                    }
                    AnimationEffect::ZoomOut => {
                        out[el_idx].0 = 1.0 - p;
                    }
                    AnimationEffect::Pulse => {
                        let pulse = (p * std::f32::consts::PI).sin();
                        out[el_idx].0 = 1.0;
                        out[el_idx].2 = -10.0 * pulse;
                    }
                }
            }
        }
    }
    out
}

/// The slide's builds in order, grouped into the click stages the show plays.
fn playback_at(slide: &Slide, stage: usize, started: Instant) -> BuildPlayback {
    let mut entries = slide.animations.clone();
    loom_present_core::animations::sort_animation_builds(&mut entries);
    BuildPlayback {
        active: true,
        slide_id: slide.id.clone(),
        click_stage: stage,
        stage_started: Some(started),
        entries,
    }
}

/// How long each click stage of the slide's builds takes; empty without builds.
pub(crate) fn stage_lengths_ms(slide: &Slide) -> Vec<u32> {
    let mut stages: Vec<(u32, u32)> = Vec::new(); // (after-previous offset, length)
    for entry in &playback_at(slide, 0, Instant::now()).entries {
        if stages.is_empty() || entry.trigger == BuildTrigger::OnClick {
            stages.push((0, 0));
        }
        if let Some((offset, length)) = stages.last_mut() {
            let start = if entry.trigger == BuildTrigger::AfterPrevious {
                *offset
            } else {
                0
            };
            let own = entry.delay_ms.saturating_add(entry.duration_ms);
            *length = (*length).max(start.saturating_add(own));
            *offset = offset.saturating_add(own);
        }
    }
    stages.into_iter().map(|(_, length)| length).collect()
}

/// `(opacity, dx, dy)` of each element `ms` into click stage `stage`.
pub(crate) fn offsets_at(slide: &Slide, stage: usize, ms: u32) -> Vec<(f32, f32, f32)> {
    let started = Instant::now();
    let playback = playback_at(slide, stage, started);
    compute_element_offsets(
        slide,
        &playback,
        started + Duration::from_millis(u64::from(ms)),
    )
}

fn apply_playback_frame(app: &PresentApp, state: &Rc<GuiState>) {
    let session = state.session.borrow();
    let Some(slide) = session.document.active_slide() else {
        return;
    };
    let offsets = PLAYBACK.with(|pb| compute_element_offsets(slide, &pb.borrow(), Instant::now()));
    let parts = app.global::<ObjectParts>();
    let meta_model = parts.get_element_meta();
    let count = meta_model.row_count().min(offsets.len());
    let mut updated = Vec::with_capacity(meta_model.row_count());
    for i in 0..meta_model.row_count() {
        if let Some(mut item) = meta_model.row_data(i) {
            if let Some(&(op, dx, dy)) = (i < count).then(|| offsets.get(i)).flatten() {
                item.anim_opacity = op;
                item.anim_dx = dx;
                item.anim_dy = dy;
            } else {
                item.anim_opacity = 1.0;
                item.anim_dx = 0.0;
                item.anim_dy = 0.0;
            }
            updated.push(item);
        }
    }
    parts.set_element_meta(ModelRc::new(VecModel::from(updated)));
}

pub(crate) fn start_slide_builds(app: &PresentApp, state: &Rc<GuiState>, preview_all: bool) {
    let session = state.session.borrow();
    let Some(slide) = session.document.active_slide() else {
        stop_builds(app, state);
        return;
    };
    if slide.animations.is_empty() {
        drop(session);
        stop_builds(app, state);
        return;
    }
    let mut entries = slide.animations.clone();
    loom_present_core::animations::sort_animation_builds(&mut entries);
    let slide_id = slide.id.clone();
    drop(session);

    PLAYBACK.with(|pb| {
        let mut pb = pb.borrow_mut();
        pb.active = true;
        pb.slide_id = slide_id;
        let _ = preview_all;
        pb.click_stage = 0;
        pb.stage_started = Some(Instant::now());
        pb.entries = entries;
    });
    apply_playback_frame(app, state);

    let weak = app.as_weak();
    let state_clone = Rc::clone(state);
    BUILD_TIMER.with(|timer| {
        timer.start(TimerMode::Repeated, Duration::from_millis(16), move || {
            let Some(app) = weak.upgrade() else {
                BUILD_TIMER.with(|t| t.stop());
                return;
            };
            apply_playback_frame(&app, &state_clone);
        });
    });
}

/// Advances to the next OnClick build stage on the active slide if one remains.
/// Returns `true` if a build was triggered (consuming the Next action instead of changing slide).
pub(crate) fn advance_click_build(app: &PresentApp, state: &Rc<GuiState>) -> bool {
    let session = state.session.borrow();
    let Some(slide) = session.document.active_slide() else {
        return false;
    };
    if slide.animations.is_empty() {
        return false;
    }
    let stage_count = {
        let mut count = 0usize;
        for e in &slide.animations {
            if count == 0 || e.trigger == BuildTrigger::OnClick {
                count += 1;
            }
        }
        count
    };
    let slide_id = slide.id.clone();
    drop(session);

    let advanced = PLAYBACK.with(|pb| {
        let mut pb = pb.borrow_mut();
        if !pb.active || pb.slide_id != slide_id {
            return false;
        }
        if pb.click_stage + 1 < stage_count {
            pb.click_stage += 1;
            pb.stage_started = Some(Instant::now());
            true
        } else {
            false
        }
    });
    if advanced {
        apply_playback_frame(app, state);
    }
    advanced
}

pub(crate) fn stop_builds(app: &PresentApp, state: &Rc<GuiState>) {
    BUILD_TIMER.with(|t| t.stop());
    PLAYBACK.with(|pb| *pb.borrow_mut() = BuildPlayback::default());
    apply_playback_frame(app, state);
}

pub(crate) fn wire_build_order(app: &PresentApp, state: &Rc<GuiState>) {
    let ink = app.global::<ElementInk>();

    {
        let app_ref = app.as_weak();
        ink.on_cycle_build_effect(move || {
            if let Some(app) = app_ref.upgrade() {
                let g = app.global::<ElementInk>();
                g.set_build_effect((g.get_build_effect() + 1) % 10);
            }
        });
    }
    {
        let app_ref = app.as_weak();
        let state = Rc::clone(state);
        ink.on_add_build_full(
            move |phase_idx, trigger_idx, effect_idx, dur_ms, delay_ms| {
                let Some(app) = app_ref.upgrade() else { return };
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
                let effect = effect_from_index(effect_idx);
                let duration = dur_ms.clamp(100, 3000) as u32;
                let delay = delay_ms.clamp(0, 3000) as u32;
                let mut changed = false;
                if let Some(slide) = session.document.active_slide_mut() {
                    add_animation(slide, el_id, effect, phase, trigger, duration);
                    if let Some(last) = slide.animations.last_mut() {
                        last.delay_ms = delay;
                    }
                    changed = true;
                }
                if changed {
                    drop(session);
                    refresh(&app, &state);
                    set_status(&app, format!("Added {} build", effect_label(effect)));
                } else {
                    session.cancel_checkpoint();
                }
            },
        );
    }
    {
        let app_ref = app.as_weak();
        let state = Rc::clone(state);
        ink.on_remove_build_at(move |idx| {
            let Some(app) = app_ref.upgrade() else { return };
            if idx < 0 {
                return;
            }
            let mut session = state.session.borrow_mut();
            session.checkpoint();
            let removed = session
                .document
                .active_slide_mut()
                .and_then(|s| remove_animation(s, idx as usize))
                .is_some();
            if removed {
                drop(session);
                refresh(&app, &state);
                set_status(&app, "Removed build step");
            } else {
                session.cancel_checkpoint();
            }
        });
    }
    {
        let app_ref = app.as_weak();
        let state = Rc::clone(state);
        ink.on_move_build_item(move |idx, delta| {
            let Some(app) = app_ref.upgrade() else { return };
            if idx < 0 {
                return;
            }
            let mut session = state.session.borrow_mut();
            session.checkpoint();
            let mut moved = false;
            if let Some(slide) = session.document.active_slide_mut() {
                let from = idx as usize;
                let to = from as isize + delta as isize;
                if to >= 0
                    && (to as usize) < slide.animations.len()
                    && from < slide.animations.len()
                {
                    slide.animations.swap(from, to as usize);
                    for (i, a) in slide.animations.iter_mut().enumerate() {
                        a.build_order = i;
                    }
                    moved = true;
                }
            }
            if moved {
                drop(session);
                refresh(&app, &state);
            } else {
                session.cancel_checkpoint();
            }
        });
    }
    {
        let app_ref = app.as_weak();
        let state = Rc::clone(state);
        ink.on_preview_builds(move || {
            if let Some(app) = app_ref.upgrade() {
                start_slide_builds(&app, &state, true);
                set_status(&app, "Previewing slide builds");
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use loom_present_core::{ElementType, PresentationDocument, SlideElement};

    #[test]
    fn fade_in_build_starts_transparent_and_reaches_opaque() {
        let mut doc = PresentationDocument::new("a1", "Anim");
        let slide = doc.active_slide_mut().unwrap();
        slide.elements.push(SlideElement {
            id: "e1".into(),
            element_type: ElementType::ShapeRectangle,
            x: 100.0,
            y: 100.0,
            width: 200.0,
            height: 100.0,
            ..Default::default()
        });
        let e1_idx = slide.elements.len() - 1;
        add_animation(
            slide,
            "e1",
            AnimationEffect::FadeIn,
            AnimationPhase::BuildIn,
            BuildTrigger::OnClick,
            400,
        );
        let now = Instant::now();
        let pb = BuildPlayback {
            active: true,
            slide_id: slide.id.clone(),
            click_stage: 0,
            stage_started: Some(now),
            entries: slide.animations.clone(),
        };
        let at_start = compute_element_offsets(slide, &pb, now);
        assert!(at_start[e1_idx].0 < 0.05);
        let at_end = compute_element_offsets(slide, &pb, now + Duration::from_millis(450));
        assert!((at_end[e1_idx].0 - 1.0).abs() < 0.01);
    }
}
