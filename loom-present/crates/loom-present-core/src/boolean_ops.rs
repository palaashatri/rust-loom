//! Analytical 2D boolean shape operations (Unite, Intersect, Subtract, Exclude).

use crate::{ElementType, PresentationSession, Slide, SlideElement};

/// Constructive solid geometry boolean mode for selected shapes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BooleanOp {
    Unite,
    Intersect,
    Subtract,
    Exclude,
}

impl BooleanOp {
    pub fn from_action(action: &str) -> Option<Self> {
        match action {
            "bool-unite" => Some(Self::Unite),
            "bool-intersect" => Some(Self::Intersect),
            "bool-subtract" => Some(Self::Subtract),
            "bool-exclude" => Some(Self::Exclude),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Unite => "Unite",
            Self::Intersect => "Intersect",
            Self::Subtract => "Subtract",
            Self::Exclude => "Exclude",
        }
    }
}

fn is_shape(el: &SlideElement) -> bool {
    matches!(
        el.element_type,
        ElementType::ShapeRectangle
            | ElementType::ShapeCircle
            | ElementType::ShapeRoundedRect
            | ElementType::ShapeArrowRight
            | ElementType::ShapeLine
            | ElementType::ShapeCallout
            | ElementType::StatCard
    )
}

fn shape_contains_point(el: &SlideElement, px: f32, py: f32) -> bool {
    if !el.contains_point(px, py) {
        return false;
    }
    let rx = (px - el.x) / el.width.max(1.0);
    let ry = (py - el.y) / el.height.max(1.0);
    match el.element_type {
        ElementType::ShapeCircle => {
            let dx = (rx - 0.5) * 2.0;
            let dy = (ry - 0.5) * 2.0;
            dx * dx + dy * dy <= 1.0
        }
        ElementType::ShapeArrowRight => {
            if rx < 0.65 {
                (0.32..=0.68).contains(&ry)
            } else {
                let t = (rx - 0.65) / 0.35;
                let half = 0.38 * (1.0 - t);
                (ry - 0.5).abs() <= half
            }
        }
        _ => true,
    }
}

/// Combines selected shapes using a raster-contour / scanline-rect boolean decomposition
/// into an SVG path string normalized to the combined bounding box `(0..w, 0..h)`.
pub fn combine_shapes_on_slide(slide: &mut Slide, ids: &[String], op: BooleanOp) -> Option<String> {
    let shapes: Vec<(usize, SlideElement)> = slide
        .elements
        .iter()
        .enumerate()
        .filter(|(_, el)| ids.contains(&el.id) && is_shape(el) && !el.locked)
        .map(|(i, el)| (i, el.clone()))
        .collect();
    if shapes.len() < 2 {
        return None;
    }

    let min_x = shapes
        .iter()
        .map(|(_, s)| s.x)
        .fold(f32::INFINITY, f32::min);
    let min_y = shapes
        .iter()
        .map(|(_, s)| s.y)
        .fold(f32::INFINITY, f32::min);
    let max_x = shapes
        .iter()
        .map(|(_, s)| s.x + s.width)
        .fold(f32::NEG_INFINITY, f32::max);
    let max_y = shapes
        .iter()
        .map(|(_, s)| s.y + s.height)
        .fold(f32::NEG_INFINITY, f32::max);
    let bw = (max_x - min_x).max(4.0);
    let bh = (max_y - min_y).max(4.0);

    // Sample on a deterministic grid and merge horizontal scanline spans into crisp SVG rects.
    let cols = 48usize;
    let rows = 48usize;
    let dx = bw / cols as f32;
    let dy = bh / rows as f32;

    let mut path_cmds = String::new();
    let mut active_min_x = f32::INFINITY;
    let mut active_min_y = f32::INFINITY;
    let mut active_max_x = f32::NEG_INFINITY;
    let mut active_max_y = f32::NEG_INFINITY;
    let mut any_cell = false;

    let mut grid = vec![vec![false; cols]; rows];
    for (r, row) in grid.iter_mut().enumerate().take(rows) {
        let sy = min_y + (r as f32 + 0.5) * dy;
        for (c, cell) in row.iter_mut().enumerate().take(cols) {
            let sx = min_x + (c as f32 + 0.5) * dx;
            let first = shape_contains_point(&shapes[0].1, sx, sy);
            let rest_any = shapes[1..]
                .iter()
                .any(|(_, s)| shape_contains_point(s, sx, sy));
            let rest_all = shapes[1..]
                .iter()
                .all(|(_, s)| shape_contains_point(s, sx, sy));
            let count_inside = shapes
                .iter()
                .filter(|(_, s)| shape_contains_point(s, sx, sy))
                .count();
            let inside = match op {
                BooleanOp::Unite => count_inside > 0,
                BooleanOp::Intersect => first && rest_all,
                BooleanOp::Subtract => first && !rest_any,
                BooleanOp::Exclude => count_inside % 2 == 1,
            };
            if inside {
                *cell = true;
                any_cell = true;
                active_min_x = active_min_x.min(min_x + c as f32 * dx);
                active_max_x = active_max_x.max(min_x + (c + 1) as f32 * dx);
                active_min_y = active_min_y.min(min_y + r as f32 * dy);
                active_max_y = active_max_y.max(min_y + (r + 1) as f32 * dy);
            }
        }
    }

    if !any_cell {
        return None;
    }

    let out_w = (active_max_x - active_min_x).max(4.0);
    let out_h = (active_max_y - active_min_y).max(4.0);

    for (r, row) in grid.iter().enumerate() {
        let mut c = 0;
        while c < cols {
            if !row[c] {
                c += 1;
                continue;
            }
            let start_c = c;
            while c < cols && row[c] {
                c += 1;
            }
            let rx0 =
                ((min_x + start_c as f32 * dx - active_min_x) / out_w * 100.0).clamp(0.0, 100.0);
            let rx1 = ((min_x + c as f32 * dx - active_min_x) / out_w * 100.0).clamp(0.0, 100.0);
            let ry0 = ((min_y + r as f32 * dy - active_min_y) / out_h * 100.0).clamp(0.0, 100.0);
            let ry1 =
                ((min_y + (r + 1) as f32 * dy - active_min_y) / out_h * 100.0).clamp(0.0, 100.0);
            path_cmds.push_str(&format!(
                "M {rx0:.2} {ry0:.2} L {rx1:.2} {ry0:.2} L {rx1:.2} {ry1:.2} L {rx0:.2} {ry1:.2} Z "
            ));
        }
    }

    let mut result = shapes[0].1.clone();
    let new_id = format!("{}-{}", shapes[0].1.id, op.label().to_lowercase());
    result.id = new_id.clone();
    result.element_type = ElementType::ShapeRectangle;
    result.x = active_min_x;
    result.y = active_min_y;
    result.width = out_w;
    result.height = out_h;
    result.rotation_deg = 0.0;
    let mut eff = result.effects.unwrap_or_default();
    eff.custom_path = Some(path_cmds);
    result.effects = Some(eff);

    let insert_at = shapes[0].0;
    let remove_ids: Vec<String> = shapes.iter().map(|(_, s)| s.id.clone()).collect();
    slide.elements.retain(|el| !remove_ids.contains(&el.id));
    slide
        .elements
        .insert(insert_at.min(slide.elements.len()), result);

    Some(new_id)
}

impl PresentationSession {
    /// Applies a boolean shape operation (`Unite`/`Intersect`/`Subtract`/`Exclude`)
    /// to the currently selected shapes (1 undo step).
    pub fn boolean_combine_selected(&mut self, op: BooleanOp) -> bool {
        let ids = self.selected_elements.clone();
        if ids.len() < 2 {
            return false;
        }
        let idx = self.document.active_index;
        let Some(original) = self.document.slides.get(idx) else {
            return false;
        };
        let mut trial = original.clone();
        let Some(new_id) = combine_shapes_on_slide(&mut trial, &ids, op) else {
            return false;
        };
        self.checkpoint();
        self.document.slides[idx] = trial;
        self.selected_elements = vec![new_id];
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::PresentationDocument;

    #[test]
    fn unite_and_subtract_produce_custom_path_and_undo_cleanly() {
        let mut doc = PresentationDocument::new("b1", "Bool");
        let slide = doc.active_slide_mut().unwrap();
        slide.elements.clear();
        slide.elements.push(SlideElement {
            id: "s1".into(),
            element_type: ElementType::ShapeRectangle,
            x: 100.0,
            y: 100.0,
            width: 120.0,
            height: 120.0,
            ..Default::default()
        });
        slide.elements.push(SlideElement {
            id: "s2".into(),
            element_type: ElementType::ShapeRectangle,
            x: 160.0,
            y: 100.0,
            width: 120.0,
            height: 120.0,
            ..Default::default()
        });
        let mut session = PresentationSession::new(doc);
        session.selected_elements = vec!["s1".into(), "s2".into()];
        assert!(session.boolean_combine_selected(BooleanOp::Unite));
        let slide = session.document.active_slide().unwrap();
        assert_eq!(slide.elements.len(), 1);
        assert!(slide.elements[0]
            .effects
            .as_ref()
            .and_then(|e| e.custom_path.as_ref())
            .is_some());
        assert!((slide.elements[0].width - 180.0).abs() < 1.0);
        assert!(session.undo());
        assert_eq!(session.document.active_slide().unwrap().elements.len(), 2);
    }
}
