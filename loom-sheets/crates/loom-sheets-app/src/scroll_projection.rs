//! Scroll-time projection for the worksheet grid.
//!
//! A wheel tick used to rebuild fourteen models from scratch, which destroyed
//! and recreated every cell element and rescanned the whole sheet for its
//! dimensions and formula count. Scrolling now touches only what moved:
//! nothing when the visible window is unchanged, and in-place row updates when
//! it slides, so Slint keeps and re-binds the existing cell elements.

use super::*;
use slint::Model as _;

/// Update `current` in place when it is a `VecModel`, so repeaters keep their
/// elements. Returns a fresh model only when the property held something else.
pub(crate) fn refresh_model<T>(current: ModelRc<T>, next: Vec<T>) -> Option<ModelRc<T>>
where
    T: Clone + PartialEq + 'static,
{
    match current.as_any().downcast_ref::<VecModel<T>>() {
        Some(model) if next.is_empty() && model.row_count() == 0 => None,
        Some(model) if model.row_count() == next.len() => {
            for (index, item) in next.into_iter().enumerate() {
                if model.row_data(index).as_ref() != Some(&item) {
                    model.set_row_data(index, item);
                }
            }
            None
        }
        Some(model) => {
            model.set_vec(next);
            None
        }
        None => Some(ModelRc::new(VecModel::from(next))),
    }
}

macro_rules! sync_model {
    ($app:expr, $get:ident, $set:ident, $next:expr) => {
        if let Some(model) = refresh_model($app.$get(), $next) {
            $app.$set(model);
        }
    };
}

fn shared(values: Vec<String>) -> Vec<SharedString> {
    values.into_iter().map(SharedString::from).collect()
}

/// Publish a projected window, its objects, and its geometry to the window.
pub(super) fn apply_grid(
    app: &SheetsApp,
    grid: ProjectedSheetGrid,
    objects: Option<Vec<SheetObjectView>>,
    geometry: &GridGeometry,
    zoom: f32,
) {
    crate::macos_window_sync::record_perf_rebuild();
    publish_spill(app, &grid, geometry, zoom);
    sync_model!(app, get_cols, set_cols, grid.cols);
    sync_model!(app, get_rows, set_rows, grid.rows);
    sync_model!(
        app,
        get_column_headers,
        set_column_headers,
        shared(grid.column_headers)
    );
    sync_model!(
        app,
        get_row_headers,
        set_row_headers,
        shared(grid.row_headers)
    );
    sync_model!(app, get_cells, set_cells, shared(grid.cells));
    sync_model!(
        app,
        get_cell_labels,
        set_cell_labels,
        shared(grid.cell_labels)
    );
    sync_model!(
        app,
        get_cell_alignments,
        set_cell_alignments,
        grid.cell_alignments
    );
    sync_model!(app, get_cell_bolds, set_cell_bolds, grid.cell_bolds);
    sync_model!(app, get_cell_italics, set_cell_italics, grid.cell_italics);
    sync_model!(
        app,
        get_cell_underlines,
        set_cell_underlines,
        grid.cell_underlines
    );
    sync_model!(app, get_cell_borders, set_cell_borders, grid.cell_borders);
    sync_model!(app, get_cell_fills, set_cell_fills, grid.cell_fills);
    sync_model!(
        app,
        get_cell_font_sizes,
        set_cell_font_sizes,
        grid.cell_font_sizes
    );
    // Object gestures rely on their elements being rebuilt after every
    // full projection; only scrolling updates them in place.
    if let Some(objects) = objects {
        app.set_object_views(ModelRc::new(VecModel::from(objects)));
    }
    app.set_grid_col_width(geometry.default_col_width);
    app.set_grid_row_height(GRID_ROW_HEIGHT * zoom);
    app.set_grid_col_offset(geometry.col_offset);
    app.set_grid_row_offset(geometry.row_offset);
    app.set_grid_visible_width(geometry.visible_width);
    app.set_grid_visible_height(geometry.visible_height);
    app.set_grid_content_width(geometry.content_width);
    app.set_grid_content_height(geometry.content_height);
    sync_model!(
        app,
        get_grid_column_widths,
        set_grid_column_widths,
        geometry.column_widths.clone()
    );
    sync_model!(
        app,
        get_grid_row_heights,
        set_grid_row_heights,
        geometry.row_heights.clone()
    );
}

/// The window that the current scroll offsets select, computed from the
/// dimensions and column width the last full projection published so it never
/// walks the sheet's cells.
fn scrolled_viewport(
    app: &SheetsApp,
    sheet: &Sheet,
    zoom: f32,
    fitted_cols: &std::collections::BTreeMap<u32, f32>,
) -> (SheetViewport, SheetDimensions, bool) {
    let text = text_scale(app);
    let mut dimensions = SheetDimensions::new(
        app.get_workbook_rows().max(1) as u32,
        app.get_workbook_cols().max(1) as u32,
    );
    let viewport_width = if app.get_grid_viewport_width() > 1.0 {
        app.get_grid_viewport_width()
    } else {
        GRID_COL_WIDTH * DEFAULT_VISIBLE_COLS as f32 + GRID_ROW_HEADER_WIDTH * text
    };
    let viewport_height = if app.get_grid_viewport_height() > 1.0 {
        app.get_grid_viewport_height()
    } else {
        GRID_ROW_HEIGHT * zoom * DEFAULT_VISIBLE_ROWS as f32 + GRID_COLUMN_HEADER_HEIGHT * text
    };
    let default_col_width = valid_dimension(app.get_grid_col_width(), GRID_COL_WIDTH * zoom);
    let default_row_height = GRID_ROW_HEIGHT * zoom;
    let mut scaled_cols: std::collections::BTreeMap<u32, f32> = if sheet.col_widths.is_empty() {
        std::collections::BTreeMap::new()
    } else {
        sheet
            .col_widths
            .iter()
            .map(|(&col, &width)| (col, width * zoom))
            .collect()
    };
    for (&col, &width) in fitted_cols {
        scaled_cols.insert(col, width * zoom);
    }
    let scaled_rows = crate::scaled_row_heights(sheet, zoom);
    let window_at = |dimensions| {
        viewport_from_dimensions(
            (
                (-app.get_grid_scroll_x()).max(0.0),
                (-app.get_grid_scroll_y()).max(0.0),
            ),
            (
                (viewport_width - GRID_ROW_HEADER_WIDTH * text).max(default_col_width),
                (viewport_height - GRID_COLUMN_HEADER_HEIGHT * text).max(default_row_height),
            ),
            dimensions,
            default_col_width,
            default_row_height,
            &scaled_rows,
            &scaled_cols,
        )
    };
    // Scrolling toward the end of the sheet makes more of it: a spreadsheet
    // has no last row to hit. The window is then worked out again against the
    // longer sheet, so it reaches the new rows instead of stopping short.
    let initial = window_at(dimensions);
    let grown = grown_dimensions(dimensions, initial);
    let did_grow = grown != dimensions;
    let final_viewport = if did_grow {
        app.set_workbook_rows(grown.rows as i32);
        app.set_workbook_cols(grown.cols as i32);
        dimensions = grown;
        window_at(dimensions)
    } else {
        initial
    };
    (final_viewport, dimensions, did_grow)
}

/// Rows and columns the grid keeps beyond the last visible one.
const TAIL_ROWS: u32 = 30;
const TAIL_COLS: u32 = 12;
pub(crate) const MAX_GRID_ROWS: u32 = 1_048_576;
const MAX_GRID_COLS: u32 = 16_384;

/// `dimensions`, extended so at least a tail's worth of rows and columns lies
/// past the visible window, up to the sheet limits.
fn grown_dimensions(dimensions: SheetDimensions, viewport: SheetViewport) -> SheetDimensions {
    let rows_needed = (viewport.first_row + viewport.visible_rows)
        .saturating_add(TAIL_ROWS)
        .min(MAX_GRID_ROWS);
    let cols_needed = (viewport.first_col + viewport.visible_cols)
        .saturating_add(TAIL_COLS)
        .min(MAX_GRID_COLS);
    SheetDimensions::new(
        dimensions.rows.max(rows_needed),
        dimensions.cols.max(cols_needed),
    )
}

/// Handle a scroll event. Cell text is re-projected only when the set of
/// visible rows or columns changed; floating objects always follow the scroll
/// but keep their decoded images.
pub(crate) fn project_scroll(app: &SheetsApp, state: &GuiState) {
    let perf_started = crate::macos_window_sync::perf_frame_start();
    let sheet = state.current.borrow();
    let zoom = grid_zoom(app);
    let active_sheet = *state.active_sheet_index.borrow();
    let values = state
        .evaluation_cache
        .borrow_mut()
        .cached_or_empty(active_sheet);
    let fitted_cols =
        state
            .evaluation_cache
            .borrow_mut()
            .fitted_cols_for(active_sheet, &sheet, &values, || {
                crate::grid_projection::fitted_col_widths(&sheet, Some(&values))
            });
    let (viewport, dimensions, grew) = scrolled_viewport(app, &sheet, zoom, &fitted_cols);
    // New rows change the scrollable extent, which only a full grid update
    // publishes.
    let mat_rows = crate::materialized_rows(&sheet, viewport);
    let current_rows = app.get_rows();
    let window_moved = grew
        || viewport.first_row as i32 != app.get_view_row_origin()
        || viewport.first_col as i32 != app.get_view_col_origin()
        || mat_rows.len() != current_rows.row_count()
        || mat_rows.first().copied().map(|r| r as i32) != current_rows.row_data(0)
        || mat_rows.last().copied().map(|r| r as i32)
            != current_rows.row_data(current_rows.row_count().saturating_sub(1))
        || viewport.visible_cols as usize != app.get_cols().row_count();
    let existing = app.get_object_views();
    if !window_moved && sheet.objects.is_empty() && existing.row_count() == 0 {
        return;
    }
    let fit_col_width = valid_dimension(app.get_grid_col_width() / zoom, GRID_COL_WIDTH);
    let geometry = grid_geometry_fit_with_cols(
        &sheet,
        dimensions,
        viewport,
        fit_col_width,
        zoom,
        &fitted_cols,
    );
    let reusable = existing.row_count() == sheet.objects.len();
    let objects = project_sheet_objects(
        &sheet,
        &geometry,
        zoom,
        app.get_grid_scroll_x(),
        app.get_grid_scroll_y(),
        object_actions::preview_geometry(state),
        &|index, object| match existing.row_data(index) {
            // A scroll never changes image content, so an object that was
            // already visible keeps its decoded handle. Everything else
            // (newly visible, or once culled) goes through the content cache.
            Some(view) if reusable && view.visible => view.image,
            _ => object_images::image_for(object),
        },
    );
    if !window_moved {
        sync_model!(app, get_object_views, set_object_views, objects.views);
        return;
    }
    let values = values_for_projection(state);
    let viewport_geometry = (app.get_grid_scroll_x(), app.get_grid_scroll_y());
    app.set_view_row_origin(viewport.first_row as i32);
    app.set_view_col_origin(viewport.first_col as i32);
    let visual_ctx = state.evaluation_cache.borrow_mut().conditional_visuals_for(
        *state.active_sheet_index.borrow(),
        &sheet,
        &values,
    );
    let grid = crate::grid_projection::project_sheet_grid_with_visuals(
        &sheet,
        &values,
        &visual_ctx,
        viewport,
    );
    apply_grid(app, grid, None, &geometry, zoom);
    // AutoFilter indicators follow the visible columns, which just moved.
    crate::data_tools::sync_data_tools_state(app, &sheet);
    crate::parity_actions::sync_overlays(
        app,
        &sheet,
        viewport,
        crate::selection_from_app(app).range(),
        zoom,
    );
    crate::rich_format_actions::publish_viewport(
        app,
        &sheet,
        &values,
        viewport,
        crate::selection_from_app(app),
        zoom,
    );
    sync_model!(app, get_object_views, set_object_views, objects.views);
    // The window changed underneath a live scroll; keep the pointer's offsets.
    app.set_grid_scroll_x(viewport_geometry.0);
    app.set_grid_scroll_y(viewport_geometry.1);
    crate::macos_window_sync::finish_perf_frame(perf_started);
}

#[cfg(test)]
mod tail_tests {
    use super::*;

    fn window(first_row: u32, first_col: u32) -> SheetViewport {
        SheetViewport {
            first_row,
            first_col,
            visible_rows: 24,
            visible_cols: 10,
        }
    }

    #[test]
    fn scrolling_near_the_end_adds_rows_and_columns() {
        let grown = grown_dimensions(SheetDimensions::new(60, 20), window(40, 12));
        assert_eq!((grown.rows, grown.cols), (40 + 24 + 30, 12 + 10 + 12));
    }

    #[test]
    fn a_window_well_inside_the_sheet_changes_nothing() {
        let dims = SheetDimensions::new(500, 80);
        assert_eq!(grown_dimensions(dims, window(10, 0)), dims);
    }

    #[test]
    fn growth_stops_at_the_sheet_limits() {
        let grown = grown_dimensions(
            SheetDimensions::new(MAX_GRID_ROWS, MAX_GRID_COLS),
            window(MAX_GRID_ROWS - 24, MAX_GRID_COLS - 10),
        );
        assert_eq!((grown.rows, grown.cols), (MAX_GRID_ROWS, MAX_GRID_COLS));
    }
}

thread_local! {
    static SETTLE: slint::Timer = slint::Timer::default();
}

/// Project once more shortly after scrolling stops. A burst of wheel events can
/// leave the window one step behind the final position, which shows as a blank
/// strip at the edge; this catches the window up to wherever the scroll ended.
pub(crate) fn settle_after_scroll(app: &slint::Weak<SheetsApp>, state: &std::rc::Rc<GuiState>) {
    let (app, state) = (app.clone(), state.clone());
    SETTLE.with(|timer| {
        timer.start(
            slint::TimerMode::SingleShot,
            std::time::Duration::from_millis(50),
            move || {
                if let Some(app) = app.upgrade() {
                    project_scroll(&app, &state);
                }
            },
        );
    });
}

/// Publish which cells overflow into their neighbours for this window.
fn publish_spill(app: &SheetsApp, grid: &ProjectedSheetGrid, geometry: &GridGeometry, zoom: f32) {
    let face = cell_spill::CellFace {
        cells: &grid.cells,
        aligns: &grid.cell_alignments,
        bolds: &grid.cell_bolds,
        italics: &grid.cell_italics,
        sizes: &grid.cell_font_sizes,
        inks: &grid.cell_text_colors,
        fills: &grid.cell_fills,
        font_families: &grid.cell_font_families,
        wraps: &grid.cell_wraps,
        occupied: &grid.cell_occupied,
    };
    let ink = app.global::<CellInk>();
    if let Some(model) = refresh_model(ink.get_colors(), grid.cell_text_colors.clone()) {
        ink.set_colors(model);
    }
    if let Some(model) = refresh_model(ink.get_wraps(), grid.cell_wraps.clone()) {
        ink.set_wraps(model);
    }
    let mut spill = cell_spill::compute(
        &face,
        grid.cols.len(),
        &geometry.column_widths,
        &geometry.row_heights,
        zoom,
    );
    for item in &mut spill.items {
        if let Some(&r) = grid.rows.get(item.row as usize) {
            item.row = r;
        }
        if let Some(&c) = grid.cols.get(item.col as usize) {
            item.col = c;
        }
    }
    let global = app.global::<CellSpill>();
    if let Some(model) = refresh_model(global.get_kinds(), spill.kinds) {
        global.set_kinds(model);
    }
    if let Some(model) = refresh_model(global.get_items(), spill.items) {
        global.set_items(model);
    }
    let controls = app.global::<crate::CellControls>();
    let any_bool = grid.cell_bool_states.iter().any(|&s| s >= 0);
    let any_val = grid.cell_has_list_validation.iter().any(|&v| v);
    let hide_text: Vec<bool> = if any_bool {
        grid.cell_bool_states.iter().map(|&s| s >= 0).collect()
    } else {
        Vec::new()
    };
    if let Some(model) = refresh_model(controls.get_hide_cell_text(), hide_text) {
        controls.set_hide_cell_text(model);
    }
    let mut checkboxes = Vec::new();
    let mut validations = Vec::new();
    if any_bool || any_val {
        let cols_len = grid.cols.len();
        let mut y = 0.0_f32;
        for (r_idx, &row) in grid.rows.iter().enumerate() {
            let rh = geometry
                .row_heights
                .get(r_idx)
                .copied()
                .unwrap_or(24.0 * zoom);
            let mut x = 0.0_f32;
            for (c_idx, &col) in grid.cols.iter().enumerate() {
                let cw = geometry
                    .column_widths
                    .get(c_idx)
                    .copied()
                    .unwrap_or(96.0 * zoom);
                let cell_idx = r_idx * cols_len + c_idx;
                let bool_state = grid.cell_bool_states.get(cell_idx).copied().unwrap_or(-1);
                let label = grid.cell_labels.get(cell_idx).cloned().unwrap_or_default();
                if bool_state >= 0 {
                    checkboxes.push(crate::CellCheckboxItem {
                        row,
                        col,
                        x,
                        y,
                        width: cw,
                        height: rh,
                        checked: bool_state == 1,
                        label: label.clone().into(),
                    });
                }
                if grid
                    .cell_has_list_validation
                    .get(cell_idx)
                    .copied()
                    .unwrap_or(false)
                {
                    validations.push(crate::CellValidationItem {
                        row,
                        col,
                        x,
                        y,
                        width: cw,
                        height: rh,
                        label: label.into(),
                    });
                }
                x += cw;
            }
            y += rh;
        }
    }
    if let Some(model) = refresh_model(controls.get_checkboxes(), checkboxes) {
        controls.set_checkboxes(model);
    }
    if let Some(model) = refresh_model(controls.get_validations(), validations) {
        controls.set_validations(model);
    }
    if let Some(model) = refresh_model(
        controls.get_data_bar_fractions(),
        grid.cell_data_bars.clone(),
    ) {
        controls.set_data_bar_fractions(model);
    }
    if let Some(model) = refresh_model(
        controls.get_data_bar_colors(),
        grid.cell_data_bar_colors.clone(),
    ) {
        controls.set_data_bar_colors(model);
    }
    if let Some(model) = refresh_model(
        controls.get_color_scale_bgs(),
        grid.cell_color_scale_bgs.clone(),
    ) {
        controls.set_color_scale_bgs(model);
    }
    if let Some(model) = refresh_model(
        controls.get_color_scale_fgs(),
        grid.cell_color_scale_fgs.clone(),
    ) {
        controls.set_color_scale_fgs(model);
    }
}
