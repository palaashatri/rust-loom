use crate::{
    apply_with_history, GuiState, HistoryKind, WriterApp, WriterFormatState, WriterRulerState,
    WriterTabStop,
};
use loom_writer_core::{TabStop, TabStopAlign};
use slint::{ComponentHandle, VecModel};
use std::rc::Rc;

/// Wire live horizontal ruler margin, paragraph indent, and tab-stop callbacks.
pub(crate) fn wire(app: &WriterApp, state: &Rc<GuiState>) {
    let ruler = app.global::<WriterRulerState>();

    {
        let weak = app.as_weak();
        let state = Rc::clone(state);
        ruler.on_set_left_margin(move |pt| {
            let Some(app) = weak.upgrade() else {
                return;
            };
            apply_margin(&app, &state, Some(pt), None);
        });
    }
    {
        let weak = app.as_weak();
        let state = Rc::clone(state);
        ruler.on_set_right_margin(move |pt| {
            let Some(app) = weak.upgrade() else {
                return;
            };
            apply_margin(&app, &state, None, Some(pt));
        });
    }
    {
        let weak = app.as_weak();
        let state = Rc::clone(state);
        ruler.on_set_left_indent(move |pt| {
            let Some(app) = weak.upgrade() else {
                return;
            };
            apply_indent(&app, &state, Some(pt), None);
        });
    }
    {
        let weak = app.as_weak();
        let state = Rc::clone(state);
        ruler.on_set_first_line_indent(move |pt| {
            let Some(app) = weak.upgrade() else {
                return;
            };
            apply_indent(&app, &state, None, Some(pt));
        });
    }
    {
        let weak = app.as_weak();
        let state = Rc::clone(state);
        ruler.on_add_tab_stop(move |pos_pt, align_idx| {
            if let Some(app) = weak.upgrade() {
                let max_pt = {
                    let doc = state.current.borrow();
                    let style = doc.page.page_style();
                    (style.width_pt - style.margin_left_pt - style.margin_right_pt - 4.0).max(16.0)
                };
                mutate_tab_stops(&app, &state, |stops| {
                    let clamped = pos_pt.clamp(8.0, max_pt);
                    if !stops.iter().any(|t| (t.position_pt - clamped).abs() < 4.0) {
                        stops.push(TabStop::new(clamped, TabStopAlign::from_index(align_idx)));
                        stops.sort_by(|a, b| a.position_pt.total_cmp(&b.position_pt));
                    }
                });
            }
        });
    }
    {
        let weak = app.as_weak();
        let state = Rc::clone(state);
        ruler.on_remove_tab_stop(move |idx| {
            if let Some(app) = weak.upgrade() {
                mutate_tab_stops(&app, &state, |stops| {
                    if let Ok(i) = usize::try_from(idx) {
                        if i < stops.len() {
                            stops.remove(i);
                        }
                    }
                });
            }
        });
    }
    {
        let weak = app.as_weak();
        let state = Rc::clone(state);
        ruler.on_move_tab_stop(move |idx, pos_pt| {
            if let Some(app) = weak.upgrade() {
                let max_pt = {
                    let doc = state.current.borrow();
                    let style = doc.page.page_style();
                    (style.width_pt - style.margin_left_pt - style.margin_right_pt - 4.0).max(16.0)
                };
                mutate_tab_stops(&app, &state, |stops| {
                    if let Ok(i) = usize::try_from(idx) {
                        if let Some(stop) = stops.get_mut(i) {
                            stop.position_pt = pos_pt.clamp(8.0, max_pt);
                        }
                        stops.sort_by(|a, b| a.position_pt.total_cmp(&b.position_pt));
                    }
                });
            }
        });
    }
}

fn mutate_tab_stops(app: &WriterApp, state: &Rc<GuiState>, mut f: impl FnMut(&mut Vec<TabStop>)) {
    let mut next = state.current.borrow().clone();
    let indices: Vec<usize> = loom_writer_core::selected_block_indices(&next, next.selection())
        .into_iter()
        .filter(|&i| {
            next.blocks
                .get(i)
                .is_some_and(|b| b.kind != loom_writer_core::TABLE_BLOCK_KIND && !b.is_image())
        })
        .collect();
    for idx in indices {
        if let Some(block) = next.blocks.get_mut(idx) {
            f(&mut block.tab_stops);
        }
    }
    let _ = apply_with_history(app, state, next, HistoryKind::DocumentAction);
    sync_from_document(app, &state.current.borrow());
}

fn apply_margin(
    app: &WriterApp,
    state: &Rc<GuiState>,
    left_pt: Option<f32>,
    right_pt: Option<f32>,
) {
    let mut next = state.current.borrow().clone();
    let style = next.page.page_style();
    let max_w = style.width_pt.max(36.0);
    let mut left_val = style.margin_left_pt;
    let mut right_val = style.margin_right_pt;
    if let Some(left) = left_pt {
        let max_left = (max_w - right_val - 36.0).max(0.0);
        left_val = left.clamp(0.0, max_left);
    }
    if let Some(right) = right_pt {
        let max_right = (max_w - left_val - 36.0).max(0.0);
        right_val = right.clamp(0.0, max_right);
    }
    if let Ok(geom) = loom_writer_core::CustomPageGeometry::from_points(
        style.width_pt,
        style.height_pt,
        style.margin_top_pt,
        style.margin_bottom_pt,
        left_val,
        right_val,
    ) {
        next.page.margins = loom_writer_core::PageMarginsPreset::Custom;
        next.page.custom_geometry = Some(geom);
    }
    let _ = apply_with_history(app, state, next, HistoryKind::DocumentAction);
    let fmt = app.global::<WriterFormatState>();
    fmt.set_margin_left_px(left_val);
    fmt.set_margin_right_px(right_val);
}

/// Sync ruler indent handles from the active paragraph at the current selection.
pub(crate) fn sync_from_document(app: &WriterApp, doc: &loom_writer_core::WriterDocument) {
    let first_para = loom_writer_core::selected_block_indices(doc, doc.selection())
        .into_iter()
        .find(|&i| {
            doc.blocks
                .get(i)
                .is_some_and(|b| b.kind != loom_writer_core::TABLE_BLOCK_KIND && !b.is_image())
        });
    let (li, fli, stops) = first_para
        .and_then(|i| doc.blocks.get(i))
        .map(|b| {
            (
                b.style.left_indent,
                b.style.first_line_indent,
                b.tab_stops.clone(),
            )
        })
        .unwrap_or_default();
    let ruler = app.global::<WriterRulerState>();
    ruler.set_left_indent_px(li);
    ruler.set_first_line_indent_px(fli);
    let model: Vec<WriterTabStop> = stops
        .into_iter()
        .map(|t| WriterTabStop {
            position_pt: t.position_pt,
            align: t.align.index(),
        })
        .collect();
    ruler.set_tab_stops(Rc::new(VecModel::from(model)).into());
}

fn apply_indent(
    app: &WriterApp,
    state: &Rc<GuiState>,
    left_indent: Option<f32>,
    first_line_indent: Option<f32>,
) {
    let mut next = state.current.borrow().clone();
    let indices: Vec<usize> = loom_writer_core::selected_block_indices(&next, next.selection())
        .into_iter()
        .filter(|&i| {
            next.blocks
                .get(i)
                .is_some_and(|b| b.kind != loom_writer_core::TABLE_BLOCK_KIND && !b.is_image())
        })
        .collect();
    for idx in indices {
        if let Some(block) = next.blocks.get_mut(idx) {
            if let Some(li) = left_indent {
                block.style.left_indent = li.clamp(0.0, 144.0);
                block.style.first_line_indent =
                    block.style.first_line_indent.max(-block.style.left_indent);
            }
            if let Some(fli) = first_line_indent {
                block.style.first_line_indent = fli.clamp(-block.style.left_indent, 144.0);
            }
        }
    }
    let _ = apply_with_history(app, state, next, HistoryKind::DocumentAction);
    sync_from_document(app, &state.current.borrow());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::actions_tests::{test_state, text_document};
    use crate::command_dispatch::dispatch_command;
    use loom_desktop::ScriptedFileDialogs;

    #[test]
    fn view_ruler_command_toggles_show_ruler() {
        let (app, _state) = test_state(
            text_document("Hello"),
            Rc::new(ScriptedFileDialogs::new([], [])),
        );
        let fmt = app.global::<WriterFormatState>();
        assert!(!fmt.get_show_ruler());
        assert!(dispatch_command(&app, "view.ruler"));
        assert!(fmt.get_show_ruler());
        assert!(dispatch_command(&app, "view.ruler"));
        assert!(!fmt.get_show_ruler());
    }

    #[test]
    fn ruler_margin_and_indent_actions_are_undoable() {
        let (app, state) = test_state(
            text_document("Paragraph one"),
            Rc::new(ScriptedFileDialogs::new([], [])),
        );
        wire(&app, &state);

        app.global::<WriterRulerState>()
            .invoke_set_left_margin(96.0);
        assert_eq!(
            state.current.borrow().page.page_style().margin_left_pt,
            96.0
        );

        app.global::<WriterRulerState>()
            .invoke_set_first_line_indent(24.0);
        assert_eq!(
            state.current.borrow().blocks[0].style.first_line_indent,
            24.0
        );

        assert!(!state.history.borrow().undo.is_empty());
        let prev = state.history.borrow_mut().undo.pop().expect("undo entry");
        *state.current.borrow_mut() = prev.before;
        assert_eq!(
            state.current.borrow().blocks[0].style.first_line_indent,
            0.0
        );
    }
}
