//! Reordering slides: one undoable step per move, selection follows the slide.

use crate::PresentationSession;

impl PresentationSession {
    /// Whether the active slide has a slide above it to swap with.
    pub fn can_move_active_slide_up(&self) -> bool {
        self.document.active_index > 0 && self.document.slides.len() > 1
    }

    /// Whether the active slide has a slide below it to swap with.
    pub fn can_move_active_slide_down(&self) -> bool {
        self.document.active_index + 1 < self.document.slides.len()
    }

    /// Moves the active slide one place earlier (`-1`) or later (`1`) as one
    /// undoable edit. Returns the `(from, to)` positions, or `None` (and no
    /// history entry) when the slide is already at that end of the deck.
    pub fn move_active_slide(&mut self, delta: isize) -> Option<(usize, usize)> {
        let from = self.document.active_index;
        let to = from.checked_add_signed(delta)?;
        self.move_slide(from, to).then_some((from, to))
    }

    /// Indents the active slide (up to level 1) as a grouped child of the preceding top-level slide.
    pub fn indent_active_slide(&mut self) -> bool {
        let idx = self.document.active_index;
        if idx == 0 {
            return false;
        }
        let Some(cur) = self.document.slides.get(idx) else {
            return false;
        };
        if cur.indent_level >= 1 {
            return false;
        }
        self.checkpoint();
        if let Some(slide) = self.document.slides.get_mut(idx) {
            slide.indent_level = 1;
            slide.section_collapsed = false;
        }
        true
    }

    /// Outdents the active slide back to top-level (0).
    pub fn outdent_active_slide(&mut self) -> bool {
        let idx = self.document.active_index;
        let Some(cur) = self.document.slides.get(idx) else {
            return false;
        };
        if cur.indent_level == 0 {
            return false;
        }
        self.checkpoint();
        if let Some(slide) = self.document.slides.get_mut(idx) {
            slide.indent_level = 0;
        }
        true
    }

    /// Toggles collapsed state on a group-header slide `index`.
    pub fn toggle_slide_group_collapse(&mut self, index: usize) -> bool {
        if index + 1 >= self.document.slides.len() {
            return false;
        }
        if self.document.slides[index].indent_level != 0
            || self.document.slides[index + 1].indent_level == 0
        {
            return false;
        }
        self.checkpoint();
        self.document.slides[index].section_collapsed =
            !self.document.slides[index].section_collapsed;
        true
    }
}

/// Returns whether slide `index` has child slides immediately following it (group header).
pub fn is_slide_group_header(slides: &[crate::Slide], index: usize) -> bool {
    slides.get(index).is_some_and(|s| s.indent_level == 0)
        && slides.get(index + 1).is_some_and(|s| s.indent_level > 0)
}

/// Returns whether slide `index` is hidden inside a collapsed parent group.
pub fn is_slide_collapsed_child(slides: &[crate::Slide], index: usize) -> bool {
    let Some(slide) = slides.get(index) else {
        return false;
    };
    if slide.indent_level == 0 {
        return false;
    }
    for i in (0..index).rev() {
        if slides[i].indent_level == 0 {
            return slides[i].section_collapsed;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::PresentationDocument;

    #[test]
    fn indent_outdent_and_collapse_group_work_cleanly() {
        let mut doc = PresentationDocument::new("g1", "Groups");
        doc.add_slide("Child 1", "content");
        doc.add_slide("Child 2", "content");
        let mut session = PresentationSession::new(doc);
        session.document.select_slide(0);
        assert!(!session.indent_active_slide()); // slide 0 cannot indent
        session.document.select_slide(1);
        assert!(session.indent_active_slide());
        session.document.select_slide(2);
        assert!(session.indent_active_slide());
        assert!(is_slide_group_header(&session.document.slides, 0));
        assert!(session.toggle_slide_group_collapse(0));
        assert!(is_slide_collapsed_child(&session.document.slides, 1));
        assert!(is_slide_collapsed_child(&session.document.slides, 2));
        session.document.select_slide(1);
        assert!(session.outdent_active_slide());
        assert!(!is_slide_collapsed_child(&session.document.slides, 1));
    }
}
