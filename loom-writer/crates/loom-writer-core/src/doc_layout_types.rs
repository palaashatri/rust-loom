//! Document layout types, tab stops, paragraph pagination flags, and image borders.

use crate::{ContentParser, JsonValue, PageOrientation, WriterError};

/// Alignment of a custom paragraph tab stop.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TabStopAlign {
    #[default]
    Left,
    Center,
    Right,
    Decimal,
}

impl TabStopAlign {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Left => "left",
            Self::Center => "center",
            Self::Right => "right",
            Self::Decimal => "decimal",
        }
    }

    pub fn from_name(s: &str) -> Self {
        match s {
            "center" => Self::Center,
            "right" => Self::Right,
            "decimal" => Self::Decimal,
            _ => Self::Left,
        }
    }

    pub const fn index(self) -> i32 {
        match self {
            Self::Left => 0,
            Self::Center => 1,
            Self::Right => 2,
            Self::Decimal => 3,
        }
    }

    pub const fn from_index(index: i32) -> Self {
        match index {
            1 => Self::Center,
            2 => Self::Right,
            3 => Self::Decimal,
            _ => Self::Left,
        }
    }
}

/// One paragraph tab stop measured in points from the content start margin.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TabStop {
    pub position_pt: f32,
    pub align: TabStopAlign,
}

impl TabStop {
    pub fn new(position_pt: f32, align: TabStopAlign) -> Self {
        Self {
            position_pt: if position_pt.is_finite() {
                position_pt.max(0.0)
            } else {
                0.0
            },
            align,
        }
    }
}

/// Pagination control flags for an individual paragraph block.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ParagraphLayoutFlags {
    pub keep_with_next: bool,
    pub page_break_before: bool,
}

impl ParagraphLayoutFlags {
    pub fn is_default(self) -> bool {
        !self.keep_with_next && !self.page_break_before
    }
}

/// Optional border around an inline or floating picture.
#[derive(Debug, Clone, PartialEq)]
pub struct ImageBorder {
    pub color: String,
    pub width_pt: f32,
}

/// Multi-column page layout configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ColumnCount {
    #[default]
    Single,
    TwoColumns,
    ThreeColumns,
}

impl ColumnCount {
    pub fn count(&self) -> usize {
        match self {
            Self::Single => 1,
            Self::TwoColumns => 2,
            Self::ThreeColumns => 3,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Single => "single",
            Self::TwoColumns => "two",
            Self::ThreeColumns => "three",
        }
    }

    pub fn from_name(s: &str) -> Self {
        match s {
            "two" | "2" => Self::TwoColumns,
            "three" | "3" => Self::ThreeColumns,
            _ => Self::Single,
        }
    }

    pub const fn index(self) -> i32 {
        match self {
            Self::Single => 0,
            Self::TwoColumns => 1,
            Self::ThreeColumns => 2,
        }
    }

    pub const fn from_index(index: i32) -> Self {
        match index {
            1 => Self::TwoColumns,
            2 => Self::ThreeColumns,
            _ => Self::Single,
        }
    }
}

/// Multi-column layout settings with column gaps and separator line options.
#[derive(Debug, Clone, PartialEq)]
pub struct MultiColumnConfig {
    pub columns: ColumnCount,
    pub column_gap_pt: f32,
    pub show_separator_line: bool,
}

impl Default for MultiColumnConfig {
    fn default() -> Self {
        Self {
            columns: ColumnCount::Single,
            column_gap_pt: 18.0, // 0.25 inch default gap
            show_separator_line: false,
        }
    }
}

impl MultiColumnConfig {
    /// Calculates width of each column given total printable width in points.
    pub fn calculate_column_width(&self, printable_width_pt: f32) -> f32 {
        let count = self.columns.count();
        if count <= 1 {
            return printable_width_pt;
        }
        let total_gap = self.column_gap_pt * (count - 1) as f32;
        let available = (printable_width_pt - total_gap).max(10.0);
        available / count as f32
    }
}

/// Document-level layout mode and multi-column settings.
#[derive(Debug, Clone, PartialEq)]
pub struct DocumentLayoutSettings {
    pub columns: ColumnCount,
    pub column_gap_pt: f32,
    pub show_column_separator: bool,
    pub page_layout_mode: bool,
}

impl Default for DocumentLayoutSettings {
    fn default() -> Self {
        Self {
            columns: ColumnCount::Single,
            column_gap_pt: 18.0,
            show_column_separator: false,
            page_layout_mode: false,
        }
    }
}

impl DocumentLayoutSettings {
    pub fn is_default(&self) -> bool {
        self.columns == ColumnCount::Single
            && (self.column_gap_pt - 18.0).abs() < f32::EPSILON
            && !self.show_column_separator
            && !self.page_layout_mode
    }

    pub fn column_config(&self) -> MultiColumnConfig {
        MultiColumnConfig {
            columns: self.columns,
            column_gap_pt: self.column_gap_pt.max(0.0),
            show_separator_line: self.show_column_separator,
        }
    }

    pub fn write_content_json(&self) -> String {
        format!(
            "{{\"columns\":\"{}\",\"column_gap_pt\":{},\"show_column_separator\":{},\"page_layout_mode\":{}}}",
            self.columns.as_str(),
            self.column_gap_pt,
            self.show_column_separator,
            self.page_layout_mode
        )
    }

    pub fn from_content_json_value(raw: &str) -> Result<Self, WriterError> {
        let mut settings = Self::default();
        for (k, v) in ContentParser::new(raw).parse()? {
            match k.as_str() {
                "columns" => settings.columns = ColumnCount::from_name(&crate::json_value_text(&v)),
                "column_gap_pt" => {
                    if let Ok(gap) = crate::json_value_text(&v).parse::<f32>() {
                        if gap.is_finite() && (0.0..=144.0).contains(&gap) {
                            settings.column_gap_pt = gap;
                        }
                    }
                }
                "show_column_separator" => {
                    settings.show_column_separator =
                        matches!(v, JsonValue::Raw(ref r) if r == "true");
                }
                "page_layout_mode" => {
                    settings.page_layout_mode = matches!(v, JsonValue::Raw(ref r) if r == "true");
                }
                _ => {}
            }
        }
        Ok(settings)
    }
}

/// Initial drop cap configuration for styled paragraph opening letters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DropCapConfig {
    pub lines: u32,
    pub characters: u32,
    pub enabled: bool,
}

impl Default for DropCapConfig {
    fn default() -> Self {
        Self {
            lines: 3,
            characters: 1,
            enabled: false,
        }
    }
}

/// Diagonal or horizontal document watermark configuration.
#[derive(Debug, Clone, PartialEq)]
pub struct WatermarkConfig {
    pub text: String,
    pub font_size_pt: f32,
    pub color_rgba: [u8; 4],
    pub rotation_deg: f32,
    pub opacity: f32,
    pub enabled: bool,
}

impl Default for WatermarkConfig {
    fn default() -> Self {
        Self {
            text: "DRAFT".into(),
            font_size_pt: 72.0,
            color_rgba: [128, 128, 128, 128],
            rotation_deg: -45.0,
            opacity: 0.25,
            enabled: false,
        }
    }
}

/// Margin line numbering configuration for legal and academic manuscripts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LineNumberingConfig {
    pub start_number: u32,
    pub count_by: u32,
    pub restart_each_page: bool,
    pub enabled: bool,
}

impl Default for LineNumberingConfig {
    fn default() -> Self {
        Self {
            start_number: 1,
            count_by: 1,
            restart_each_page: false,
            enabled: false,
        }
    }
}

/// Explicit page and section break kinds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BreakKind {
    PageBreak,
    SectionBreakNextPage,
    SectionBreakContinuous,
    ColumnBreak,
}

/// Section break configuration with layout overrides.
#[derive(Debug, Clone, PartialEq)]
pub struct BreakConfig {
    pub kind: BreakKind,
    pub orientation_override: Option<PageOrientation>,
    pub restart_page_numbering: bool,
}

impl BreakConfig {
    pub fn new(kind: BreakKind) -> Self {
        Self {
            kind,
            orientation_override: None,
            restart_page_numbering: false,
        }
    }
}

/// Text hyphenation configuration for justified long-form typesetting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HyphenationConfig {
    pub min_word_length: usize,
    pub min_leading_chars: usize,
    pub min_trailing_chars: usize,
    pub hyphen_char: char,
}

impl Default for HyphenationConfig {
    fn default() -> Self {
        Self {
            min_word_length: 6,
            min_leading_chars: 3,
            min_trailing_chars: 3,
            hyphen_char: '\u{00AD}',
        }
    }
}

/// Identifies candidate hyphenation break positions in an English word based on syllable patterns.
pub fn find_hyphenation_points(word: &str, config: &HyphenationConfig) -> Vec<usize> {
    if word.chars().count() < config.min_word_length {
        return Vec::new();
    }

    let is_vowel = |c: char| matches!(c.to_ascii_lowercase(), 'a' | 'e' | 'i' | 'o' | 'u' | 'y');
    let chars: Vec<(usize, char)> = word.char_indices().collect();
    let char_count = chars.len();
    let mut breaks = Vec::new();

    for i in config.min_leading_chars..char_count.saturating_sub(config.min_trailing_chars) {
        let prev_c = chars[i - 1].1;
        let curr_c = chars[i].1;

        if (!is_vowel(prev_c) && is_vowel(curr_c))
            || (is_vowel(prev_c)
                && !is_vowel(curr_c)
                && i + 1 < char_count
                && !is_vowel(chars[i + 1].1))
        {
            breaks.push(chars[i].0);
        }
    }

    breaks
}

/// Inserts soft hyphens into long words across a block of text.
pub fn insert_soft_hyphens(text: &str, config: &HyphenationConfig) -> String {
    let mut result = String::with_capacity(text.len() + 16);
    for word in text.split_inclusive(|c: char| !c.is_alphabetic()) {
        let alpha_part: String = word.chars().take_while(|c| c.is_alphabetic()).collect();
        let trailing_part: String = word.chars().skip(alpha_part.chars().count()).collect();

        let break_points = find_hyphenation_points(&alpha_part, config);
        if break_points.is_empty() {
            result.push_str(word);
        } else {
            let mut last = 0;
            for pt in break_points {
                result.push_str(&alpha_part[last..pt]);
                result.push(config.hyphen_char);
                last = pt;
            }
            result.push_str(&alpha_part[last..]);
            result.push_str(&trailing_part);
        }
    }
    result
}

/// Knuth-Plass-style line-breaking penalty configuration for justified paragraph typesetting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LineBreakPenaltyConfig {
    pub hyphen_penalty: u32,
    pub consecutive_hyphen_penalty: u32,
    pub widow_orphan_penalty: u32,
}

impl Default for LineBreakPenaltyConfig {
    fn default() -> Self {
        Self {
            hyphen_penalty: 50,
            consecutive_hyphen_penalty: 120,
            widow_orphan_penalty: 150,
        }
    }
}

/// Calculates line break aesthetic penalty for paragraph justification optimization.
pub fn calculate_line_break_penalty(
    is_hyphenated: bool,
    previous_was_hyphenated: bool,
    is_widow_or_orphan: bool,
    config: &LineBreakPenaltyConfig,
) -> u32 {
    let mut penalty = 0;
    if is_hyphenated {
        penalty += config.hyphen_penalty;
        if previous_was_hyphenated {
            penalty += config.consecutive_hyphen_penalty;
        }
    }
    if is_widow_or_orphan {
        penalty += config.widow_orphan_penalty;
    }
    penalty
}

pub(crate) fn tab_stops_to_json(stops: &[TabStop]) -> String {
    let mut out = String::from("[");
    for (i, stop) in stops.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(&format!(
            "{{\"pos\":{},\"align\":\"{}\"}}",
            stop.position_pt,
            stop.align.as_str()
        ));
    }
    out.push(']');
    out
}

pub(crate) fn parse_tab_stops(raw: &str) -> Result<Vec<TabStop>, WriterError> {
    let items = ContentParser::new(raw).parse_array()?;
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let mut pos = 0.0f32;
        let mut align = TabStopAlign::Left;
        for (k, v) in ContentParser::new(&item).parse()? {
            match k.as_str() {
                "pos" => pos = crate::json_value_text(&v).parse().unwrap_or(0.0),
                "align" => align = TabStopAlign::from_name(&crate::json_value_text(&v)),
                _ => {}
            }
        }
        if pos.is_finite() && pos >= 0.0 {
            out.push(TabStop::new(pos, align));
        }
    }
    Ok(out)
}

pub(crate) fn layout_flags_to_json(flags: ParagraphLayoutFlags) -> String {
    format!(
        "{{\"keep_with_next\":{},\"page_break_before\":{}}}",
        flags.keep_with_next, flags.page_break_before
    )
}

pub(crate) fn parse_layout_flags(raw: &str) -> Result<ParagraphLayoutFlags, WriterError> {
    let mut flags = ParagraphLayoutFlags::default();
    for (k, v) in ContentParser::new(raw).parse()? {
        match k.as_str() {
            "keep_with_next" => {
                flags.keep_with_next = matches!(v, JsonValue::Raw(ref r) if r == "true");
            }
            "page_break_before" => {
                flags.page_break_before = matches!(v, JsonValue::Raw(ref r) if r == "true");
            }
            _ => {}
        }
    }
    Ok(flags)
}

pub(crate) fn image_border_to_json(border: &ImageBorder) -> String {
    format!(
        "{{\"color\":{},\"width_pt\":{}}}",
        crate::pkg_json::escape(&border.color),
        border.width_pt
    )
}

pub(crate) fn parse_image_border(raw: &str) -> Result<Option<ImageBorder>, WriterError> {
    let mut color = String::from("#1E293BFF");
    let mut width_pt = 1.0f32;
    for (k, v) in ContentParser::new(raw).parse()? {
        match k.as_str() {
            "color" => color = crate::json_value_text(&v),
            "width_pt" => width_pt = crate::json_value_text(&v).parse().unwrap_or(1.0),
            _ => {}
        }
    }
    if width_pt.is_finite() && width_pt > 0.0 {
        Ok(Some(ImageBorder { color, width_pt }))
    } else {
        Ok(None)
    }
}
