//! Two-Up facing-pages projection coordinate remapping.

use loom_writer_core::WriterDocument;
use slint::ComponentHandle;

use crate::{projection, WriterApp, WriterFormatState};

fn spread_offset(y: f32, page_w: f32, page_h: f32, gap: f32) -> (f32, f32) {
    let pitch = (page_h + gap).max(1.0);
    let page_idx = (y.max(0.0) / pitch).floor() as usize;
    let local_y = y - page_idx as f32 * pitch;
    let row = page_idx / 2;
    let dx = if page_idx % 2 == 1 { page_w + gap } else { 0.0 };
    let new_y = row as f32 * pitch + local_y;
    (dx, new_y - y)
}

/// Remaps projected geometry into two-column facing page spreads when Two-Up mode is active.
pub(crate) fn adjust_projection(
    app: &WriterApp,
    doc: &WriterDocument,
    proj: &mut projection::Projection,
) {
    if !app.global::<WriterFormatState>().get_two_up_pages() || proj.page_count <= 1 {
        return;
    }
    let style = doc.page.page_style();
    let page_w = style.width_pt.max(1.0);
    let page_h = style.height_pt.max(1.0);
    let gap = loom_writer_core::PAGE_GAP_PT;

    for row in &mut proj.rows {
        let (dx, dy) = spread_offset(row.y, page_w, page_h, gap);
        row.x += dx;
        row.y += dy;
    }
    for sel in &mut proj.selection_rects {
        let (dx, dy) = spread_offset(sel.y, page_w, page_h, gap);
        sel.x += dx;
        sel.y += dy;
    }
    for cm in &mut proj.comment_rects {
        let (dx, dy) = spread_offset(cm.y, page_w, page_h, gap);
        cm.x += dx;
        cm.y += dy;
    }
    for mark in &mut proj.revision_marks {
        let (dx, dy) = spread_offset(mark.y, page_w, page_h, gap);
        mark.x += dx;
        mark.y += dy;
    }
    for cell in &mut proj.table_cell_rects {
        let (dx, dy) = spread_offset(cell.y, page_w, page_h, gap);
        cell.x += dx;
        cell.y += dy;
    }
    for img in &mut proj.images {
        let (dx, dy) = spread_offset(img.y, page_w, page_h, gap);
        img.x += dx;
        img.y += dy;
    }
    for hf in &mut proj.header_footer_lines {
        let (dx, dy) = spread_offset(hf.y, page_w, page_h, gap);
        hf.x += dx;
        hf.y += dy;
    }
    for fn_line in &mut proj.footnote_lines {
        let (dx, dy) = spread_offset(fn_line.y, page_w, page_h, gap);
        fn_line.number_x += dx;
        fn_line.text_x += dx;
        fn_line.y += dy;
    }
    for fn_ref in &mut proj.footnote_references {
        let (dx, dy) = spread_offset(fn_ref.y, page_w, page_h, gap);
        fn_ref.x += dx;
        fn_ref.y += dy;
    }

    let spread_rows = (proj.page_count as usize).div_ceil(2);
    let pitch = page_h + gap;
    proj.stack_height = (spread_rows as f32 * pitch - gap).max(page_h);
    proj.pages = 0..(proj.page_count as usize);
}

/// Remaps Find highlights into two-column facing page spreads when Two-Up mode is active.
pub(crate) fn adjust_find_rects(
    app: &WriterApp,
    doc: &WriterDocument,
    rects: &mut [crate::FindRect],
) {
    if !app.global::<WriterFormatState>().get_two_up_pages() || app.get_page_count() <= 1 {
        return;
    }
    let style = doc.page.page_style();
    let page_w = style.width_pt.max(1.0);
    let page_h = style.height_pt.max(1.0);
    let gap = loom_writer_core::PAGE_GAP_PT;
    for r in rects {
        let (dx, dy) = spread_offset(r.y, page_w, page_h, gap);
        r.x += dx;
        r.y += dy;
    }
}

/// Maps a vertical `(top, bottom)` span from single-column page coordinates into Two-Up spread coordinates.
pub(crate) fn map_vertical_span(
    app: &WriterApp,
    doc: &WriterDocument,
    top: f32,
    bottom: f32,
) -> (f32, f32) {
    if !app.global::<WriterFormatState>().get_two_up_pages() || app.get_page_count() <= 1 {
        return (top, bottom);
    }
    let style = doc.page.page_style();
    let page_w = style.width_pt.max(1.0);
    let page_h = style.height_pt.max(1.0);
    let gap = loom_writer_core::PAGE_GAP_PT;
    let (_, dy) = spread_offset(top, page_w, page_h, gap);
    (top + dy, bottom + dy)
}

/// Pure inverse of `spread_offset` in page-point coordinates.
fn unmap_spread_point(x_pt: f32, y_pt: f32, page_w: f32, page_h: f32, gap: f32) -> (f32, f32) {
    let pitch = (page_h + gap).max(1.0);
    let row = (y_pt.max(0.0) / pitch).floor() as usize;
    let local_y = y_pt - row as f32 * pitch;
    let is_right = x_pt >= page_w + gap * 0.5;
    let page_idx = row * 2 + usize::from(is_right);
    let orig_x = if is_right {
        x_pt - (page_w + gap)
    } else {
        x_pt
    };
    let orig_y = page_idx as f32 * pitch + local_y;
    (orig_x, orig_y)
}

/// Inverse of `spread_offset`: maps `(x_pt, y_pt)` from Two-Up spread coordinates back to single-column page coordinates.
pub(crate) fn unmap_pointer(
    app: &WriterApp,
    doc: &WriterDocument,
    x_pt: f32,
    y_pt: f32,
) -> (f32, f32) {
    if !app.global::<WriterFormatState>().get_two_up_pages() || app.get_page_count() <= 1 {
        return (x_pt, y_pt);
    }
    let style = doc.page.page_style();
    let page_w = style.width_pt.max(1.0);
    let page_h = style.height_pt.max(1.0);
    let gap = loom_writer_core::PAGE_GAP_PT;
    unmap_spread_point(x_pt, y_pt, page_w, page_h, gap)
}

#[cfg(test)]
mod tests {
    use super::{spread_offset, unmap_spread_point};

    #[test]
    fn spread_offset_shifts_odd_pages_right_and_aligns_rows() {
        let (dx0, dy0) = spread_offset(100.0, 595.0, 842.0, 24.0);
        assert_eq!(dx0, 0.0);
        assert_eq!(dy0, 0.0);
        let pitch = 842.0 + 24.0;
        for (page, x, y) in [
            (0, 40.0, 100.0),
            (1, 120.0, pitch + 200.0),
            (2, 75.0, 2.0 * pitch + 50.0),
            (3, 300.0, 3.0 * pitch + 400.0),
        ] {
            let (dx, dy) = spread_offset(y, 595.0, 842.0, 24.0);
            let (ux, uy) = unmap_spread_point(x + dx, y + dy, 595.0, 842.0, 24.0);
            assert!((ux - x).abs() < 0.01, "page {page} x mismatch: {ux} vs {x}");
            assert!((uy - y).abs() < 0.01, "page {page} y mismatch: {uy} vs {y}");
        }
        let (dx1, dy1) = spread_offset(842.0 + 24.0 + 100.0, 595.0, 842.0, 24.0);
        assert_eq!(dx1, 595.0 + 24.0);
        assert!((dy1 + (842.0 + 24.0)).abs() < 0.001);
    }
}
