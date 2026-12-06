//! Presenter rehearsal session, annotations, and customizable presenter display configuration.

use serde::{Deserialize, Serialize};

/// Per-slide rehearsal duration record.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SlideTimingRecord {
    pub slide_index: usize,
    pub duration_seconds: f64,
}

/// Summary report of a presentation rehearsal session.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RehearsalReport {
    pub total_duration_seconds: f64,
    pub slide_timings: Vec<SlideTimingRecord>,
}

impl RehearsalReport {
    /// Computes the average speaking time per slide in seconds.
    pub fn average_seconds_per_slide(&self) -> f64 {
        if self.slide_timings.is_empty() {
            0.0
        } else {
            self.total_duration_seconds / self.slide_timings.len() as f64
        }
    }

    /// Finds the slide index with the longest presentation duration.
    pub fn longest_slide(&self) -> Option<(usize, f64)> {
        self.slide_timings
            .iter()
            .max_by(|a, b| {
                a.duration_seconds
                    .partial_cmp(&b.duration_seconds)
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .map(|rec| (rec.slide_index, rec.duration_seconds))
    }
}

/// Live presenter drawing annotation tools.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum AnnotationDrawingTool {
    #[default]
    Pen,
    Highlighter,
    LaserPointer,
    Eraser,
}

/// A freehand vector stroke drawn on a presentation slide during a live session.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AnnotationStroke {
    pub tool: AnnotationDrawingTool,
    pub color: String,
    pub width: f32,
    pub points: Vec<(f32, f32)>,
}

/// Collection of annotations drawn over a single slide.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct SlideAnnotationOverlay {
    pub slide_index: usize,
    pub strokes: Vec<AnnotationStroke>,
}

impl SlideAnnotationOverlay {
    pub fn new(slide_index: usize) -> Self {
        Self {
            slide_index,
            strokes: Vec::new(),
        }
    }

    pub fn add_stroke(&mut self, stroke: AnnotationStroke) {
        self.strokes.push(stroke);
    }

    pub fn clear(&mut self) {
        self.strokes.clear();
    }

    pub fn total_points(&self) -> usize {
        self.strokes.iter().map(|s| s.points.len()).sum()
    }
}

/// Customizable layout options for Presenter View (Keynote Customize Presenter Display).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PresenterDisplayConfig {
    pub show_clock: bool,
    pub show_timer: bool,
    pub show_current_slide: bool,
    pub show_next_slide: bool,
    pub show_notes: bool,
    pub swap_displays: bool,
}

impl Default for PresenterDisplayConfig {
    fn default() -> Self {
        Self {
            show_clock: true,
            show_timer: true,
            show_current_slide: true,
            show_next_slide: true,
            show_notes: true,
            swap_displays: false,
        }
    }
}

/// Live presentation session state tracking slide progression, timers, display modes, and drawing annotations.
#[derive(Debug, Clone, PartialEq)]
pub struct PresenterSession {
    pub current_slide_index: usize,
    pub total_slides: usize,
    pub elapsed_seconds: f64,
    pub current_slide_seconds: f64,
    pub is_paused: bool,
    pub is_blanked: bool,
    pub recorded_timings: Vec<SlideTimingRecord>,
    pub annotations: std::collections::BTreeMap<usize, SlideAnnotationOverlay>,
}

impl PresenterSession {
    pub fn new(total_slides: usize) -> Self {
        Self {
            current_slide_index: 0,
            total_slides: total_slides.max(1),
            elapsed_seconds: 0.0,
            current_slide_seconds: 0.0,
            is_paused: false,
            is_blanked: false,
            recorded_timings: Vec::new(),
            annotations: std::collections::BTreeMap::new(),
        }
    }

    /// Adds an annotation stroke to the current slide.
    pub fn add_annotation_stroke(&mut self, stroke: AnnotationStroke) {
        let entry = self
            .annotations
            .entry(self.current_slide_index)
            .or_insert_with(|| SlideAnnotationOverlay::new(self.current_slide_index));
        entry.add_stroke(stroke);
    }

    /// Clears annotations on the specified slide index.
    pub fn clear_annotations(&mut self, slide_index: usize) {
        if let Some(overlay) = self.annotations.get_mut(&slide_index) {
            overlay.clear();
        }
    }

    /// Records time on current slide and advances to the next slide if not on the last slide.
    pub fn advance_slide(&mut self) -> bool {
        if self.current_slide_index + 1 < self.total_slides {
            self.recorded_timings.push(SlideTimingRecord {
                slide_index: self.current_slide_index,
                duration_seconds: self.current_slide_seconds,
            });
            self.current_slide_index += 1;
            self.current_slide_seconds = 0.0;
            true
        } else {
            false
        }
    }

    /// Returns to the previous slide if not on the first slide.
    pub fn previous_slide(&mut self) -> bool {
        if self.current_slide_index > 0 {
            self.current_slide_index -= 1;
            self.current_slide_seconds = 0.0;
            true
        } else {
            false
        }
    }

    /// Toggles the elapsed presentation timer pause state.
    pub fn toggle_pause(&mut self) {
        self.is_paused = !self.is_paused;
    }

    /// Toggles screen blanking (e.g. audience focus on speaker).
    pub fn toggle_blank(&mut self) {
        self.is_blanked = !self.is_blanked;
    }

    /// Advances the presentation timer.
    pub fn tick(&mut self, delta_seconds: f64) {
        if !self.is_paused && delta_seconds > 0.0 {
            self.elapsed_seconds += delta_seconds;
            self.current_slide_seconds += delta_seconds;
        }
    }

    /// Finalizes the rehearsal and returns a summary report.
    pub fn finish_rehearsal(&mut self) -> RehearsalReport {
        let mut timings = self.recorded_timings.clone();
        timings.push(SlideTimingRecord {
            slide_index: self.current_slide_index,
            duration_seconds: self.current_slide_seconds,
        });

        RehearsalReport {
            total_duration_seconds: self.elapsed_seconds,
            slide_timings: timings,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presenter_display_config_defaults_show_all_and_do_not_swap() {
        let cfg = PresenterDisplayConfig::default();
        assert!(cfg.show_clock);
        assert!(cfg.show_timer);
        assert!(cfg.show_current_slide);
        assert!(cfg.show_next_slide);
        assert!(cfg.show_notes);
        assert!(!cfg.swap_displays);
    }
}
