//! Direct-manipulation drag, resize, rotate, smart snapping, equal-spacing guides,
//! and live cursor geometry HUD state for the slide canvas.

use std::cell::Cell;

use loom_present_core::{
    calculate_smart_snapping, EqualSpacingGuide, PresentationSession, SlideElement, SnapGuide,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum HandleKind {
    #[default]
    Move,
    ResizeNorthWest,
    ResizeNorth,
    ResizeNorthEast,
    ResizeEast,
    ResizeSouthEast,
    ResizeSouth,
    ResizeSouthWest,
    ResizeWest,
    Rotate,
    Marquee,
}

#[derive(Debug, Clone)]
pub(crate) struct DragElement {
    pub id: String,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub rotation_deg: f32,
}

pub(crate) type TransformTarget = (String, f32, f32, f32, f32);

impl DragElement {
    pub fn transformed_bounds(&self) -> (f32, f32, f32, f32) {
        let radians = self.rotation_deg.to_radians();
        let (sin, cos) = radians.sin_cos();
        let cx = self.x + self.width / 2.0;
        let cy = self.y + self.height / 2.0;
        let corners = [
            (self.x - cx, self.y - cy),
            (self.x + self.width - cx, self.y - cy),
            (self.x + self.width - cx, self.y + self.height - cy),
            (self.x - cx, self.y + self.height - cy),
        ];
        let mut min_x = f32::INFINITY;
        let mut min_y = f32::INFINITY;
        let mut max_x = f32::NEG_INFINITY;
        let mut max_y = f32::NEG_INFINITY;
        for (x, y) in corners {
            let rotated_x = cx + x * cos - y * sin;
            let rotated_y = cy + x * sin + y * cos;
            min_x = min_x.min(rotated_x);
            min_y = min_y.min(rotated_y);
            max_x = max_x.max(rotated_x);
            max_y = max_y.max(rotated_y);
        }
        (min_x, min_y, max_x - min_x, max_y - min_y)
    }
}

#[derive(Default, Clone)]
pub(crate) struct DragState {
    pub mode: Option<HandleKind>,
    pub start_mouse_x: f32,
    pub start_mouse_y: f32,
    pub elements: Vec<DragElement>,
    pub target_id: Option<String>,
    pub checkpointed: bool,
    pub before_digest: Option<u64>,
    pub before_selection: Vec<String>,
    pub before_selected_element: usize,
    pub marquee_additive: bool,
    pub guides: Vec<SnapGuide>,
    pub spacing_guides: Vec<EqualSpacingGuide>,
    pub hud_text: String,
    pub hud_x: f32,
    pub hud_y: f32,
    pub marquee_x: f32,
    pub marquee_y: f32,
    pub marquee_width: f32,
    pub marquee_height: f32,
}

impl DragState {
    pub fn begin(&mut self, session: &PresentationSession, selected_element: usize) {
        self.target_id = None;
        self.checkpointed = false;
        self.before_digest = Some(session.document.integrity_digest());
        self.before_selection = session.selected_elements.clone();
        self.before_selected_element = selected_element;
        self.marquee_additive = false;
        self.guides.clear();
        self.spacing_guides.clear();
        self.hud_text.clear();
        self.elements.clear();
    }

    pub fn reset(&mut self) {
        *self = Self::default();
    }
}

pub(crate) fn finish_drag(session: &mut PresentationSession, drag: &mut DragState) {
    if drag.checkpointed && drag.before_digest == Some(session.document.integrity_digest()) {
        let _ = session.cancel_checkpoint();
    }
    drag.reset();
}

pub(crate) fn cancel_drag(
    session: &mut PresentationSession,
    drag: &mut DragState,
    selected_element: &Cell<usize>,
) {
    if drag.checkpointed {
        let _ = session.cancel_checkpoint();
    }
    session.selected_elements = drag.before_selection.clone();
    selected_element.set(drag.before_selected_element);
    drag.reset();
}

pub(crate) fn handle_kind(value: &str) -> HandleKind {
    match value {
        "nw" => HandleKind::ResizeNorthWest,
        "n" => HandleKind::ResizeNorth,
        "ne" => HandleKind::ResizeNorthEast,
        "e" => HandleKind::ResizeEast,
        "se" => HandleKind::ResizeSouthEast,
        "s" => HandleKind::ResizeSouth,
        "sw" => HandleKind::ResizeSouthWest,
        "w" => HandleKind::ResizeWest,
        "rotate" => HandleKind::Rotate,
        _ => HandleKind::Move,
    }
}

pub(crate) fn drag_snapshots(session: &PresentationSession) -> Vec<DragElement> {
    let Some(slide) = session.document.active_slide() else {
        return Vec::new();
    };
    slide
        .elements
        .iter()
        .filter(|element| session.selected_elements.iter().any(|id| id == &element.id))
        .map(|element| DragElement {
            id: element.id.clone(),
            x: element.x,
            y: element.y,
            width: element.width,
            height: element.height,
            rotation_deg: element.rotation_deg,
        })
        .collect()
}

pub(crate) fn reference_bounds(
    session: &PresentationSession,
    selected: &[DragElement],
) -> Vec<(f32, f32, f32, f32)> {
    let Some(slide) = session.document.active_slide() else {
        return Vec::new();
    };
    slide
        .elements
        .iter()
        .filter(|element| !selected.iter().any(|item| item.id == element.id))
        .map(SlideElement::transformed_bounds)
        .collect()
}

pub(crate) fn move_targets(
    session: &PresentationSession,
    drag: &[DragElement],
    dx: f32,
    dy: f32,
) -> (Vec<TransformTarget>, Vec<SnapGuide>, Vec<EqualSpacingGuide>) {
    if drag.is_empty() {
        return (Vec::new(), Vec::new(), Vec::new());
    }
    let mut min_x = f32::INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    for element in drag {
        let (x, y, width, height) = element.transformed_bounds();
        min_x = min_x.min(x + dx);
        min_y = min_y.min(y + dy);
        max_x = max_x.max(x + width + dx);
        max_y = max_y.max(y + height + dy);
    }
    let snap = calculate_smart_snapping(
        (min_x, min_y, max_x - min_x, max_y - min_y),
        &reference_bounds(session, drag),
        8.0,
    );
    let correction_x = snap.snapped_x - min_x;
    let correction_y = snap.snapped_y - min_y;
    (
        drag.iter()
            .map(|element| {
                (
                    element.id.clone(),
                    element.x + dx + correction_x,
                    element.y + dy + correction_y,
                    element.width,
                    element.height,
                )
            })
            .collect(),
        snap.guides,
        snap.spacing_guides,
    )
}

pub(crate) fn resize_target(
    element: &DragElement,
    handle: HandleKind,
    dx: f32,
    dy: f32,
) -> (f32, f32, f32, f32) {
    const MIN_SIZE: f32 = 20.0;
    let min_w = MIN_SIZE.min(element.width.max(1.0));
    let min_h = MIN_SIZE.min(element.height.max(1.0));
    let right = element.x + element.width;
    let bottom = element.y + element.height;
    let mut x = element.x;
    let mut y = element.y;
    let mut width = element.width;
    let mut height = element.height;
    if matches!(
        handle,
        HandleKind::ResizeNorthWest | HandleKind::ResizeSouthWest | HandleKind::ResizeWest
    ) {
        x = (element.x + dx).min(right - min_w);
        width = right - x;
    }
    if matches!(
        handle,
        HandleKind::ResizeNorthEast | HandleKind::ResizeSouthEast | HandleKind::ResizeEast
    ) {
        width = (element.width + dx).max(min_w);
    }
    if matches!(
        handle,
        HandleKind::ResizeNorthWest | HandleKind::ResizeNorthEast | HandleKind::ResizeNorth
    ) {
        y = (element.y + dy).min(bottom - min_h);
        height = bottom - y;
    }
    if matches!(
        handle,
        HandleKind::ResizeSouthWest | HandleKind::ResizeSouthEast | HandleKind::ResizeSouth
    ) {
        height = (element.height + dy).max(min_h);
    }
    (x, y, width.max(min_w), height.max(min_h))
}

pub(crate) fn resize_targets(
    session: &PresentationSession,
    element: &DragElement,
    handle: HandleKind,
    dx: f32,
    dy: f32,
) -> ((f32, f32, f32, f32), Vec<SnapGuide>) {
    let (x, y, width, height) = resize_target(element, handle, dx, dy);
    if matches!(
        handle,
        HandleKind::ResizeNorth
            | HandleKind::ResizeSouth
            | HandleKind::ResizeEast
            | HandleKind::ResizeWest
    ) {
        return ((x, y, width, height), Vec::new());
    }
    let snap = calculate_smart_snapping(
        (x, y, width, height),
        &reference_bounds(session, std::slice::from_ref(element)),
        8.0,
    );
    ((snap.snapped_x, snap.snapped_y, width, height), snap.guides)
}

pub(crate) fn nudge_selected(session: &mut PresentationSession, dx: f32, dy: f32) -> bool {
    let selected = drag_snapshots(session);
    let (targets, _, _) = move_targets(session, &selected, dx, dy);
    let changed = targets.iter().any(|(id, x, y, width, height)| {
        session
            .document
            .active_slide()
            .and_then(|slide| slide.elements.iter().find(|element| element.id == *id))
            .map(|element| {
                (element.x - *x).abs() > f32::EPSILON
                    || (element.y - *y).abs() > f32::EPSILON
                    || (element.width - *width).abs() > f32::EPSILON
                    || (element.height - *height).abs() > f32::EPSILON
            })
            .unwrap_or(false)
    });
    if !changed {
        return false;
    }
    session.checkpoint();
    for (id, x, y, width, height) in targets {
        session.transform_element_no_checkpoint(&id, x, y, width, height);
    }
    true
}
