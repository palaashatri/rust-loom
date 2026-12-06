//! Rotated, flipped, dashed, and custom SVG path generation so shapes and
//! selection outlines render identically on both hardware and Slint SoftwareRenderer.

use loom_present_core::{ElementType, SlideElement, StrokeDash};

#[derive(Debug, Clone)]
pub(crate) struct ShapeRenderSpec {
    pub aabb_x: f32,
    pub aabb_y: f32,
    pub aabb_w: f32,
    pub aabb_h: f32,
    pub fill_commands: String,
    pub stroke_commands: String,
    pub selection_commands: String,
    pub uses_path: bool,
}

fn rotate_point(x: f32, y: f32, cx: f32, cy: f32, sin: f32, cos: f32) -> (f32, f32) {
    let dx = x - cx;
    let dy = y - cy;
    (cx + dx * cos - dy * sin, cy + dx * sin + dy * cos)
}

fn poly_to_svg(pts: &[(f32, f32)], ox: f32, oy: f32, close: bool) -> String {
    if pts.is_empty() {
        return String::new();
    }
    let mut out = format!("M {:.2} {:.2}", pts[0].0 - ox, pts[0].1 - oy);
    for &(px, py) in &pts[1..] {
        out.push_str(&format!(" L {:.2} {:.2}", px - ox, py - oy));
    }
    if close {
        out.push_str(" Z");
    }
    out
}

fn dashed_polyline_svg(
    pts: &[(f32, f32)],
    ox: f32,
    oy: f32,
    closed: bool,
    dash_len: f32,
    gap_len: f32,
) -> String {
    if pts.len() < 2 {
        return String::new();
    }
    let mut out = String::new();
    let count = if closed { pts.len() } else { pts.len() - 1 };
    for i in 0..count {
        let a = pts[i];
        let b = pts[(i + 1) % pts.len()];
        let dx = b.0 - a.0;
        let dy = b.1 - a.1;
        let seg_len = (dx * dx + dy * dy).sqrt();
        if seg_len <= 0.1 {
            continue;
        }
        let ux = dx / seg_len;
        let uy = dy / seg_len;
        let mut t = 0.0_f32;
        while t < seg_len {
            let t_end = (t + dash_len).min(seg_len);
            let p0x = a.0 + ux * t - ox;
            let p0y = a.1 + uy * t - oy;
            let p1x = a.0 + ux * t_end - ox;
            let p1y = a.1 + uy * t_end - oy;
            out.push_str(&format!("M {p0x:.2} {p0y:.2} L {p1x:.2} {p1y:.2} "));
            t += dash_len + gap_len;
        }
    }
    out
}

fn local_shape_polygon(
    kind: &ElementType,
    w: f32,
    h: f32,
    corner_radius: f32,
    flip_h: bool,
    flip_v: bool,
) -> Vec<(f32, f32)> {
    let mut pts: Vec<(f32, f32)> = match kind {
        ElementType::ShapeCircle => {
            let steps = 28;
            (0..steps)
                .map(|i| {
                    let a = (i as f32 / steps as f32) * std::f32::consts::TAU;
                    (w * 0.5 + (w * 0.5) * a.cos(), h * 0.5 + (h * 0.5) * a.sin())
                })
                .collect()
        }
        ElementType::ShapeArrowRight => {
            vec![
                (0.0, h * 0.32),
                (w * 0.65, h * 0.32),
                (w * 0.65, h * 0.12),
                (w, h * 0.5),
                (w * 0.65, h * 0.88),
                (w * 0.65, h * 0.68),
                (0.0, h * 0.68),
            ]
        }
        ElementType::ShapeCallout => {
            vec![
                (w * 0.04, h * 0.04),
                (w * 0.96, h * 0.04),
                (w * 0.96, h * 0.74),
                (w * 0.38, h * 0.74),
                (w * 0.20, h * 0.96),
                (w * 0.24, h * 0.74),
                (w * 0.04, h * 0.74),
            ]
        }
        ElementType::ShapeLine => {
            let thickness = (h * 0.14).max(2.0);
            let y0 = (h - thickness) * 0.5;
            vec![
                (0.0, y0),
                (w, y0),
                (w, y0 + thickness),
                (0.0, y0 + thickness),
            ]
        }
        ElementType::ShapeRoundedRect => {
            rounded_rect_poly(w, h, (w.min(h) * 0.22).max(corner_radius))
        }
        _ => {
            if corner_radius > 0.5 {
                rounded_rect_poly(w, h, corner_radius.min(w.min(h) * 0.48))
            } else {
                vec![(0.0, 0.0), (w, 0.0), (w, h), (0.0, h)]
            }
        }
    };
    if flip_h {
        for p in &mut pts {
            p.0 = w - p.0;
        }
    }
    if flip_v {
        for p in &mut pts {
            p.1 = h - p.1;
        }
    }
    pts
}

fn rounded_rect_poly(w: f32, h: f32, r: f32) -> Vec<(f32, f32)> {
    let r = r.min(w * 0.45).min(h * 0.45);
    if r <= 0.5 {
        return vec![(0.0, 0.0), (w, 0.0), (w, h), (0.0, h)];
    }
    let mut pts = Vec::new();
    let segs = 4;
    let corners = [
        (w - r, r, -std::f32::consts::FRAC_PI_2, 0.0),
        (w - r, h - r, 0.0, std::f32::consts::FRAC_PI_2),
        (r, h - r, std::f32::consts::FRAC_PI_2, std::f32::consts::PI),
        (
            r,
            r,
            std::f32::consts::PI,
            3.0 * std::f32::consts::FRAC_PI_2,
        ),
    ];
    for (cx, cy, a0, a1) in corners {
        for s in 0..=segs {
            let a = a0 + (a1 - a0) * (s as f32 / segs as f32);
            pts.push((cx + r * a.cos(), cy + r * a.sin()));
        }
    }
    pts
}

/// Builds a `ShapeRenderSpec` for `element` so rotated/flipped/dashed/boolean shapes
/// render crisply in both `SoftwareRenderer` and GPU backends.
pub(crate) fn render_spec(element: &SlideElement) -> ShapeRenderSpec {
    let eff = element.effects.as_ref();
    let custom_path = eff.and_then(|e| e.custom_path.as_deref());
    let stroke_width = eff.map_or(0.0, |e| e.stroke_width);
    let stroke_dash = eff.map_or(StrokeDash::Solid, |e| e.stroke_dash);
    let corner_radius = eff.map_or(0.0, |e| e.corner_radius);
    let rot_norm = loom_present_core::normalize_angle_degrees(element.rotation_deg);
    let is_rotated = rot_norm > 0.05 && rot_norm < 359.95;
    let is_dashed = stroke_width > 0.0 && stroke_dash != StrokeDash::Solid;
    let uses_path = is_rotated || is_dashed || custom_path.is_some();

    if !uses_path {
        return ShapeRenderSpec {
            aabb_x: element.x,
            aabb_y: element.y,
            aabb_w: element.width.max(1.0),
            aabb_h: element.height.max(1.0),
            fill_commands: String::new(),
            stroke_commands: String::new(),
            selection_commands: String::new(),
            uses_path: false,
        };
    }

    let w = element.width.max(1.0);
    let h = element.height.max(1.0);
    let cx = element.x + w * 0.5;
    let cy = element.y + h * 0.5;
    let rad = rot_norm.to_radians();
    let (sin, cos) = rad.sin_cos();

    let box_corners: Vec<(f32, f32)> = [(0.0, 0.0), (w, 0.0), (w, h), (0.0, h)]
        .into_iter()
        .map(|(lx, ly)| rotate_point(element.x + lx, element.y + ly, cx, cy, sin, cos))
        .collect();

    let shape_pts: Vec<(f32, f32)> = local_shape_polygon(
        &element.element_type,
        w,
        h,
        corner_radius,
        element.flip_h,
        element.flip_v,
    )
    .into_iter()
    .map(|(lx, ly)| rotate_point(element.x + lx, element.y + ly, cx, cy, sin, cos))
    .collect();

    let all_pts = shape_pts.iter().chain(box_corners.iter());
    let min_x = all_pts.clone().map(|p| p.0).fold(f32::INFINITY, f32::min);
    let min_y = all_pts.clone().map(|p| p.1).fold(f32::INFINITY, f32::min);
    let max_x = all_pts
        .clone()
        .map(|p| p.0)
        .fold(f32::NEG_INFINITY, f32::max);
    let max_y = all_pts.map(|p| p.1).fold(f32::NEG_INFINITY, f32::max);

    let aabb_w = (max_x - min_x).max(1.0);
    let aabb_h = (max_y - min_y).max(1.0);

    let fill_commands = if let Some(cp) = custom_path {
        // Custom boolean paths are stored in normalized 0..100 space.
        scale_custom_path(cp, aabb_w, aabb_h)
    } else {
        poly_to_svg(&shape_pts, min_x, min_y, true)
    };

    let stroke_commands = if stroke_width > 0.0 {
        match stroke_dash {
            StrokeDash::Solid => fill_commands.clone(),
            StrokeDash::Dashed => dashed_polyline_svg(&shape_pts, min_x, min_y, true, 10.0, 6.0),
            StrokeDash::Dotted => dashed_polyline_svg(&shape_pts, min_x, min_y, true, 3.0, 5.0),
        }
    } else {
        String::new()
    };

    let selection_commands = poly_to_svg(&box_corners, min_x, min_y, true);

    ShapeRenderSpec {
        aabb_x: min_x,
        aabb_y: min_y,
        aabb_w,
        aabb_h,
        fill_commands,
        stroke_commands,
        selection_commands,
        uses_path: true,
    }
}

fn scale_custom_path(norm_path: &str, w: f32, h: f32) -> String {
    let mut out = String::with_capacity(norm_path.len() + 32);
    let tokens: Vec<&str> = norm_path.split_whitespace().collect();
    let mut i = 0;
    while i < tokens.len() {
        match tokens[i] {
            "M" | "L" if i + 2 < tokens.len() => {
                let x = tokens[i + 1].parse::<f32>().unwrap_or(0.0) * w / 100.0;
                let y = tokens[i + 2].parse::<f32>().unwrap_or(0.0) * h / 100.0;
                out.push_str(&format!("{} {x:.2} {y:.2} ", tokens[i]));
                i += 3;
            }
            other => {
                out.push_str(other);
                out.push(' ');
                i += 1;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotated_rectangle_expands_aabb_and_generates_svg_path() {
        let el = SlideElement {
            id: "r1".into(),
            element_type: ElementType::ShapeRectangle,
            x: 100.0,
            y: 100.0,
            width: 200.0,
            height: 100.0,
            rotation_deg: 30.0,
            ..Default::default()
        };
        let spec = render_spec(&el);
        assert!(spec.uses_path);
        assert!(spec.aabb_w > 200.0);
        assert!(spec.aabb_h > 100.0);
        assert!(spec.fill_commands.starts_with("M "));
        assert!(spec.selection_commands.starts_with("M "));
    }

    #[test]
    fn dashed_stroke_generates_multiple_segments() {
        let mut el = SlideElement {
            id: "r2".into(),
            element_type: ElementType::ShapeRectangle,
            x: 10.0,
            y: 10.0,
            width: 100.0,
            height: 60.0,
            ..Default::default()
        };
        el.effects = Some(loom_present_core::ElementEffects {
            stroke_width: 2.0,
            stroke_dash: StrokeDash::Dashed,
            ..Default::default()
        });
        let spec = render_spec(&el);
        assert!(spec.uses_path);
        assert!(spec.stroke_commands.matches("M ").count() > 4);
    }
}
