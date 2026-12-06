//! Smart alignment and equal-spacing guides for slide object manipulation.

/// Alignment guide line generated when objects snap to common edges or centers.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SnapGuide {
    pub position: f32,
    pub is_vertical: bool,
}

/// Equal-spacing guide showing uniform gaps between three or more elements.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EqualSpacingGuide {
    pub x1: f32,
    pub y1: f32,
    pub x2: f32,
    pub y2: f32,
    pub gap: f32,
    pub is_horizontal: bool,
}

/// Result of smart snapping computation containing adjusted coordinates and active guide lines.
#[derive(Debug, Clone, PartialEq)]
pub struct SnapResult {
    pub snapped_x: f32,
    pub snapped_y: f32,
    pub guides: Vec<SnapGuide>,
    pub spacing_guides: Vec<EqualSpacingGuide>,
}

/// Computes intelligent object alignment and equal-spacing snapping against neighboring elements.
pub fn calculate_smart_snapping(
    moving_bounds: (f32, f32, f32, f32),
    reference_bounds: &[(f32, f32, f32, f32)],
    threshold_px: f32,
) -> SnapResult {
    let (mx, my, mw, mh) = moving_bounds;
    let mut snapped_x = mx;
    let mut snapped_y = my;
    let mut guides = Vec::new();
    let mut spacing_guides = Vec::new();

    let m_left = mx;
    let m_center_x = mx + mw / 2.0;
    let m_right = mx + mw;

    let m_top = my;
    let m_center_y = my + mh / 2.0;
    let m_bottom = my + mh;

    let mut x_snapped = false;
    let mut y_snapped = false;

    for &(rx, ry, rw, rh) in reference_bounds {
        let r_left = rx;
        let r_center_x = rx + rw / 2.0;
        let r_right = rx + rw;

        let r_top = ry;
        let r_center_y = ry + rh / 2.0;
        let r_bottom = ry + rh;

        // X snapping (left-to-left, center-to-center, right-to-right)
        if !x_snapped {
            if (m_left - r_left).abs() <= threshold_px {
                snapped_x = r_left;
                guides.push(SnapGuide {
                    position: r_left,
                    is_vertical: true,
                });
                x_snapped = true;
            } else if (m_center_x - r_center_x).abs() <= threshold_px {
                snapped_x = r_center_x - mw / 2.0;
                guides.push(SnapGuide {
                    position: r_center_x,
                    is_vertical: true,
                });
                x_snapped = true;
            } else if (m_right - r_right).abs() <= threshold_px {
                snapped_x = r_right - mw;
                guides.push(SnapGuide {
                    position: r_right,
                    is_vertical: true,
                });
                x_snapped = true;
            }
        }

        // Y snapping (top-to-top, center-to-center, bottom-to-bottom)
        if !y_snapped {
            if (m_top - r_top).abs() <= threshold_px {
                snapped_y = r_top;
                guides.push(SnapGuide {
                    position: r_top,
                    is_vertical: false,
                });
                y_snapped = true;
            } else if (m_center_y - r_center_y).abs() <= threshold_px {
                snapped_y = r_center_y - mh / 2.0;
                guides.push(SnapGuide {
                    position: r_center_y,
                    is_vertical: false,
                });
                y_snapped = true;
            } else if (m_bottom - r_bottom).abs() <= threshold_px {
                snapped_y = r_bottom - mh;
                guides.push(SnapGuide {
                    position: r_bottom,
                    is_vertical: false,
                });
                y_snapped = true;
            }
        }
    }

    // Equal-spacing horizontal snap when two references exist and X isn't already edge/center snapped
    if !x_snapped && reference_bounds.len() >= 2 {
        let mut h_refs: Vec<(f32, f32, f32, f32)> = reference_bounds
            .iter()
            .copied()
            .filter(|&(_, ry, _, rh)| ranges_overlap(my, my + mh, ry, ry + rh))
            .collect();
        h_refs.sort_by(|a, b| a.0.total_cmp(&b.0));
        if let Some((sx, eq_guides)) =
            snap_equal_spacing_x(mx, mw, my + mh / 2.0, &h_refs, threshold_px)
        {
            snapped_x = sx;
            spacing_guides.extend(eq_guides);
        }
    }

    // Equal-spacing vertical snap
    if !y_snapped && reference_bounds.len() >= 2 {
        let mut v_refs: Vec<(f32, f32, f32, f32)> = reference_bounds
            .iter()
            .copied()
            .filter(|&(rx, _, rw, _)| ranges_overlap(mx, mx + mw, rx, rx + rw))
            .collect();
        v_refs.sort_by(|a, b| a.1.total_cmp(&b.1));
        if let Some((sy, eq_guides)) =
            snap_equal_spacing_y(my, mh, mx + mw / 2.0, &v_refs, threshold_px)
        {
            snapped_y = sy;
            spacing_guides.extend(eq_guides);
        }
    }

    SnapResult {
        snapped_x,
        snapped_y,
        guides,
        spacing_guides,
    }
}

fn ranges_overlap(a0: f32, a1: f32, b0: f32, b1: f32) -> bool {
    a0.max(b0) < a1.min(b1)
}

fn snap_equal_spacing_x(
    mx: f32,
    mw: f32,
    mid_y: f32,
    refs: &[(f32, f32, f32, f32)],
    threshold: f32,
) -> Option<(f32, Vec<EqualSpacingGuide>)> {
    for pair in refs.windows(2) {
        let a = pair[0];
        let b = pair[1];
        let ref_gap = b.0 - (a.0 + a.2);
        if ref_gap < 2.0 {
            continue;
        }
        // Moving element to the right of B
        let target_right = b.0 + b.2 + ref_gap;
        if (mx - target_right).abs() <= threshold {
            return Some((
                target_right,
                vec![
                    EqualSpacingGuide {
                        x1: a.0 + a.2,
                        y1: mid_y,
                        x2: b.0,
                        y2: mid_y,
                        gap: ref_gap,
                        is_horizontal: true,
                    },
                    EqualSpacingGuide {
                        x1: b.0 + b.2,
                        y1: mid_y,
                        x2: target_right,
                        y2: mid_y,
                        gap: ref_gap,
                        is_horizontal: true,
                    },
                ],
            ));
        }
        // Moving element to the left of A
        let target_left = a.0 - ref_gap - mw;
        if (mx - target_left).abs() <= threshold {
            return Some((
                target_left,
                vec![
                    EqualSpacingGuide {
                        x1: target_left + mw,
                        y1: mid_y,
                        x2: a.0,
                        y2: mid_y,
                        gap: ref_gap,
                        is_horizontal: true,
                    },
                    EqualSpacingGuide {
                        x1: a.0 + a.2,
                        y1: mid_y,
                        x2: b.0,
                        y2: mid_y,
                        gap: ref_gap,
                        is_horizontal: true,
                    },
                ],
            ));
        }
        // Moving element centered between A and B
        let total_span = b.0 - (a.0 + a.2) - mw;
        if total_span >= 4.0 {
            let eq_gap = total_span * 0.5;
            let target_mid = a.0 + a.2 + eq_gap;
            if (mx - target_mid).abs() <= threshold {
                return Some((
                    target_mid,
                    vec![
                        EqualSpacingGuide {
                            x1: a.0 + a.2,
                            y1: mid_y,
                            x2: target_mid,
                            y2: mid_y,
                            gap: eq_gap,
                            is_horizontal: true,
                        },
                        EqualSpacingGuide {
                            x1: target_mid + mw,
                            y1: mid_y,
                            x2: b.0,
                            y2: mid_y,
                            gap: eq_gap,
                            is_horizontal: true,
                        },
                    ],
                ));
            }
        }
    }
    None
}

fn snap_equal_spacing_y(
    my: f32,
    mh: f32,
    mid_x: f32,
    refs: &[(f32, f32, f32, f32)],
    threshold: f32,
) -> Option<(f32, Vec<EqualSpacingGuide>)> {
    for pair in refs.windows(2) {
        let a = pair[0];
        let b = pair[1];
        let ref_gap = b.1 - (a.1 + a.3);
        if ref_gap < 2.0 {
            continue;
        }
        let target_below = b.1 + b.3 + ref_gap;
        if (my - target_below).abs() <= threshold {
            return Some((
                target_below,
                vec![
                    EqualSpacingGuide {
                        x1: mid_x,
                        y1: a.1 + a.3,
                        x2: mid_x,
                        y2: b.1,
                        gap: ref_gap,
                        is_horizontal: false,
                    },
                    EqualSpacingGuide {
                        x1: mid_x,
                        y1: b.1 + b.3,
                        x2: mid_x,
                        y2: target_below,
                        gap: ref_gap,
                        is_horizontal: false,
                    },
                ],
            ));
        }
        let target_above = a.1 - ref_gap - mh;
        if (my - target_above).abs() <= threshold {
            return Some((
                target_above,
                vec![
                    EqualSpacingGuide {
                        x1: mid_x,
                        y1: target_above + mh,
                        x2: mid_x,
                        y2: a.1,
                        gap: ref_gap,
                        is_horizontal: false,
                    },
                    EqualSpacingGuide {
                        x1: mid_x,
                        y1: a.1 + a.3,
                        x2: mid_x,
                        y2: b.1,
                        gap: ref_gap,
                        is_horizontal: false,
                    },
                ],
            ));
        }
        let total_span = b.1 - (a.1 + a.3) - mh;
        if total_span >= 4.0 {
            let eq_gap = total_span * 0.5;
            let target_mid = a.1 + a.3 + eq_gap;
            if (my - target_mid).abs() <= threshold {
                return Some((
                    target_mid,
                    vec![
                        EqualSpacingGuide {
                            x1: mid_x,
                            y1: a.1 + a.3,
                            x2: mid_x,
                            y2: target_mid,
                            gap: eq_gap,
                            is_horizontal: false,
                        },
                        EqualSpacingGuide {
                            x1: mid_x,
                            y1: target_mid + mh,
                            x2: mid_x,
                            y2: b.1,
                            gap: eq_gap,
                            is_horizontal: false,
                        },
                    ],
                ));
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn equal_spacing_snaps_third_box_to_match_gap() {
        // Two boxes at x=100..200 and x=240..340 (gap = 40)
        // Third box moving near x=383 (gap ~43 -> snaps to 380 for gap 40)
        let refs = [(100.0, 100.0, 100.0, 80.0), (240.0, 100.0, 100.0, 80.0)];
        let res = calculate_smart_snapping((383.0, 110.0, 100.0, 80.0), &refs, 8.0);
        assert!((res.snapped_x - 380.0).abs() < 0.01);
        assert_eq!(res.spacing_guides.len(), 2);
        assert!((res.spacing_guides[0].gap - 40.0).abs() < 0.01);
    }
}
