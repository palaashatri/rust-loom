//! Pointer-to-document hit testing for Writer's page canvas.

use loom_writer_core::{PageViewport, WriterDocument};
use slint::{Model, ModelRc};

use crate::WriterTableCellRect;

/// Convert editor-local, zoomed pointer coordinates to a canonical document
/// byte offset, using a fresh projection for callers without the app model.
#[cfg(test)]
pub(super) fn writer_pointer_offset(
    doc: &WriterDocument,
    viewport: PageViewport,
    x: f32,
    y: f32,
) -> Option<usize> {
    if doc
        .blocks
        .iter()
        .any(|block| block.kind == loom_writer_core::TABLE_BLOCK_KIND)
    {
        let style = doc.page.page_style();
        let zoom = crate::normalize_page_zoom(viewport.zoom, 1.0);
        let projection = crate::projection::project(doc, viewport, Some(style.height_pt * zoom));
        return writer_pointer_offset_with_rect_lookup(
            doc,
            viewport,
            (x, y),
            (x, y),
            projection.table_cell_rects.len(),
            |index| projection.table_cell_rects.get(index).cloned(),
        );
    }

    writer_pointer_offset_with_rect_lookup(doc, viewport, (x, y), (x, y), 0, |_| None)
}

/// Use the app's already-published rectangles during pointer motion so drag
/// selection does not rebuild the full document projection for every event.
pub(super) fn writer_pointer_offset_with_model_and_text_xy(
    doc: &WriterDocument,
    viewport: PageViewport,
    x: f32,
    y: f32,
    text_x: f32,
    text_y: f32,
    table_rects: &ModelRc<WriterTableCellRect>,
) -> Option<usize> {
    writer_pointer_offset_with_rect_lookup(
        doc,
        viewport,
        (x, y),
        (text_x, text_y),
        table_rects.row_count(),
        |index| table_rects.row_data(index),
    )
}

pub(super) fn writer_pointer_offset_with_model(
    doc: &WriterDocument,
    viewport: PageViewport,
    x: f32,
    y: f32,
    table_rects: &ModelRc<WriterTableCellRect>,
) -> Option<usize> {
    writer_pointer_offset_with_model_and_text_xy(doc, viewport, x, y, x, y, table_rects)
}

/// Page Up and Page Down: a caret in a table keeps its column and moves by the
/// rows one screen covers; any other caret takes the pointer path at the point
/// one screen away, `x` and `y` being that point in zoomed editor pixels.
pub(super) fn page_move_offset(
    app: &crate::WriterApp,
    doc: &WriterDocument,
    viewport: PageViewport,
    step: f32,
    x: f32,
    y: f32,
) -> Option<usize> {
    let table_rects = app.get_table_cell_rects();
    let zoom = crate::normalize_page_zoom(viewport.zoom, 1.0);
    table_cell_page_offset(doc, &table_rects, zoom, step)
        .or_else(|| writer_pointer_offset_with_model(doc, viewport, x, y, &table_rects))
}

/// The offset one screen away from a caret in a table cell: the same column, as
/// many rows as `step` (zoomed pixels) covers and at least one, clamped to the
/// table. `None` when the caret is not in a table or its cell is not published.
fn table_cell_page_offset(
    doc: &WriterDocument,
    table_rects: &ModelRc<WriterTableCellRect>,
    zoom: f32,
    step: f32,
) -> Option<usize> {
    let location = doc.table_cell_at_offset(doc.selection().focus)?;
    let cell = caret_cell_rect(doc, table_rects)?;
    let last_row = doc
        .table_cell_ranges(location.block_id)?
        .len()
        .checked_sub(1)?;
    let rows_away = ((step / zoom) / cell.height).round().abs().max(1.0) as i64;
    let delta = if step < 0.0 { -rows_away } else { rows_away };
    let target_row = (location.row as i64 + delta).clamp(0, last_row as i64) as usize;
    cell_global_start(
        doc,
        location.block_index,
        location.block_id,
        target_row,
        location.col,
    )
}

/// The published rectangle of the cell the caret is in.
fn caret_cell_rect(
    doc: &WriterDocument,
    table_rects: &ModelRc<WriterTableCellRect>,
) -> Option<WriterTableCellRect> {
    let location = doc.table_cell_at_offset(doc.selection().focus)?;
    let wanted = i32::try_from(cell_global_start(
        doc,
        location.block_index,
        location.block_id,
        location.row,
        location.col,
    )?)
    .ok()?;
    (0..table_rects.row_count())
        .filter_map(|index| table_rects.row_data(index))
        .find(|rect| rect.table_cell && rect.caret_offset == wanted)
}

/// The document offset where a table cell's text starts.
fn cell_global_start(
    doc: &WriterDocument,
    block_index: usize,
    block_id: u64,
    row: usize,
    col: usize,
) -> Option<usize> {
    let block_start = doc
        .blocks
        .iter()
        .take(block_index)
        .map(|block| block.text.as_str().len() + 1)
        .sum::<usize>();
    let start = doc.table_cell_ranges(block_id)?.get(row)?.get(col)?.0;
    Some(block_start + start)
}

fn writer_pointer_offset_with_rect_lookup(
    doc: &WriterDocument,
    viewport: PageViewport,
    (x, y): (f32, f32),
    (text_x, text_y): (f32, f32),
    rect_count: usize,
    mut rect_at: impl FnMut(usize) -> Option<WriterTableCellRect>,
) -> Option<usize> {
    if doc.blocks.is_empty() {
        return Some(0);
    }

    let zoom = crate::normalize_page_zoom(viewport.zoom, 1.0);
    let local_x = x / zoom;
    let local_y = y / zoom;
    for index in 0..rect_count {
        let Some(rect) = rect_at(index) else {
            continue;
        };
        if rect.caret_offset >= 0
            && local_x >= rect.x
            && local_x < rect.x + rect.width
            && local_y >= rect.y
            && local_y < rect.y + rect.height
        {
            let cell_offset = usize::try_from(rect.caret_offset).ok()?;
            return Some(
                table_cell_pointer_offset(doc, cell_offset, &rect, local_x, local_y)
                    .unwrap_or(cell_offset),
            );
        }
    }

    writer_text_metric_offset(doc, viewport, text_x, text_y)
}

fn table_cell_pointer_offset(
    doc: &WriterDocument,
    cell_offset: usize,
    rect: &WriterTableCellRect,
    local_x: f32,
    local_y: f32,
) -> Option<usize> {
    let location = doc.table_cell_at_offset(cell_offset)?;
    let (display_text, source_offsets) =
        doc.table_cell_display_map(location.block_id, location.row, location.col)?;
    let table = doc.blocks.get(location.block_index)?.typed_table()?;
    let catalog_style = loom_objects::TableStyleCatalog::get(&table.style_id)
        .unwrap_or_else(loom_objects::TableStyleCatalog::default_style);
    let options = loom_objects::TableStyleOptions {
        header_row: table.header_row,
        total_row: table.total_row,
        last_column: table.last_column,
        banded_rows: table.banded_rows,
        banded_columns: table.banded_columns,
        first_column: table.first_column,
    };
    let resolved = catalog_style.resolve_cell(
        location.row,
        location.col,
        table.row_count(),
        table.col_count(),
        &options,
        table.cell(location.row, location.col),
    );
    let font_size = loom_writer_core::TABLE_CELL_BASE_FONT_SIZE_PT;
    let block = loom_writer_core::table_cell_rich_block(
        location.block_id,
        table,
        location.row,
        location.col,
        font_size,
        resolved.bold,
        resolved.text_color.as_deref(),
    )?;
    let available_width = (rect.width - 12.0).max(1.0);
    let geometry = loom_writer_core::shape_table_cell_geometry_with_footnotes(
        doc,
        location.block_id,
        table,
        (location.row, location.col),
        &block,
        font_size,
        available_width,
    )
    .ok()?;
    if geometry.lines().is_empty() {
        return Some(cell_offset);
    }
    let mut line_top = 0.0;
    let local_line_y = (local_y - rect.y - 4.0).max(0.0);
    let mut selected_line = geometry.lines().last()?;
    for line in geometry.lines() {
        selected_line = line;
        if local_line_y < line_top + line.pitch_pt() {
            break;
        }
        line_top += line.pitch_pt();
    }
    let local_byte = selected_line
        .shaped()
        .and_then(|line| line.hit_test(local_x - rect.x - 6.0))
        .map(|stop| stop.offset)
        .unwrap_or_else(|| selected_line.source_range().start)
        .min(display_text.len());
    let source_byte = source_offsets.get(local_byte).copied()?;
    let block_start = doc
        .blocks
        .iter()
        .take(location.block_index)
        .map(|block| block.text.as_str().len() + 1)
        .sum::<usize>();
    Some(block_start + source_byte)
}

fn writer_text_metric_offset(
    doc: &WriterDocument,
    viewport: PageViewport,
    x: f32,
    y: f32,
) -> Option<usize> {
    if doc.blocks.is_empty() {
        return Some(0);
    }
    let style = doc.page.page_style();
    let zoom = crate::normalize_page_zoom(viewport.zoom, 1.0);
    let local_x = x / zoom;
    let local_y = y / zoom;
    let flow = doc
        .flow(
            &style,
            PageViewport {
                width: style.width_pt,
                height: style.height_pt,
                zoom: 1.0,
                scroll_x: 0.0,
                scroll_y: 0.0,
            },
        )
        .ok()?;
    let base_page = flow.page_bounds().first().copied()?;
    // Only the page under the pointer and its neighbours can hold the nearest
    // line, so the rest of a long document is never visited.
    let pointer_y = local_y + base_page.y + style.margin_top_pt;
    let reach = style.height_pt + loom_writer_core::PAGE_GAP_PT;
    let pages = flow.visible_pages(pointer_y - reach, pointer_y + reach);

    let mut nearest: Option<(f32, usize)> = None;
    for line in flow.lines_on(pages) {
        let block = &doc.blocks[line.block_index];
        let font_size = style.font_size_for_kind(block.kind.as_str());
        let line_y = line.bounds.y - base_page.y - style.margin_top_pt;
        let line_height = line.bounds.height;
        let distance = if local_y < line_y {
            line_y - local_y
        } else if local_y > line_y + line_height {
            local_y - (line_y + line_height)
        } else {
            0.0
        };
        // A line no nearer than the best so far is never chosen; skip shaping it.
        if nearest.is_some_and(|(best_distance, _)| distance >= best_distance) {
            continue;
        }
        // The column the line is aligned in: the text column less the indent.
        let column_width = block.text_column_width(&style);
        let column_x = line.bounds.x - base_page.x - style.margin_left_pt;
        if let Some(shaped) = &line.shaped_line {
            let local_byte = shaped
                .hit_test(local_x - column_x)
                .map(|stop| stop.offset.saturating_sub(line.start))
                .unwrap_or(0);
            let offset = line.global_start + local_byte;
            if distance <= f32::EPSILON {
                return Some(offset);
            }
            nearest = Some((distance, offset));
            continue;
        }
        let resolved_alignment = block
            .style
            .alignment
            .resolve_with_direction(block.text.as_str(), block.style.direction);
        let paragraph_start = loom_text::Alignment::Start
            .resolve_with_direction(block.text.as_str(), block.style.direction);
        let alignment_offset = match resolved_alignment {
            loom_text::Alignment::Center => ((column_width - line.bounds.width) / 2.0).max(0.0),
            loom_text::Alignment::Right => (column_width - line.bounds.width).max(0.0),
            loom_text::Alignment::Justify if paragraph_start == loom_text::Alignment::Right => {
                (column_width - line.bounds.width).max(0.0)
            }
            loom_text::Alignment::Left
            | loom_text::Alignment::Justify
            | loom_text::Alignment::Start
            | loom_text::Alignment::End => 0.0,
        };
        let line_x = column_x + alignment_offset;
        // Relative to the line start, in the order the line is drawn in.
        let local_byte = block.line_offset_at_x_with_justification(
            line.start..line.end,
            font_size,
            column_width,
            local_x - line_x,
        );
        let offset = line.global_start + local_byte;
        if distance <= f32::EPSILON {
            return Some(offset);
        }
        if nearest
            .map(|(best_distance, _)| distance < best_distance)
            .unwrap_or(true)
        {
            nearest = Some((distance, offset));
        }
    }
    nearest.map(|(_, offset)| offset)
}

#[cfg(test)]
#[path = "table_pointer_geometry_tests.rs"]
mod table_pointer_geometry_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pointer_after_an_expanded_justification_gap_hits_the_next_word() {
        let mut document = WriterDocument::new("justified-hit", "Justified hit");
        let text = "one two three four five six seven eight nine ten eleven twelve thirteen fourteen fifteen sixteen";
        let mut block = loom_writer_core::RichBlock::new(1, "paragraph", text);
        block.style.alignment = loom_text::Alignment::Justify;
        document.blocks.push(block);

        let style = document.page.page_style();
        let viewport = PageViewport {
            width: style.width_pt,
            height: style.height_pt,
            zoom: 1.0,
            scroll_x: 0.0,
            scroll_y: 0.0,
        };
        let flow = document.flow(&style, viewport).expect("document flow");
        let line = flow
            .lines()
            .iter()
            .find(|line| {
                !document.blocks[line.block_index]
                    .justification_spaces_for_line(
                        line.start..line.end,
                        style.font_size_for_kind("paragraph"),
                        document.blocks[line.block_index].text_column_width(&style),
                    )
                    .0
                    .is_empty()
            })
            .expect("an automatic line with at least one expanded gap");
        let block = &document.blocks[line.block_index];
        let (spaces, deferred) = block.justification_spaces_for_line(
            line.start..line.end,
            style.font_size_for_kind("paragraph"),
            block.text_column_width(&style),
        );
        assert!(!deferred, "left-to-right lines expand in the editor");
        let (gap, own_extra) = &spaces[0];
        let preceding_extra: f32 = spaces
            .iter()
            .take_while(|(range, _)| range.start < gap.start)
            .map(|(_, extra)| extra)
            .sum();
        let within_line =
            block.measured_advance(line.start, gap.end, style.font_size_for_kind("paragraph"))
                + preceding_extra
                + *own_extra;
        let base_page = flow.page_bounds()[0];
        let x = line.bounds.x - base_page.x - style.margin_left_pt + within_line;
        let y = line.bounds.y - base_page.y - style.margin_top_pt + line.bounds.height / 2.0;

        let hit = writer_text_metric_offset(&document, viewport, x, y)
            .expect("pointer maps into the document");
        assert_eq!(
            hit,
            line.global_start + gap.end - line.start,
            "the hit uses the expanded gap width and lands before the following word"
        );
    }

    #[test]
    fn pointer_in_populated_cell_after_empty_cell_uses_painted_cell() {
        let markdown = "|  | B |";
        let mut document = WriterDocument::new("empty-leading-cell", "Empty leading cell");
        document.push(loom_writer_core::markdown_table_block(1, markdown));
        assert_eq!(
            document.table_cell_ranges(1),
            Some(vec![vec![(0, 0), (1, 2)]]),
            "the first cell is empty and B follows its separator"
        );
        let viewport = PageViewport::default();
        let projection = crate::projection::project(
            &document,
            viewport,
            Some(loom_writer_core::PageStyle::default().height_pt),
        );
        assert_eq!(projection.table_cell_rects.len(), 2);

        let rects = projection.table_cell_rects;
        let populated_cell = &rects[1];
        assert_eq!(
            populated_cell.caret_offset, 1,
            "B starts after the empty cell and its separator"
        );
        let x = populated_cell.x + 6.0;
        let y = populated_cell.y + populated_cell.height / 2.0;
        let hit = writer_pointer_offset_with_rect_lookup(
            &document,
            viewport,
            (x, y),
            (x, y),
            rects.len(),
            |index| rects.get(index).cloned(),
        )
        .expect("pointer inside the projected B cell resolves to a document offset");

        assert_eq!(
            hit, 1,
            "clicking at B's painted text origin places the caret before B"
        );
        let location = document
            .table_cell_at_offset(hit)
            .expect("the pointer result remains inside the table");
        assert_eq!((location.row, location.col), (0, 1));
    }
}
