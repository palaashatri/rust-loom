//! Sheet JSON persistence for `.loomtable` content.
//!
//! The wire shape stays stable while serde_json provides complete escaping and
//! validation: older packages without `alignments`/`styles` still load as
//! unstyled sheets.

use std::collections::{BTreeMap, BTreeSet};

use crate::style::{CellBorders, CellStyle, FillColor};
use crate::{
    AutoFilterState, CellAlignment, CellConditionalRule, CellRange, CellRef, ConditionalOperator,
    DataValidationRule, NumberFormat, Sheet, SheetValidation, ValidationCriteria,
};
use serde::{Deserialize, Serialize};

fn is_false(value: &bool) -> bool {
    !*value
}

fn is_zero_u32(value: &u32) -> bool {
    *value == 0
}

#[derive(Debug, Serialize, Deserialize)]
struct PersistedCell {
    #[serde(rename = "ref")]
    reference: String,
    raw: String,
    /// Literal text that starts with `=` (Paste Values Only). Optional so
    /// files written before this flag existed still load.
    #[serde(default, skip_serializing_if = "is_false")]
    text: bool,
    /// Imported cached value for a formula Loom cannot evaluate. Optional
    /// (absent in older files); preserved so the fallback survives Save-As.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cached: Option<crate::CachedFormulaValue>,
}

#[derive(Debug, Serialize, Deserialize)]
struct PersistedAlignment {
    #[serde(rename = "ref")]
    reference: String,
    align: String,
}

#[derive(Debug, Serialize, Deserialize)]
struct PersistedBorders {
    #[serde(default, skip_serializing_if = "is_false")]
    top: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    right: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    bottom: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    left: bool,
}

#[derive(Debug, Serialize, Deserialize)]
struct PersistedStyle {
    #[serde(rename = "ref")]
    reference: String,
    #[serde(default)]
    bold: bool,
    #[serde(default)]
    italic: bool,
    #[serde(default)]
    underline: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    strikethrough: bool,
    #[serde(default)]
    format: Option<String>,
    /// The symbol of a `"currency"` style that is not the dollar sign. Readers
    /// that predate it ignore the key and show the dollar sign.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    currency_symbol: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    decimals: Option<u8>,
    #[serde(default, skip_serializing_if = "is_false")]
    border: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    borders: Option<PersistedBorders>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    fill: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    font_family: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    font: Option<u8>,
    /// Text colour as `#RRGGBB`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    color: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    wrap: bool,
    #[serde(default)]
    vertical_align: crate::style::VerticalAlign,
    #[serde(default)]
    indent: u8,
}

#[derive(Debug, Serialize, Deserialize)]
struct PersistedConditionalRule {
    range: String,
    operator: String,
    value: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    fill: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    color: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
struct PersistedChart {
    kind: String,
    title: String,
    cat_col: u32,
    val_col: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    extra_val_cols: Vec<u32>,
    #[serde(default = "default_chart_start_row")]
    start_row: u32,
    #[serde(default)]
    end_row: Option<u32>,
    #[serde(default = "default_chart_show_legend")]
    show_legend: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    x_axis_label: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    y_axis_label: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    series_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    bounds: Option<[f32; 4]>,
}

fn default_chart_start_row() -> u32 {
    1
}

fn default_chart_show_legend() -> bool {
    true
}

fn default_opacity() -> u8 {
    100
}

fn is_default_opacity(v: &u8) -> bool {
    *v == 100
}

fn default_stroke_width() -> u8 {
    1
}

fn is_default_stroke(v: &u8) -> bool {
    *v == 1
}

fn is_zero_i16(v: &i16) -> bool {
    *v == 0
}

#[derive(Debug, Serialize, Deserialize)]
struct PersistedObject {
    kind: String,
    row: u32,
    col: u32,
    width: u32,
    height: u32,
    label: String,
    path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    asset: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    fill: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    shape_variant: Option<String>,
    #[serde(default, skip_serializing_if = "is_zero_i16")]
    rotation_deg: i16,
    #[serde(
        default = "default_stroke_width",
        skip_serializing_if = "is_default_stroke"
    )]
    stroke_width: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    stroke_color: Option<String>,
    #[serde(
        default = "default_opacity",
        skip_serializing_if = "is_default_opacity"
    )]
    opacity: u8,
}

#[derive(Debug, Serialize, Deserialize)]
struct PersistedAutoFilter {
    #[serde(default)]
    enabled: bool,
    #[serde(default)]
    header_row: u32,
    #[serde(default)]
    column_filters: BTreeMap<String, Vec<String>>,
}

#[derive(Debug, Serialize, Deserialize)]
struct PersistedValidation {
    range: String,
    kind: String,
    #[serde(default)]
    items: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    source_range: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    min_i64: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    max_i64: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    min_f64: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    max_f64: Option<f64>,
    #[serde(default)]
    allow_blank: bool,
    #[serde(default)]
    error_message: String,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct PersistedAnnotations {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    hyperlinks: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    notes: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    data_bars: Vec<crate::conditional_format::DataBarRule>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    color_scales: Vec<crate::conditional_format::ColorScaleRule>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    print_area: Option<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    print_header: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    print_footer: String,
}

#[derive(Debug, Serialize, Deserialize)]
struct PersistedSheet {
    name: String,
    cells: Vec<PersistedCell>,
    #[serde(default)]
    alignments: Vec<PersistedAlignment>,
    #[serde(default)]
    styles: Vec<PersistedStyle>,
    #[serde(default)]
    col_widths: BTreeMap<String, f32>,
    #[serde(default)]
    row_heights: BTreeMap<String, f32>,
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    freeze_rows: u32,
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    freeze_cols: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    chart: Option<PersistedChart>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    objects: Vec<PersistedObject>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    auto_filter: Option<PersistedAutoFilter>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    hidden_rows: Vec<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    category_hidden_rows: Vec<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    hidden_cols: Vec<u32>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    named_ranges: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    validations: Vec<PersistedValidation>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    merges: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    conditional_rules: Vec<PersistedConditionalRule>,
    #[serde(default)]
    annotations: PersistedAnnotations,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    tables: Vec<crate::SheetTable>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    tab_color: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    cell_controls: BTreeMap<String, crate::CellControlKind>,
    #[serde(default)]
    categories: crate::CategoryConfig,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    sort_rules: Vec<crate::SortRule>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    filter_conditions: Vec<crate::FilterCondition>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pivots: Vec<crate::PivotDefinition>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    slicers: Vec<crate::SlicerDef>,
}

#[derive(Debug, Serialize, Deserialize)]
struct PersistedWorkbook {
    #[serde(default)]
    version: Option<u32>,
    #[serde(default)]
    active: usize,
    sheets: Vec<PersistedSheet>,
}

fn alignment_as_str(align: CellAlignment) -> &'static str {
    match align {
        CellAlignment::General => "general",
        CellAlignment::Left => "left",
        CellAlignment::Center => "center",
        CellAlignment::Right => "right",
    }
}

fn number_format_as_str(format: NumberFormat) -> &'static str {
    match format {
        NumberFormat::General => "general",
        NumberFormat::Currency => "currency",
        NumberFormat::CurrencyEuro => "currency-eur",
        NumberFormat::CurrencyPound => "currency-gbp",
        NumberFormat::Percentage => "percentage",
        NumberFormat::Number => "number",
        NumberFormat::Scientific => "scientific",
        NumberFormat::DateIso => "date-iso",
        NumberFormat::Time => "time",
        NumberFormat::PlainText => "plain-text",
    }
}

impl From<&Sheet> for PersistedSheet {
    fn from(sheet: &Sheet) -> Self {
        Self {
            name: sheet.name.clone(),
            cells: sheet
                .cells
                .iter()
                .map(|(reference, cell)| PersistedCell {
                    reference: reference.to_a1(),
                    raw: cell.raw.clone(),
                    text: cell.text,
                    cached: cell.cached_value.clone(),
                })
                .collect(),
            alignments: sheet
                .alignments
                .iter()
                .filter(|(_, alignment)| **alignment != CellAlignment::General)
                .map(|(reference, alignment)| PersistedAlignment {
                    reference: reference.to_a1(),
                    align: alignment_as_str(*alignment).to_string(),
                })
                .collect(),
            styles: sheet
                .styles
                .iter()
                .filter(|(_, style)| !style.is_default())
                .map(|(reference, style)| PersistedStyle {
                    reference: reference.to_a1(),
                    bold: style.bold,
                    italic: style.italic,
                    underline: style.underline,
                    strikethrough: style.strikethrough,
                    format: Some(persisted_format(style.number_format).0.to_string()),
                    currency_symbol: persisted_format(style.number_format).1,
                    decimals: style.decimal_places,
                    border: style.borders.all(),
                    borders: (style.borders.any() && !style.borders.all()).then_some(
                        PersistedBorders {
                            top: style.borders.top,
                            right: style.borders.right,
                            bottom: style.borders.bottom,
                            left: style.borders.left,
                        },
                    ),
                    fill: (style.fill != crate::style::FillColor::None)
                        .then(|| style.fill.as_str().to_string()),
                    font_family: style.font_family.clone(),
                    font: style.font_size,
                    color: style
                        .text_color
                        .map(|rgb| format!("#{:06X}", rgb & 0x00FF_FFFF)),
                    wrap: style.wrap,
                    vertical_align: style.vertical_align,
                    indent: style.indent,
                })
                .collect(),
            col_widths: sheet
                .col_widths
                .iter()
                .map(|(index, width)| (index.to_string(), *width))
                .collect(),
            row_heights: sheet
                .row_heights
                .iter()
                .map(|(index, height)| (index.to_string(), *height))
                .collect(),
            freeze_rows: sheet.freeze_rows,
            freeze_cols: sheet.freeze_cols,
            chart: sheet.chart.as_ref().map(|chart| PersistedChart {
                kind: chart.kind.as_str().to_string(),
                title: chart.title.clone(),
                cat_col: chart.cat_col,
                val_col: chart.val_col,
                extra_val_cols: chart.extra_val_cols.clone(),
                start_row: chart.start_row,
                end_row: chart.end_row,
                show_legend: chart.show_legend,
                x_axis_label: chart.x_axis_label.clone(),
                y_axis_label: chart.y_axis_label.clone(),
                series_name: chart.series_name.clone(),
                bounds: chart.bounds,
            }),
            objects: sheet
                .objects
                .iter()
                .map(|object| PersistedObject {
                    kind: object.kind.as_str().to_string(),
                    row: object.anchor.row,
                    col: object.anchor.col,
                    width: object.width,
                    height: object.height,
                    label: object.label.clone(),
                    path: object.path.clone(),
                    asset: object.asset.clone(),
                    fill: Some(object.fill.as_str().to_string()),
                    shape_variant: Some(object.shape_variant.as_str().to_string()),
                    rotation_deg: object.rotation_deg,
                    stroke_width: object.stroke_width,
                    stroke_color: object
                        .stroke_color
                        .map(|rgb| format!("#{:06X}", rgb & 0x00FF_FFFF)),
                    opacity: object.opacity,
                })
                .collect(),
            auto_filter: (sheet.auto_filter.enabled
                || !sheet.auto_filter.column_filters.is_empty())
            .then(|| PersistedAutoFilter {
                enabled: sheet.auto_filter.enabled,
                header_row: sheet.auto_filter.header_row,
                column_filters: sheet
                    .auto_filter
                    .column_filters
                    .iter()
                    .map(|(col, vals)| (col.to_string(), vals.iter().cloned().collect()))
                    .collect(),
            }),
            hidden_rows: sheet.hidden_rows.iter().copied().collect(),
            category_hidden_rows: sheet.category_hidden_rows.iter().copied().collect(),
            hidden_cols: sheet.hidden_cols.iter().copied().collect(),
            named_ranges: sheet
                .named_ranges
                .iter()
                .map(|(name, range)| (name.clone(), range.to_a1()))
                .collect(),
            validations: sheet
                .validations
                .iter()
                .map(|v| match &v.rule.criteria {
                    ValidationCriteria::List(items) => PersistedValidation {
                        range: v.range.to_a1(),
                        kind: "list".to_string(),
                        items: items.clone(),
                        source_range: None,
                        min_i64: None,
                        max_i64: None,
                        min_f64: None,
                        max_f64: None,
                        allow_blank: v.rule.allow_blank,
                        error_message: v.rule.error_message.clone(),
                    },
                    ValidationCriteria::RangeList(src) => PersistedValidation {
                        range: v.range.to_a1(),
                        kind: "range-list".to_string(),
                        items: Vec::new(),
                        source_range: Some(src.to_a1()),
                        min_i64: None,
                        max_i64: None,
                        min_f64: None,
                        max_f64: None,
                        allow_blank: v.rule.allow_blank,
                        error_message: v.rule.error_message.clone(),
                    },
                    ValidationCriteria::WholeNumberBetween(min, max) => PersistedValidation {
                        range: v.range.to_a1(),
                        kind: "whole".to_string(),
                        items: Vec::new(),
                        source_range: None,
                        min_i64: Some(*min),
                        max_i64: Some(*max),
                        min_f64: None,
                        max_f64: None,
                        allow_blank: v.rule.allow_blank,
                        error_message: v.rule.error_message.clone(),
                    },
                    ValidationCriteria::DecimalBetween(min, max) => PersistedValidation {
                        range: v.range.to_a1(),
                        kind: "decimal".to_string(),
                        items: Vec::new(),
                        source_range: None,
                        min_i64: None,
                        max_i64: None,
                        min_f64: Some(*min),
                        max_f64: Some(*max),
                        allow_blank: v.rule.allow_blank,
                        error_message: v.rule.error_message.clone(),
                    },
                    ValidationCriteria::TextLengthBetween(min, max) => PersistedValidation {
                        range: v.range.to_a1(),
                        kind: "text-len".to_string(),
                        items: Vec::new(),
                        source_range: None,
                        min_i64: Some(*min as i64),
                        max_i64: Some(*max as i64),
                        min_f64: None,
                        max_f64: None,
                        allow_blank: v.rule.allow_blank,
                        error_message: v.rule.error_message.clone(),
                    },
                })
                .collect(),
            merges: sheet
                .merged_ranges
                .iter()
                .map(|range| range.to_a1())
                .collect(),
            annotations: PersistedAnnotations {
                hyperlinks: sheet
                    .annotations
                    .hyperlinks
                    .iter()
                    .map(|(k, v)| (k.to_a1(), v.clone()))
                    .collect(),
                notes: sheet
                    .annotations
                    .notes
                    .iter()
                    .map(|(k, v)| (k.to_a1(), v.clone()))
                    .collect(),
                data_bars: sheet.annotations.data_bars.clone(),
                color_scales: sheet.annotations.color_scales.clone(),
                print_area: sheet.annotations.print_area.map(|r| r.to_a1()),
                print_header: sheet.annotations.print_header.clone(),
                print_footer: sheet.annotations.print_footer.clone(),
            },
            conditional_rules: sheet
                .conditional_rules
                .iter()
                .map(|rule| PersistedConditionalRule {
                    range: rule.range.to_a1(),
                    operator: rule.operator.as_str().to_string(),
                    value: rule.value.clone(),
                    fill: (rule.fill != FillColor::None).then(|| rule.fill.as_str().to_string()),
                    color: rule
                        .text_color
                        .map(|rgb| format!("#{:06X}", rgb & 0x00FF_FFFF)),
                })
                .collect(),
            tables: sheet.tables.clone(),
            tab_color: sheet.tab_color.clone(),
            cell_controls: sheet
                .cell_controls
                .iter()
                .map(|(k, v)| (k.to_a1(), v.clone()))
                .collect(),
            categories: sheet.categories.clone(),
            sort_rules: sheet.sort_rules.clone(),
            filter_conditions: sheet.filter_conditions.clone(),
            pivots: sheet.pivots.clone(),
            slicers: sheet.slicers.clone(),
        }
    }
}

/// Serialize a sheet to the `.loomtable` content JSON with a standards-compliant encoder.
pub fn sheet_to_json(sheet: &Sheet) -> String {
    serde_json::to_string(&PersistedSheet::from(sheet)).expect("sheet model is JSON serializable")
}

fn parse_alignment(raw: &str) -> Result<CellAlignment, String> {
    match raw {
        "general" => Ok(CellAlignment::General),
        "left" => Ok(CellAlignment::Left),
        "center" => Ok(CellAlignment::Center),
        "right" => Ok(CellAlignment::Right),
        other => Err(format!("unknown cell alignment {other:?}")),
    }
}

/// The format name and currency symbol written for a style. Euro and pound
/// are written as the `"currency"` name with their symbol, the one form
/// every earlier reader accepts, so a save never fails on an older build.
fn persisted_format(format: NumberFormat) -> (&'static str, Option<String>) {
    match format {
        NumberFormat::CurrencyEuro | NumberFormat::CurrencyPound => {
            ("currency", Some(format.currency_symbol().to_string()))
        }
        other => (number_format_as_str(other), None),
    }
}

/// Read a style's format; `"currency"` takes euro or pound from its symbol.
/// The earlier names `currency-eur` and `currency-gbp` still read.
fn parse_stored_format(raw: Option<&str>, symbol: Option<&str>) -> Result<NumberFormat, String> {
    match (raw, symbol) {
        (Some("currency"), Some("€")) => Ok(NumberFormat::CurrencyEuro),
        (Some("currency"), Some("£")) => Ok(NumberFormat::CurrencyPound),
        _ => parse_number_format(raw),
    }
}

fn parse_number_format(raw: Option<&str>) -> Result<NumberFormat, String> {
    match raw.unwrap_or("general") {
        "general" => Ok(NumberFormat::General),
        "currency" => Ok(NumberFormat::Currency),
        "currency-eur" => Ok(NumberFormat::CurrencyEuro),
        "currency-gbp" => Ok(NumberFormat::CurrencyPound),
        "percentage" => Ok(NumberFormat::Percentage),
        "number" => Ok(NumberFormat::Number),
        "scientific" => Ok(NumberFormat::Scientific),
        "date-iso" => Ok(NumberFormat::DateIso),
        "time" => Ok(NumberFormat::Time),
        "plain-text" => Ok(NumberFormat::PlainText),
        other => Err(format!("unknown number format {other:?}")),
    }
}

/// Reads a saved `#RRGGBB` text colour; a malformed value is an error rather
/// than silently dropping the colour.
fn parse_text_color(raw: Option<&str>) -> Result<Option<u32>, String> {
    let Some(raw) = raw else { return Ok(None) };
    let hex = raw.strip_prefix('#').unwrap_or(raw);
    if hex.len() != 6 {
        return Err(format!("invalid text color {raw:?}"));
    }
    u32::from_str_radix(hex, 16)
        .map(Some)
        .map_err(|_| format!("invalid text color {raw:?}"))
}

fn parse_fill(raw: Option<&str>) -> Result<crate::style::FillColor, String> {
    match raw.unwrap_or("none") {
        "none" => Ok(crate::style::FillColor::None),
        "red" => Ok(crate::style::FillColor::Red),
        "orange" => Ok(crate::style::FillColor::Orange),
        "yellow" => Ok(crate::style::FillColor::Yellow),
        "green" => Ok(crate::style::FillColor::Green),
        "blue" => Ok(crate::style::FillColor::Blue),
        "purple" => Ok(crate::style::FillColor::Purple),
        "gray" | "grey" => Ok(crate::style::FillColor::Gray),
        other => Err(format!("unknown fill color {other:?}")),
    }
}

fn parse_chart_kind(raw: &str) -> Result<crate::ChartKind, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "bar" => Ok(crate::ChartKind::Bar),
        "line" => Ok(crate::ChartKind::Line),
        "pie" => Ok(crate::ChartKind::Pie),
        "scatter" => Ok(crate::ChartKind::Scatter),
        "donut" | "doughnut" => Ok(crate::ChartKind::Donut),
        "stacked-bar" | "stacked_bar" => Ok(crate::ChartKind::StackedBar),
        "stacked-column" | "stacked_column" => Ok(crate::ChartKind::StackedColumn),
        other => Err(format!("unknown chart kind {other:?}")),
    }
}

fn decode_dimension_map(
    values: BTreeMap<String, f32>,
    label: &str,
) -> Result<BTreeMap<u32, f32>, String> {
    values
        .into_iter()
        .map(|(raw_index, value)| {
            let index = raw_index
                .parse::<u32>()
                .map_err(|_| format!("{label} index {raw_index:?} is not a u32"))?;
            if !value.is_finite() || value <= 0.0 {
                return Err(format!("{label} {raw_index} must be finite and positive"));
            }
            Ok((index, value))
        })
        .collect()
}

fn decode_sheet(raw: PersistedSheet) -> Result<Sheet, String> {
    let mut sheet = Sheet::new(&raw.name);
    for cell in raw.cells {
        let reference = CellRef::parse(&cell.reference)
            .ok_or_else(|| format!("invalid cell reference {:?}", cell.reference))?;
        if sheet
            .cells
            .insert(
                reference,
                crate::Cell {
                    raw: cell.raw,
                    text: cell.text,
                    cached_value: cell.cached,
                },
            )
            .is_some()
        {
            return Err(format!("duplicate cell reference {:?}", cell.reference));
        }
    }
    for alignment in raw.alignments {
        let reference = CellRef::parse(&alignment.reference)
            .ok_or_else(|| format!("invalid alignment reference {:?}", alignment.reference))?;
        let value = parse_alignment(&alignment.align)?;
        if sheet.alignments.insert(reference, value).is_some() {
            return Err(format!(
                "duplicate alignment reference {:?}",
                alignment.reference
            ));
        }
    }
    for style in raw.styles {
        let reference = CellRef::parse(&style.reference)
            .ok_or_else(|| format!("invalid style reference {:?}", style.reference))?;
        let borders = match style.borders {
            Some(b) => CellBorders {
                top: b.top,
                right: b.right,
                bottom: b.bottom,
                left: b.left,
            },
            None if style.border => CellBorders::ALL,
            None => CellBorders::NONE,
        };
        let value = CellStyle {
            bold: style.bold,
            italic: style.italic,
            underline: style.underline,
            strikethrough: style.strikethrough,
            number_format: parse_stored_format(
                style.format.as_deref(),
                style.currency_symbol.as_deref(),
            )?,
            decimal_places: style.decimals,
            borders,
            fill: parse_fill(style.fill.as_deref())?,
            font_family: style.font_family.filter(|f| !f.trim().is_empty()),
            font_size: style.font,
            text_color: parse_text_color(style.color.as_deref())?,
            wrap: style.wrap,
            vertical_align: style.vertical_align,
            indent: style.indent,
        };
        if sheet.styles.insert(reference, value).is_some() {
            return Err(format!("duplicate style reference {:?}", style.reference));
        }
    }
    sheet.col_widths = decode_dimension_map(raw.col_widths, "column width")?;
    sheet.row_heights = decode_dimension_map(raw.row_heights, "row height")?;
    sheet.freeze_rows = raw.freeze_rows;
    sheet.freeze_cols = raw.freeze_cols;
    sheet.chart = raw
        .chart
        .map(|chart| -> Result<crate::SheetChart, String> {
            Ok(crate::SheetChart {
                kind: parse_chart_kind(&chart.kind)?,
                title: chart.title,
                cat_col: chart.cat_col,
                val_col: chart.val_col,
                extra_val_cols: chart.extra_val_cols,
                start_row: chart.start_row,
                end_row: chart.end_row,
                show_legend: chart.show_legend,
                x_axis_label: chart.x_axis_label,
                y_axis_label: chart.y_axis_label,
                series_name: chart.series_name,
                bounds: chart.bounds,
            })
        })
        .transpose()?;
    sheet.objects = raw
        .objects
        .into_iter()
        .map(|object| {
            let kind = crate::SheetObjectKind::parse(&object.kind)
                .ok_or_else(|| format!("unknown sheet object kind {:?}", object.kind))?;
            if object.width == 0 || object.height == 0 {
                return Err(format!(
                    "sheet object {:?} has zero dimensions",
                    object.label
                ));
            }
            let shape_variant = object
                .shape_variant
                .as_deref()
                .map(crate::ShapeVariant::parse)
                .unwrap_or_default();
            let stroke_color = parse_text_color(object.stroke_color.as_deref())?;
            Ok(crate::SheetObject {
                kind,
                anchor: CellRef {
                    row: object.row,
                    col: object.col,
                },
                width: object.width,
                height: object.height,
                label: object.label,
                path: object.path,
                embedded: None,
                asset: object.asset,
                fill: parse_fill(object.fill.as_deref())?,
                shape_variant,
                rotation_deg: object.rotation_deg.clamp(-360, 360),
                stroke_width: object.stroke_width.min(12),
                stroke_color,
                opacity: object.opacity.min(100),
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    if let Some(af) = raw.auto_filter {
        let mut column_filters = BTreeMap::new();
        for (col_str, vals) in af.column_filters {
            let col = col_str
                .parse::<u32>()
                .map_err(|_| format!("invalid auto_filter column {col_str:?}"))?;
            column_filters.insert(col, vals.into_iter().collect::<BTreeSet<String>>());
        }
        sheet.auto_filter = AutoFilterState {
            enabled: af.enabled,
            header_row: af.header_row,
            column_filters,
        };
    }
    sheet.hidden_rows = raw.hidden_rows.into_iter().collect();
    sheet.category_hidden_rows = raw.category_hidden_rows.into_iter().collect();
    sheet.hidden_cols = raw.hidden_cols.into_iter().collect();
    for (name, range_a1) in raw.named_ranges {
        let range = CellRange::parse(&range_a1)
            .ok_or_else(|| format!("invalid named range target {range_a1:?}"))?;
        sheet.set_named_range(&name, range)?;
    }
    for v in raw.validations {
        let range = CellRange::parse(&v.range)
            .ok_or_else(|| format!("invalid validation range {:?}", v.range))?;
        let criteria = match v.kind.as_str() {
            "list" => ValidationCriteria::List(v.items),
            "range-list" => {
                let src_a1 = v.source_range.unwrap_or_default();
                let src = CellRange::parse(&src_a1)
                    .ok_or_else(|| format!("invalid validation source range {src_a1:?}"))?;
                ValidationCriteria::RangeList(src)
            }
            "whole" => ValidationCriteria::WholeNumberBetween(
                v.min_i64.unwrap_or(i64::MIN),
                v.max_i64.unwrap_or(i64::MAX),
            ),
            "decimal" => ValidationCriteria::DecimalBetween(
                v.min_f64.unwrap_or(f64::NEG_INFINITY),
                v.max_f64.unwrap_or(f64::INFINITY),
            ),
            "text-len" => ValidationCriteria::TextLengthBetween(
                v.min_i64.unwrap_or(0).max(0) as usize,
                v.max_i64.unwrap_or(u32::MAX as i64).max(0) as usize,
            ),
            other => return Err(format!("unknown validation kind {other:?}")),
        };
        let mut rule = DataValidationRule::new(criteria, v.error_message);
        rule.allow_blank = v.allow_blank;
        sheet.validations.push(SheetValidation { range, rule });
    }
    for merge in raw.merges {
        let range =
            CellRange::parse(&merge).ok_or_else(|| format!("invalid merge range {merge:?}"))?;
        if range.start == range.end {
            return Err(format!("invalid single-cell merge range {merge:?}"));
        }
        if sheet
            .merged_ranges
            .iter()
            .any(|existing| existing.intersects(range))
        {
            return Err(format!("overlapping merge range {merge:?}"));
        }
        if let Some((&cell, _)) = sheet.cells.iter().find(|(&cell, cell_data)| {
            cell != range.start && range.contains(cell) && !cell_data.raw.is_empty()
        }) {
            return Err(format!(
                "merge range {merge:?} covers non-empty cell {}",
                cell.to_a1()
            ));
        }
        sheet.merged_ranges.push(range);
    }
    sheet
        .merged_ranges
        .sort_by_key(|r| (r.start.row, r.start.col, r.end.row, r.end.col));
    for rule in raw.conditional_rules {
        let range = CellRange::parse(&rule.range)
            .ok_or_else(|| format!("invalid conditional range {:?}", rule.range))?;
        let operator = ConditionalOperator::parse(&rule.operator)
            .ok_or_else(|| format!("unknown conditional operator {:?}", rule.operator))?;
        let fill = parse_fill(rule.fill.as_deref())?;
        let text_color = parse_text_color(rule.color.as_deref())?;
        sheet.add_conditional_rule(CellConditionalRule {
            range,
            operator,
            value: rule.value,
            fill,
            text_color,
        });
    }
    sheet.tables = raw.tables;
    sheet.tab_color = raw.tab_color;
    for (cell_a1, ctrl) in raw.cell_controls {
        if let Some(cell) = CellRef::parse(&cell_a1) {
            sheet.cell_controls.insert(cell, ctrl);
        }
    }
    sheet.categories = raw.categories;
    sheet.sort_rules = raw.sort_rules;
    sheet.filter_conditions = raw.filter_conditions;
    sheet.pivots = raw.pivots;
    for pivot in &mut sheet.pivots {
        if pivot.last_output_range.is_some() && pivot.last_output_sheet.is_none() {
            pivot.last_output_sheet = Some(sheet.name.clone());
        }
    }
    sheet.slicers = raw.slicers;
    for (k, v) in raw.annotations.hyperlinks {
        if let Some(cell) = CellRef::parse(&k) {
            sheet.annotations.hyperlinks.insert(cell, v);
        }
    }
    for (k, v) in raw.annotations.notes {
        if let Some(cell) = CellRef::parse(&k) {
            sheet.annotations.notes.insert(cell, v);
        }
    }
    sheet.annotations.data_bars = raw.annotations.data_bars;
    sheet.annotations.color_scales = raw.annotations.color_scales;
    sheet.annotations.print_area = raw
        .annotations
        .print_area
        .as_deref()
        .and_then(CellRange::parse);
    sheet.annotations.print_header = raw.annotations.print_header;
    sheet.annotations.print_footer = raw.annotations.print_footer;
    Ok(sheet)
}

/// Parse sheet JSON back using a complete JSON decoder.
pub fn sheet_from_json(s: &str) -> Result<Sheet, String> {
    let raw: PersistedSheet = serde_json::from_str(s).map_err(|error| error.to_string())?;
    decode_sheet(raw)
}

/// A multi-sheet workbook file: ordered sheets plus the active tab index.
#[derive(Debug, Clone)]
pub struct WorkbookFile {
    /// Sheets in tab order; always at least one.
    pub sheets: Vec<Sheet>,
    /// Active tab clamped to `sheets` on load.
    pub active: usize,
}

thread_local! {
    static WORKBOOK_SERIALIZATIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Whole-workbook serializations run on this thread. Regression tests read it
/// to show that an edit, an undo, or a redo does not serialize the workbook.
pub fn workbook_serializations_on_this_thread() -> usize {
    WORKBOOK_SERIALIZATIONS.with(std::cell::Cell::get)
}

/// Serialize a workbook (all tabs + active index) to `.loomtable` content.
pub fn workbook_to_json(sheets: &[Sheet], active: usize) -> String {
    WORKBOOK_SERIALIZATIONS.with(|count| count.set(count.get() + 1));
    let payload = PersistedWorkbook {
        version: Some(1),
        active: active.min(sheets.len().saturating_sub(1)),
        sheets: sheets.iter().map(PersistedSheet::from).collect(),
    };
    serde_json::to_string(&payload).expect("workbook model is JSON serializable")
}

/// Whether two workbook states would save the same content. This agrees with
/// comparing [`workbook_to_json`] output, but it never serializes the cells:
/// each cell map is compared by its digest, and only the small per-sheet layout
/// (name, sizes, freeze, chart, objects) is serialized.
pub fn workbook_states_match(
    left: &[Sheet],
    left_active: usize,
    right: &[Sheet],
    right_active: usize,
) -> bool {
    left.len() == right.len()
        && left_active.min(left.len().saturating_sub(1))
            == right_active.min(right.len().saturating_sub(1))
        && left.iter().zip(right).all(|(a, b)| {
            a.cells.digest() == b.cells.digest()
                && a.styles.digest() == b.styles.digest()
                && a.alignments.digest() == b.alignments.digest()
                && layout_json(a) == layout_json(b)
        })
}

/// The saved form of a sheet without its cell maps, which are compared by digest.
fn layout_json(sheet: &Sheet) -> String {
    let layout = Sheet {
        cells: crate::BandedMap::new(),
        alignments: crate::BandedMap::new(),
        styles: crate::BandedMap::new(),
        ..sheet.clone()
    };
    serde_json::to_string(&PersistedSheet::from(&layout))
        .expect("sheet layout is JSON serializable")
}

#[cfg(test)]
#[path = "persistence_match_tests.rs"]
mod match_tests;

/// Parse workbook JSON back; unknown trailing keys are ignored.
pub fn workbook_from_json(s: &str) -> Result<WorkbookFile, String> {
    let payload: PersistedWorkbook = serde_json::from_str(s).map_err(|error| error.to_string())?;
    if let Some(version) = payload.version {
        if version != 1 {
            return Err(format!("unsupported workbook JSON version {version}"));
        }
    }
    let sheets = payload
        .sheets
        .into_iter()
        .map(decode_sheet)
        .collect::<Result<Vec<_>, String>>()?;
    if sheets.is_empty() {
        return Err("workbook must contain at least one sheet".to_string());
    }
    let active = payload.active.min(sheets.len() - 1);
    Ok(WorkbookFile { sheets, active })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::evaluate;

    #[test]
    fn literal_text_starting_with_equals_survives_save_and_reload() {
        // Paste Values Only can produce text such as `=1+1`. It must stay
        // text through persistence instead of reloading as a formula.
        let mut sheet = Sheet::new("values");
        let a1 = CellRef::parse("A1").unwrap();
        sheet.set_literal(a1, "=1+1");
        let json = sheet_to_json(&sheet);
        assert!(json.contains("\"text\":true"), "{json}");
        let back = sheet_from_json(&json).unwrap();
        assert_eq!(back.raw(a1), Some("=1+1"));
        assert_eq!(
            evaluate(&back).get(&a1).map(|value| value.display()),
            Some("=1+1".to_string()),
            "reloaded cell must not evaluate as a formula"
        );

        // Older files have no `text` flag and keep formula semantics.
        let legacy = r#"{"name":"s","cells":[{"ref":"A1","raw":"=1+1"}]}"#;
        let legacy = sheet_from_json(legacy).unwrap();
        assert_eq!(
            evaluate(&legacy).get(&a1).map(|value| value.display()),
            Some("2".to_string())
        );
    }

    #[test]
    fn a_malformed_text_colour_is_an_error_not_a_dropped_colour() {
        let json = r##"{"name":"s","cells":[],"styles":[{"ref":"A1","color":"#12"}]}"##;
        let error = sheet_from_json(json).unwrap_err();
        assert!(error.contains("text color"), "{error}");
    }

    #[test]
    fn json_roundtrip_preserves_cached_formula_values() {
        let mut sheet = Sheet::new("cached");
        let a1 = CellRef::parse("A1").unwrap();
        let b1 = CellRef::parse("B1").unwrap();
        sheet.cells.insert(
            a1,
            crate::Cell::with_cached_value(
                "=WEBSERVICE(\"https://example.com\")",
                crate::CachedFormulaValue::Text("cached-ok".into()),
            ),
        );
        sheet.cells.insert(
            b1,
            crate::Cell::with_cached_value(
                "=IMPORTDATA(\"x\")",
                crate::CachedFormulaValue::NumberBits(42.5f64.to_bits()),
            ),
        );
        let json = sheet_to_json(&sheet);
        assert!(json.contains("cached"), "cached values serialized: {json}");
        let back = sheet_from_json(&json).unwrap();
        assert_eq!(
            back.cells.get(&a1).and_then(|c| c.cached_value.as_ref()),
            Some(&crate::CachedFormulaValue::Text("cached-ok".into()))
        );
        assert_eq!(
            back.cells.get(&b1).and_then(|c| c.cached_value.as_ref()),
            Some(&crate::CachedFormulaValue::NumberBits(42.5f64.to_bits()))
        );
        // And the restored fallback still evaluates (full-workbook path).
        let vals = crate::evaluate(&back);
        assert_eq!(vals.get(&a1), Some(&crate::Value::Text("cached-ok".into())));
        assert_eq!(vals.get(&b1), Some(&crate::Value::Number(42.5)));
    }

    #[test]
    fn json_roundtrip_preserves_alignments_and_styles() {
        let mut sheet = Sheet::new("styled");
        sheet.set_str("A1", "1234.5");
        sheet.set_str("B1", "0.125");
        let a1 = CellRef::parse("A1").unwrap();
        let b1 = CellRef::parse("B1").unwrap();
        sheet.set_cell_alignment(a1, crate::CellAlignment::Center);
        sheet.set_cell_style(
            a1,
            CellStyle {
                bold: true,
                italic: false,
                underline: true,
                strikethrough: false,
                number_format: NumberFormat::Currency,
                decimal_places: Some(0),
                borders: CellBorders::NONE,
                fill: crate::style::FillColor::None,
                font_size: None,
                text_color: None,
                wrap: false,
                ..Default::default()
            },
        );
        sheet.set_cell_style(
            b1,
            CellStyle {
                bold: false,
                italic: true,
                underline: false,
                strikethrough: true,
                number_format: NumberFormat::Percentage,
                decimal_places: Some(2),
                borders: CellBorders::ALL,
                fill: crate::style::FillColor::Blue,
                font_size: Some(18),
                text_color: Some(0x00C0_3A2B),
                wrap: true,
                ..Default::default()
            },
        );
        let json = sheet_to_json(&sheet);
        let back = sheet_from_json(&json).unwrap();
        assert_eq!(back.cell_alignment(a1), crate::CellAlignment::Center);
        let back_a1 = back.cell_style(a1);
        assert!(back_a1.bold);
        assert!(back_a1.underline);
        assert!(!back_a1.italic);
        assert!(!back_a1.strikethrough);
        assert_eq!(back_a1.number_format, NumberFormat::Currency);
        assert_eq!(back_a1.decimal_places, Some(0));
        let back_b1 = back.cell_style(b1);
        assert!(back_b1.italic);
        assert!(back_b1.strikethrough);
        assert_eq!(back_b1.number_format, NumberFormat::Percentage);
        assert_eq!(back_b1.decimal_places, Some(2));
        assert!(back_b1.borders.all());
        assert_eq!(back_b1.fill, crate::style::FillColor::Blue);
        assert_eq!(back_b1.font_size, Some(18));
        assert_eq!(back_b1.text_color, Some(0x00C0_3A2B));
        assert!(back_b1.wrap);
        assert_eq!(back_a1.text_color, None);
        assert!(!back_a1.wrap);
        assert!(
            json.contains("#C03A2B"),
            "the colour is saved as readable hex"
        );
        let legacy = r#"{"name":"old","cells":[],"col_widths":{},"row_heights":{}}"#;
        let legacy_sheet = sheet_from_json(legacy).unwrap();
        assert_eq!(
            legacy_sheet.cell_alignment(a1),
            crate::CellAlignment::General
        );
        assert!(legacy_sheet.cell_style(a1).is_default());
        let vals = evaluate(&back);
        assert!(vals.contains_key(&a1));
    }

    #[test]
    fn json_roundtrip_preserves_freeze_panes() {
        let mut sheet = Sheet::new("frozen");
        sheet.set_str("A1", "H");
        sheet.freeze_panes(2, 1);
        let json = sheet_to_json(&sheet);
        let back = sheet_from_json(&json).unwrap();
        assert_eq!(back.freeze_rows, 2);
        assert_eq!(back.freeze_cols, 1);

        let plain = Sheet::new("plain");
        let plain_json = sheet_to_json(&plain);
        assert!(!plain_json.contains("freeze_rows"));
        let plain_back = sheet_from_json(&plain_json).unwrap();
        assert_eq!(plain_back.freeze_rows, 0);
        assert_eq!(plain_back.freeze_cols, 0);
    }

    #[test]
    fn workbook_roundtrip_preserves_all_tabs_and_active_index() {
        let mut first = Sheet::new("First");
        first.set_str("A1", "1");
        first.set_str("B1", "=A1+1");
        first.freeze_panes(1, 0);
        let mut second = Sheet::new("Second");
        second.set_str("A1", "text with {braces} and \"quotes\"");
        second.set_cell_alignment(CellRef::parse("A1").unwrap(), crate::CellAlignment::Right);
        let third = Sheet::new("Third");

        let json = workbook_to_json(&[first, second, third], 2);
        let back = workbook_from_json(&json).unwrap();
        assert_eq!(back.sheets.len(), 3);
        assert_eq!(back.active, 2);
        assert_eq!(back.sheets[0].name, "First");
        assert_eq!(
            back.sheets[0].raw(CellRef::parse("B1").unwrap()),
            Some("=A1+1")
        );
        assert_eq!(back.sheets[0].freeze_rows, 1);
        assert_eq!(back.sheets[1].name, "Second");
        assert_eq!(
            back.sheets[1].raw(CellRef::parse("A1").unwrap()),
            Some("text with {braces} and \"quotes\"")
        );
        assert_eq!(
            back.sheets[1].cell_alignment(CellRef::parse("A1").unwrap()),
            crate::CellAlignment::Right
        );
        assert_eq!(back.sheets[2].name, "Third");
        let vals = evaluate(&back.sheets[0]);
        assert_eq!(
            vals.get(&CellRef::parse("B1").unwrap()),
            Some(&crate::Value::Number(2.0))
        );
    }

    #[test]
    fn workbook_load_rejects_empty_and_clamps_active() {
        assert!(workbook_from_json("{\"version\":1,\"active\":0,\"sheets\":[]}").is_err());
        assert!(workbook_from_json("{\"version\":1}").is_err());
        let json = workbook_to_json(&[Sheet::new("Only")], 7);
        let back = workbook_from_json(&json).unwrap();
        assert_eq!(back.active, 0);
    }

    #[test]
    fn sheet_chart_roundtrip_and_kind_cycle() {
        assert_eq!(crate::ChartKind::Bar.cycle(), crate::ChartKind::Line);
        assert_eq!(crate::ChartKind::Line.cycle(), crate::ChartKind::Pie);
        assert_eq!(crate::ChartKind::Pie.cycle(), crate::ChartKind::Donut);
        assert_eq!(
            crate::ChartKind::Donut.cycle(),
            crate::ChartKind::StackedColumn
        );
        assert_eq!(
            crate::ChartKind::StackedColumn.cycle(),
            crate::ChartKind::Bar
        );
        assert_eq!(crate::ChartKind::parse_kind("line"), crate::ChartKind::Line);
        assert_eq!(crate::ChartKind::parse_kind("bogus"), crate::ChartKind::Bar);

        let mut sheet = Sheet::new("Charted \"Q1\"");
        sheet.set_str("A2", "Q1");
        sheet.set_str("B2", "10");
        sheet.chart = Some(crate::SheetChart {
            kind: crate::ChartKind::Pie,
            title: "Share \"A\"".to_string(),
            cat_col: 0,
            val_col: 1,
            ..Default::default()
        });
        let json = sheet_to_json(&sheet);
        let back = sheet_from_json(&json).unwrap();
        let chart = back.chart.expect("chart persists");
        assert_eq!(chart.kind, crate::ChartKind::Pie);
        assert_eq!(chart.title, "Share \"A\"");
        assert_eq!((chart.cat_col, chart.val_col), (0, 1));

        let plain = Sheet::new("plain");
        assert!(!sheet_to_json(&plain).contains("\"chart\""));
        assert!(sheet_from_json(&sheet_to_json(&plain))
            .unwrap()
            .chart
            .is_none());
    }

    #[test]
    fn sheet_objects_roundtrip_with_legacy_payload_compatibility() {
        let mut sheet = Sheet::new("Objects");
        sheet.objects.push(crate::SheetObject::shape(
            CellRef { row: 1, col: 2 },
            "Review",
        ));
        sheet
            .objects
            .push(crate::SheetObject::image(CellRef { row: 5, col: 0 }, "/tmp/hero.png").unwrap());

        let json = sheet_to_json(&sheet);
        let back = sheet_from_json(&json).expect("object payload loads");
        assert_eq!(back.objects, sheet.objects);

        let legacy = r#"{"name":"old","cells":[],"col_widths":{},"row_heights":{}}"#;
        assert!(sheet_from_json(legacy).unwrap().objects.is_empty());
    }

    #[test]
    fn json_roundtrip_escapes_control_chars_backslashes_quotes_and_unicode() {
        let mut sheet = Sheet::new("My \"Sheet\"");
        let values = [
            ("A1", "one\ttwo"),
            ("A2", "one\rtwo"),
            ("A3", "one\ntwo"),
            ("A4", r#"C:\new\notes"#),
            ("A5", "before\"}after"),
            ("A6", "नमस्ते 🌱"),
        ];
        for (reference, value) in values {
            sheet.set_str(reference, value);
        }

        let json = sheet_to_json(&sheet);
        assert!(serde_json::from_str::<serde_json::Value>(&json).is_ok());
        let back = sheet_from_json(&json).expect("escaped sheet JSON must load");
        assert_eq!(back.name, "My \"Sheet\"");
        for (reference, value) in values {
            let cell = CellRef::parse(reference).unwrap();
            assert_eq!(back.raw(cell), Some(value));
        }

        let workbook_json = workbook_to_json(&[sheet], 0);
        let workbook = workbook_from_json(&workbook_json).expect("escaped workbook JSON must load");
        assert_eq!(workbook.sheets[0].name, "My \"Sheet\"");
        assert_eq!(
            workbook.sheets[0].raw(CellRef::parse("A5").unwrap()),
            Some("before\"}after")
        );
    }

    #[test]
    fn euro_and_pound_styles_use_a_format_name_older_readers_accept() {
        // Older readers know only the "currency" format name and ignore extra
        // keys, so a euro or pound style is written as "currency" plus its
        // symbol and still opens there, showing the dollar sign.
        let mut sheet = Sheet::new("S");
        let a1 = CellRef::parse("A1").unwrap();
        let b1 = CellRef::parse("B1").unwrap();
        for (cell, format) in [
            (a1, NumberFormat::CurrencyEuro),
            (b1, NumberFormat::CurrencyPound),
        ] {
            sheet.set_cell_style(
                cell,
                CellStyle {
                    number_format: format,
                    ..Default::default()
                },
            );
        }
        let json = sheet_to_json(&sheet);
        assert!(!json.contains("currency-eur") && !json.contains("currency-gbp"));
        assert_eq!(json.matches("\"format\":\"currency\"").count(), 2);
        let back = sheet_from_json(&json).unwrap();
        assert_eq!(
            back.cell_style(a1).number_format,
            NumberFormat::CurrencyEuro
        );
        assert_eq!(
            back.cell_style(b1).number_format,
            NumberFormat::CurrencyPound
        );
        // Files written by the earlier format name still open.
        let mut value: serde_json::Value = serde_json::from_str(&json).unwrap();
        for style in value["styles"].as_array_mut().unwrap() {
            let legacy = match style["currency_symbol"].as_str() {
                Some("€") => "currency-eur",
                _ => "currency-gbp",
            };
            style.as_object_mut().unwrap().remove("currency_symbol");
            style["format"] = legacy.into();
        }
        let back = sheet_from_json(&value.to_string()).unwrap();
        assert_eq!(
            back.cell_style(a1).number_format,
            NumberFormat::CurrencyEuro
        );
        assert_eq!(
            back.cell_style(b1).number_format,
            NumberFormat::CurrencyPound
        );
    }

    #[test]
    fn json_load_rejects_duplicate_refs_unknown_enums_and_unsupported_versions() {
        let duplicate =
            r#"{"name":"x","cells":[{"ref":"A1","raw":"one"},{"ref":"A1","raw":"two"}]}"#;
        assert!(sheet_from_json(duplicate).is_err());

        let unknown_style =
            r#"{"name":"x","cells":[],"styles":[{"ref":"A1","format":"not-a-format"}]}"#;
        assert!(sheet_from_json(unknown_style).is_err());

        let unknown_chart = r#"{"name":"x","cells":[],"chart":{"kind":"not-a-chart","title":"x","cat_col":0,"val_col":1}}"#;
        assert!(sheet_from_json(unknown_chart).is_err());

        let unsupported_version = r#"{"version":2,"active":0,"sheets":[{"name":"x","cells":[]}] }"#;
        assert!(workbook_from_json(unsupported_version).is_err());
    }
    #[test]
    fn legacy_chart_without_row_bounds_keeps_all_rows() {
        let mut sheet = Sheet::new("Legacy");
        sheet.chart = Some(crate::SheetChart::default());
        let mut json: serde_json::Value = serde_json::from_str(&sheet_to_json(&sheet)).unwrap();
        let chart = json["chart"].as_object_mut().unwrap();
        chart.remove("start_row");
        chart.remove("end_row");
        chart.remove("show_legend");
        let restored = sheet_from_json(&json.to_string()).unwrap().chart.unwrap();
        assert_eq!(restored.start_row, 1);
        assert_eq!(restored.end_row, None);
        assert!(restored.show_legend);
    }

    #[test]
    fn chart_customization_fields_roundtrip() {
        let mut sheet = Sheet::new("CustomChart");
        sheet.chart = Some(crate::SheetChart {
            kind: crate::ChartKind::Line,
            title: "Quarterly Revenue".to_string(),
            cat_col: 0,
            val_col: 1,
            start_row: 1,
            end_row: Some(4),
            show_legend: false,
            x_axis_label: "Quarter".to_string(),
            y_axis_label: "USD".to_string(),
            series_name: "Revenue".to_string(),
            ..Default::default()
        });
        let restored = sheet_from_json(&sheet_to_json(&sheet))
            .unwrap()
            .chart
            .unwrap();
        assert!(!restored.show_legend);
        assert_eq!(restored.x_axis_label, "Quarter");
        assert_eq!(restored.y_axis_label, "USD");
        assert_eq!(restored.series_name, "Revenue");
    }

    #[test]
    fn merge_decode_rejects_non_empty_covered_cells_instead_of_discarding() {
        let mut sheet = Sheet::new("Merged");
        sheet.set_str("A1", "head");
        assert!(sheet.merge_cells(CellRange::parse("A1:B1").unwrap()));
        // Unrestricted setter writes into covered cell B1 after merge.
        sheet.set_str("B1", "later");
        let json = sheet_to_json(&sheet);
        let err = sheet_from_json(&json).unwrap_err();
        assert!(err.contains("B1"), "unexpected error: {err}");
    }
}
