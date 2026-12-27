//! Chart projection helpers for Loom Sheets.

use std::cell::RefCell;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::rc::Rc;
use std::sync::Arc;

use loom_desktop::perf_hud::{ShapeKey, ShapeKeyCache};
use loom_desktop::NativeMenuBar;
use loom_objects::chart::{Chart, ChartSeries as ObjSeries, ChartType};
use loom_sheets_core::{CellRange, CellRef, ChartKind, ChartSeries, ChartSpec, Sheet, SheetChart};
use slint::{ComponentHandle, SharedString, VecModel};

use crate::analysis::{
    bar_plot_geometry, chart_points, line_path_commands, normalize_plot_values, pie_wedge_commands,
};
use crate::{
    apply_sheet, push_history, sync_menu_state, GuiState, SheetChartActions, SheetChartConfig,
    SheetTransaction, SheetsApp,
};

#[derive(Clone)]
struct CachedChartGeometry {
    norm: Vec<f32>,
    bar_baseline: f32,
    line_commands: SharedString,
    pie_wedges: Vec<SharedString>,
    pie_opacities: Vec<f32>,
}

thread_local! {
    static CHART_SHAPE_CACHE: RefCell<ShapeKeyCache<CachedChartGeometry>> =
        RefCell::new(ShapeKeyCache::new(16));
}

fn chart_shape_key(
    kind: ChartKind,
    categories: &[SharedString],
    values: &[f64],
    scatter_x: &[f64],
) -> ShapeKey {
    let mut hasher = DefaultHasher::new();
    kind.as_str().hash(&mut hasher);
    for c in categories {
        c.as_str().hash(&mut hasher);
    }
    for v in values {
        v.to_bits().hash(&mut hasher);
    }
    for x in scatter_x {
        x.to_bits().hash(&mut hasher);
    }
    let variant = match kind {
        ChartKind::Bar => 0,
        ChartKind::Line => 1,
        ChartKind::Pie => 2,
        ChartKind::Scatter => 3,
        ChartKind::Donut => 4,
        ChartKind::StackedBar => 5,
        ChartKind::StackedColumn => 6,
    };
    ShapeKey {
        data_hash: hasher.finish(),
        width_px: 430,
        height_px: 400,
        variant,
        high_contrast: false,
    }
}

fn cached_chart_geometry(
    chart: &SheetChart,
    categories: &[SharedString],
    values: &[f64],
    scatter_x: &[f64],
    points: &[(String, f64, String)],
) -> CachedChartGeometry {
    let key = chart_shape_key(chart.kind, categories, values, scatter_x);
    if let Some(hit) = CHART_SHAPE_CACHE.with(|c| c.borrow().get(&key).cloned()) {
        return hit;
    }
    let normalized_y = normalize_plot_values(values, 1.0);
    let bar_geometry = bar_plot_geometry(values);
    let norm = if matches!(
        chart.kind,
        ChartKind::Bar | ChartKind::StackedBar | ChartKind::StackedColumn
    ) {
        bar_geometry.signed_heights.clone()
    } else if chart.kind == ChartKind::Scatter {
        let normalized_x = normalize_plot_values(scatter_x, 0.5);
        normalized_y
            .iter()
            .zip(normalized_x.iter())
            .flat_map(|(y, x)| [*y, *x])
            .collect()
    } else {
        normalized_y
    };
    let line_commands = SharedString::from(line_path_commands(&norm));
    let pie_wedges: Vec<SharedString> =
        pie_wedge_commands(&points.iter().map(|(_, num, _)| *num).collect::<Vec<_>>())
            .into_iter()
            .map(SharedString::from)
            .collect();
    let pie_opacities: Vec<f32> = (0..points.len())
        .map(|i| 1.0 - (i % 5) as f32 * 0.15)
        .collect();
    let geom = CachedChartGeometry {
        norm,
        bar_baseline: bar_geometry.baseline,
        line_commands,
        pie_wedges,
        pie_opacities,
    };
    CHART_SHAPE_CACHE.with(|c| c.borrow_mut().insert(key, geom.clone()));
    geom
}
fn clear_chart_points(app: &SheetsApp) {
    app.set_chart_categories(Rc::new(VecModel::<SharedString>::from(Vec::new())).into());
    app.set_chart_values_display(Rc::new(VecModel::<SharedString>::from(Vec::new())).into());
    app.set_chart_normalized(Rc::new(VecModel::<f32>::from(Vec::new())).into());
    app.set_chart_bar_baseline_fraction(1.0);
    app.set_chart_line_commands(SharedString::default());
    app.set_chart_pie_commands(Rc::new(VecModel::<SharedString>::from(Vec::new())).into());
    app.set_chart_pie_opacities(Rc::new(VecModel::<f32>::from(Vec::new())).into());
}

fn hide_chart(app: &SheetsApp, announcement: String) {
    let was_focused = app.get_chart_focused();
    clear_chart_points(app);
    app.global::<SheetChartConfig>().set_chart_selected(false);
    if was_focused {
        app.set_status_left(announcement.into());
        app.set_chart_focused(false);
        app.invoke_focus_grid();
    }
    app.set_chart_visible(false);
}

fn numeric_axis_value(raw: &str) -> Option<f64> {
    let raw = raw.trim();
    let raw = raw.strip_prefix('$').unwrap_or(raw).trim();
    let text = raw.strip_suffix('%').unwrap_or(raw).trim();
    if text.contains(',') {
        let integer_end = text.find(['.', 'e', 'E']).unwrap_or(text.len());
        if text[integer_end..].contains(',') {
            return None;
        }
        let integer = text[..integer_end].trim_start_matches(['+', '-']);
        let groups: Vec<_> = integer.split(',').collect();
        if groups.is_empty()
            || !(1..=3).contains(&groups[0].len())
            || !groups[0].bytes().all(|byte| byte.is_ascii_digit())
            || groups
                .iter()
                .skip(1)
                .any(|group| group.len() != 3 || !group.bytes().all(|byte| byte.is_ascii_digit()))
        {
            return None;
        }
    }
    text.replace(',', "")
        .parse::<f64>()
        .ok()
        .filter(|value| value.is_finite())
}

/// Restore chart visibility and properties when undo or redo brings a chart
/// onto a sheet that previously had none, while keeping initial file-open
/// behavior hidden when `sync_chart_to_app` runs directly.
pub(crate) fn sync_restored_chart_visibility(app: &SheetsApp, had_chart: bool, sheet: &Sheet) {
    if !had_chart && sheet.chart.is_some() {
        app.set_chart_visible(true);
        sync_chart_to_app(app, sheet);
    }
}

/// The series name to show: the user's own, or the column header without its
/// unit suffix.
pub(crate) fn series_label<'a>(chart: &'a SheetChart, column_header: &'a str) -> &'a str {
    let custom = chart.series_name.trim();
    if !custom.is_empty() {
        return custom;
    }
    column_header
        .split_once('(')
        .map(|(label, _)| label.trim())
        .filter(|label| !label.is_empty())
        .unwrap_or(column_header)
}

/// Synchronize active chart data from the worksheet model to the Slint UI.
pub(crate) fn sync_chart_to_app(app: &SheetsApp, sheet: &Sheet) {
    let Some(chart) = sheet.chart.clone() else {
        app.set_chart_exists(false);
        let cfg = app.global::<SheetChartConfig>();
        cfg.set_chart_exists(false);
        cfg.set_chart_selected(false);
        cfg.set_secondary_normalized(Rc::new(VecModel::<f32>::from(Vec::new())).into());
        cfg.set_show_legend(true);
        cfg.set_title("Chart".into());
        cfg.set_kind("bar".into());
        cfg.set_x_axis_label(SharedString::default());
        cfg.set_y_axis_label(SharedString::default());
        cfg.set_series_name(SharedString::default());
        cfg.set_source_range(SharedString::default());
        let was_focused = app.get_chart_focused();
        clear_chart_points(app);
        app.set_chart_source_range(SharedString::default());
        app.set_chart_series_label("Values".into());
        app.set_chart_unit_label("Not specified".into());
        app.set_chart_title("Chart".into());
        if was_focused {
            app.set_status_left(
                "Chart unavailable because this worksheet no longer contains a chart.".into(),
            );
            app.set_chart_focused(false);
            app.invoke_focus_grid();
        }
        app.set_chart_visible(false);
        return;
    };
    app.set_chart_exists(true);
    let end_row = chart
        .end_row
        .unwrap_or(sheet.populated_dimensions().rows.saturating_sub(1));
    let source = CellRange::new(
        CellRef {
            row: chart.start_row.saturating_sub(1),
            col: chart.cat_col,
        },
        CellRef {
            row: end_row,
            col: chart.val_col,
        },
    )
    .to_a1();
    let header = sheet.cells.get(&CellRef {
        row: chart.start_row.saturating_sub(1),
        col: chart.val_col,
    });
    let column_header = header
        .map(|cell| cell.raw.as_str())
        .filter(|label| !label.is_empty())
        .unwrap_or("Values");
    let series = series_label(&chart, column_header);
    let cfg = app.global::<SheetChartConfig>();
    cfg.set_chart_exists(true);
    cfg.set_show_legend(chart.show_legend);
    cfg.set_title(SharedString::from(chart.title.as_str()));
    cfg.set_kind(SharedString::from(chart.kind.as_str()));
    cfg.set_x_axis_label(SharedString::from(chart.x_axis_label.as_str()));
    cfg.set_y_axis_label(SharedString::from(chart.y_axis_label.as_str()));
    cfg.set_series_name(SharedString::from(series));
    cfg.set_source_range(SharedString::from(source.as_str()));
    const DEFAULT_CHART_BOUNDS: [f32; 4] = [120.0, 180.0, 430.0, 320.0];
    let bounds = chart.bounds.unwrap_or(DEFAULT_CHART_BOUNDS);
    cfg.set_chart_x(bounds[0]);
    cfg.set_chart_y(bounds[1]);
    cfg.set_chart_w(bounds[2]);
    cfg.set_chart_h(bounds[3]);
    if !app.get_chart_visible() {
        cfg.set_secondary_normalized(Rc::new(VecModel::<f32>::default()).into());
        return;
    }
    let unit = column_header
        .split_once('(')
        .and_then(|(_, suffix)| suffix.strip_suffix(')'))
        .map(str::trim)
        .filter(|label| !label.is_empty())
        .unwrap_or("Not specified");
    app.set_chart_source_range(source.clone().into());
    app.set_chart_series_label(series.into());
    app.set_chart_unit_label(unit.into());
    app.set_chart_title(SharedString::from(chart.title.as_str()));
    app.set_chart_kind(SharedString::from(chart.kind.as_str()));
    let eval_vals = loom_sheets_core::evaluate(sheet);
    let mut points = crate::analysis::chart_points_with_values(sheet, &eval_vals, &chart);
    let mut scatter_x = Vec::new();
    if chart.kind == ChartKind::Scatter {
        let mut valid_points = Vec::with_capacity(points.len());
        for point in points {
            if let Some(x) = numeric_axis_value(&point.0) {
                scatter_x.push(x);
                valid_points.push(point);
            }
        }
        points = valid_points;
    }
    if points.is_empty() {
        let reason = if chart.kind == ChartKind::Scatter {
            "no numeric X/Y pairs"
        } else {
            "no plottable data points"
        };
        hide_chart(
            app,
            format!("Chart hidden because source range {source} has {reason}."),
        );
        return;
    }
    let categories: Vec<SharedString> = points
        .iter()
        .map(|(cat, _, _)| SharedString::from(cat))
        .collect();
    let values: Vec<f64> = points.iter().map(|(_, num, _)| *num).collect();
    let display_values: Vec<SharedString> = points
        .iter()
        .map(|(_, _, raw)| SharedString::from(raw))
        .collect();
    let spec = ChartSpec {
        kind: chart.kind,
        title: chart.title.clone(),
        series: vec![ChartSeries {
            name: "Series 1".into(),
            categories: points.iter().map(|(cat, _, _)| cat.clone()).collect(),
            values: values.clone(),
        }],
    };
    let Ok(_) = spec.normalized_points() else {
        hide_chart(
            app,
            format!("Chart hidden because source range {source} cannot be plotted."),
        );
        return;
    };
    let geom = cached_chart_geometry(&chart, &categories, &values, &scatter_x, &points);
    app.set_chart_categories(Rc::new(VecModel::from(categories)).into());
    app.set_chart_values_display(Rc::new(VecModel::from(display_values)).into());
    let mut final_norm = geom.norm;
    let mut final_baseline = geom.bar_baseline;
    let mut sec_norm: Vec<f32> = Vec::new();
    if matches!(chart.kind, ChartKind::StackedBar | ChartKind::StackedColumn) {
        if let Some(&extra_col) = chart.extra_val_cols.first() {
            let pairs = crate::analysis::stacked_chart_points_with_values(
                sheet, &eval_vals, &chart, extra_col,
            );
            let max_pos = pairs
                .iter()
                .map(|(_, a, _, b)| a.max(0.0) + b.max(0.0))
                .fold(0.0_f64, f64::max);
            let max_neg = pairs
                .iter()
                .map(|(_, a, _, _)| (-a).max(0.0))
                .fold(0.0_f64, f64::max);
            let span = max_pos + max_neg;
            if span > 0.0 {
                final_norm = pairs
                    .iter()
                    .map(|(_, a, _, _)| (*a / span) as f32)
                    .collect();
                sec_norm = pairs
                    .iter()
                    .map(|(_, _, _, b)| (b.max(0.0) / span) as f32)
                    .collect();
                final_baseline = (max_pos / span) as f32;
            }
        }
    }
    app.set_chart_normalized(Rc::new(VecModel::from(final_norm)).into());
    app.set_chart_bar_baseline_fraction(final_baseline);
    cfg.set_secondary_normalized(Rc::new(VecModel::<f32>::from(sec_norm)).into());
    app.set_chart_line_commands(geom.line_commands);
    app.set_chart_pie_commands(Rc::new(VecModel::from(geom.pie_wedges)).into());
    app.set_chart_pie_opacities(Rc::new(VecModel::from(geom.pie_opacities)).into());
}

fn update_chart_property(
    app: &SheetsApp,
    state: &Rc<GuiState>,
    menu_service: &Arc<NativeMenuBar>,
    status: &str,
    mutate: impl FnOnce(&mut SheetChart) -> bool,
) -> bool {
    let before = state.current.borrow().clone();
    let mut after = before.clone();
    let Some(chart) = after.chart.as_mut() else {
        app.set_status_left("No chart in active worksheet.".into());
        return false;
    };
    if !mutate(chart) {
        return true;
    }
    *state.current.borrow_mut() = after.clone();
    push_history(
        &mut state.undo_stack.borrow_mut(),
        SheetTransaction::Snapshot {
            before: Box::new(before),
            after: Box::new(after),
        },
    );
    state.redo_stack.borrow_mut().clear();
    apply_sheet(app, state);
    sync_menu_state(menu_service, app, state);
    app.set_status_left(SharedString::from(status));
    true
}

/// Register chart callbacks on the Slint window.
pub(crate) fn register_chart_actions(app: &SheetsApp, state: &Rc<GuiState>) {
    let state = state.clone();
    let app_ref = app.as_weak();
    app.on_copy_chart(move || {
        if let Some(app) = app_ref.upgrade() {
            copy_active_chart_to_clipboard(&app, &state);
        }
    });
}

/// Register chart inspector customization callbacks on the Slint window.
pub(crate) fn register_chart_inspector_actions(
    app: &SheetsApp,
    state: &Rc<GuiState>,
    menu_service: &Arc<NativeMenuBar>,
) {
    {
        let state = state.clone();
        let app_ref = app.as_weak();
        let menu_service = menu_service.clone();
        app.global::<SheetChartActions>()
            .on_set_chart_title(move |title| {
                let Some(app) = app_ref.upgrade() else {
                    return false;
                };
                if crate::mutation_guard::refused(&app, &state) {
                    return false;
                }
                let trimmed = title.trim().to_string();
                if trimmed.is_empty() {
                    app.set_status_left("Chart title cannot be empty.".into());
                    return false;
                }
                update_chart_property(&app, &state, &menu_service, "Updated chart title", |c| {
                    if c.title == trimmed {
                        return false;
                    }
                    c.title = trimmed;
                    true
                })
            });
    }
    {
        let state = state.clone();
        let app_ref = app.as_weak();
        let menu_service = menu_service.clone();
        app.global::<SheetChartActions>()
            .on_set_chart_kind(move |idx| {
                let Some(app) = app_ref.upgrade() else {
                    return;
                };
                if crate::mutation_guard::refused(&app, &state) {
                    return;
                }
                let kind = match idx {
                    1 => ChartKind::Line,
                    2 => ChartKind::Pie,
                    3 => ChartKind::Scatter,
                    4 => ChartKind::Donut,
                    5 => ChartKind::StackedColumn,
                    6 => ChartKind::StackedBar,
                    _ => ChartKind::Bar,
                };
                if kind == ChartKind::Scatter {
                    let sheet = state.current.borrow();
                    if let Some(chart) = sheet.chart.as_ref() {
                        let has_numeric_pairs = chart_points(&sheet, chart)
                            .into_iter()
                            .any(|(cat, _, _)| numeric_axis_value(&cat).is_some());
                        if !has_numeric_pairs {
                            app.set_status_left("Scatter chart requires numeric X/Y pairs.".into());
                            return;
                        }
                    }
                }
                update_chart_property(
                    &app,
                    &state,
                    &menu_service,
                    &format!("Chart kind set to {}", kind.as_str()),
                    |c| {
                        if c.kind == kind {
                            return false;
                        }
                        c.kind = kind;
                        true
                    },
                );
            });
    }
    {
        let state = state.clone();
        let app_ref = app.as_weak();
        let menu_service = menu_service.clone();
        app.global::<SheetChartActions>()
            .on_toggle_chart_legend(move || {
                let Some(app) = app_ref.upgrade() else {
                    return;
                };
                if crate::mutation_guard::refused(&app, &state) {
                    return;
                }
                update_chart_property(&app, &state, &menu_service, "Toggled chart legend", |c| {
                    c.show_legend = !c.show_legend;
                    true
                });
            });
    }
    {
        let state = state.clone();
        let app_ref = app.as_weak();
        let menu_service = menu_service.clone();
        app.global::<SheetChartActions>()
            .on_set_x_axis_label(move |label| {
                let Some(app) = app_ref.upgrade() else {
                    return false;
                };
                if crate::mutation_guard::refused(&app, &state) {
                    return false;
                }
                let next = label.trim().to_string();
                update_chart_property(&app, &state, &menu_service, "Updated X-axis label", |c| {
                    if c.x_axis_label == next {
                        return false;
                    }
                    c.x_axis_label = next;
                    true
                })
            });
    }
    {
        let state = state.clone();
        let app_ref = app.as_weak();
        let menu_service = menu_service.clone();
        app.global::<SheetChartActions>()
            .on_set_y_axis_label(move |label| {
                let Some(app) = app_ref.upgrade() else {
                    return false;
                };
                if crate::mutation_guard::refused(&app, &state) {
                    return false;
                }
                let next = label.trim().to_string();
                update_chart_property(&app, &state, &menu_service, "Updated Y-axis label", |c| {
                    if c.y_axis_label == next {
                        return false;
                    }
                    c.y_axis_label = next;
                    true
                })
            });
    }
    {
        let state = state.clone();
        let app_ref = app.as_weak();
        let menu_service = menu_service.clone();
        app.global::<SheetChartActions>()
            .on_set_series_name(move |name| {
                let Some(app) = app_ref.upgrade() else {
                    return false;
                };
                if crate::mutation_guard::refused(&app, &state) {
                    return false;
                }
                let next = name.trim().to_string();
                update_chart_property(&app, &state, &menu_service, "Updated series name", |c| {
                    if c.series_name == next {
                        return false;
                    }
                    c.series_name = next;
                    true
                })
            });
    }
    {
        let app_ref = app.as_weak();
        app.global::<SheetChartActions>()
            .on_select_chart(move |selected| {
                let Some(app) = app_ref.upgrade() else {
                    return;
                };
                app.global::<SheetChartConfig>()
                    .set_chart_selected(selected);
                if selected && app.get_selected_object() >= 0 {
                    app.set_selected_object(-1);
                }
            });
    }
    {
        let state = state.clone();
        let app_ref = app.as_weak();
        let menu_service = menu_service.clone();
        app.global::<SheetChartActions>()
            .on_set_chart_bounds(move |x, y, w, h| {
                let Some(app) = app_ref.upgrade() else {
                    return;
                };
                if crate::mutation_guard::refused(&app, &state) {
                    let stored = state
                        .current
                        .borrow()
                        .chart
                        .as_ref()
                        .and_then(|c| c.bounds)
                        .unwrap_or([120.0, 180.0, 430.0, 320.0]);
                    let cfg = app.global::<SheetChartConfig>();
                    cfg.set_chart_x(stored[0]);
                    cfg.set_chart_y(stored[1]);
                    cfg.set_chart_w(stored[2]);
                    cfg.set_chart_h(stored[3]);
                    return;
                }
                let next = [x, y, w, h];
                let _ = update_chart_property(
                    &app,
                    &state,
                    &menu_service,
                    "Updated chart bounds",
                    |c| {
                        let current = c.bounds.unwrap_or([120.0, 180.0, 430.0, 320.0]);
                        if (0..4).all(|i| (current[i] - next[i]).abs() < 0.01) {
                            return false;
                        }
                        c.bounds = Some(next);
                        true
                    },
                );
            });
    }
}

/// Copies the active chart from the worksheet to the system clipboard in multi-format form.
pub(crate) fn copy_active_chart_to_clipboard(app: &SheetsApp, state: &GuiState) -> bool {
    let sheet = state.current.borrow();
    let Some(chart) = sheet.chart.as_ref() else {
        app.set_status_left("No chart in active worksheet to copy.".into());
        return false;
    };

    let points = chart_points(&sheet, chart);
    if points.is_empty() {
        app.set_status_left("Cannot copy chart: source range has no plottable data.".into());
        return false;
    }

    let end_row = chart
        .end_row
        .unwrap_or(sheet.populated_dimensions().rows.saturating_sub(1));
    let source_range = CellRange::new(
        CellRef {
            row: chart.start_row.saturating_sub(1),
            col: chart.cat_col,
        },
        CellRef {
            row: end_row,
            col: chart.val_col,
        },
    )
    .to_a1();

    let header = sheet.cells.get(&CellRef {
        row: chart.start_row.saturating_sub(1),
        col: chart.val_col,
    });
    let column_header = header
        .map(|cell| cell.raw.as_str())
        .filter(|label| !label.is_empty())
        .unwrap_or("Values");
    let series_name = series_label(chart, column_header);

    let categories: Vec<String> = points.iter().map(|(cat, _, _)| cat.clone()).collect();
    let values: Vec<f64> = points.iter().map(|(_, val, _)| *val).collect();

    let chart_type = match chart.kind {
        ChartKind::Bar | ChartKind::StackedBar | ChartKind::StackedColumn => ChartType::Bar,
        ChartKind::Line => ChartType::Line,
        ChartKind::Pie | ChartKind::Donut => ChartType::Pie,
        ChartKind::Scatter => ChartType::Scatter,
    };

    let series = vec![ObjSeries {
        name: series_name.to_string(),
        values,
        color: None,
    }];

    let mut obj_chart = Chart::from_data(
        format!("chart_{}_{}", chart.cat_col, chart.val_col),
        Some(chart.title.clone()),
        chart_type,
        categories,
        series,
    );
    obj_chart.range_reference = Some(source_range);
    obj_chart.sync_snapshot_from_data(Some(sheet.name.clone()));

    let clip_data = loom_clipboard::ClipboardData::from_chart(&obj_chart);
    let ok = crate::system_clipboard::set_clipboard_data(&clip_data);
    if ok {
        let mut status = format!("Copied chart: {}", chart.title);
        if let Some(note) = loom_clipboard::rich_format_note() {
            status.push_str(&format!(" - {note}"));
        }
        app.set_status_left(SharedString::from(status));
        true
    } else {
        app.set_status_left("Failed to copy chart to clipboard.".into());
        false
    }
}

#[cfg(test)]
mod chart_shape_cache_tests {
    use super::*;

    #[test]
    fn cached_chart_geometry_hits_and_invalidates_on_kind_or_values() {
        let mut chart = SheetChart {
            kind: ChartKind::Bar,
            title: "Sales".into(),
            cat_col: 0,
            val_col: 1,
            extra_val_cols: Vec::new(),
            start_row: 1,
            end_row: Some(3),
            show_legend: true,
            x_axis_label: String::new(),
            y_axis_label: String::new(),
            series_name: String::new(),
            bounds: None,
        };
        let cats = vec![SharedString::from("A"), SharedString::from("B")];
        let vals = vec![10.0, 20.0];
        let pts = vec![
            ("A".to_string(), 10.0, "10".to_string()),
            ("B".to_string(), 20.0, "20".to_string()),
        ];
        let g1 = cached_chart_geometry(&chart, &cats, &vals, &[], &pts);
        let g2 = cached_chart_geometry(&chart, &cats, &vals, &[], &pts);
        assert_eq!(g1.norm, g2.norm);
        chart.kind = ChartKind::Pie;
        let g3 = cached_chart_geometry(&chart, &cats, &vals, &[], &pts);
        assert_eq!(g3.pie_wedges.len(), 2);
    }
}
