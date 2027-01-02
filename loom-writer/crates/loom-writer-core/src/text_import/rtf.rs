//! A bounded RTF 1.x reader. It keeps paragraphs, character formatting,
//! headings, lists, simple tables, page geometry and the title; everything
//! else is skipped and named in [`TextImport::dropped`].

use std::collections::{BTreeSet, HashMap};

use loom_objects::table::TextRun;
use loom_objects::Table;
use loom_text::{
    Alignment, CharacterStyle, FontWeight, ParagraphDirection, ParagraphStyle, StyleRun,
};

use super::{check_size, decode_byte, push_block, TextImport, MAX_PARAGRAPH_BYTES};
use crate::{RichBlock, Text, WriterDocument};

const MAX_GROUP_DEPTH: usize = 256;
const MAX_STYLE_RUNS: usize = 200_000;
const MAX_TABLE_CELLS: usize = 20_000;
const MAX_TABLE_COLUMNS: usize = 63;
const MAX_TABLE_ENTRIES: usize = 4_000;
const MAX_NAME_BYTES: usize = 256;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Dest {
    Body,
    Skip,
    Info,
    Title,
    FontTable,
    ColorTable,
    StyleSheet,
    ListText,
}

#[derive(Clone, Copy, Default)]
struct Chars {
    bold: bool,
    italic: bool,
    underline: bool,
    strike: bool,
    superscript: bool,
    subscript: bool,
    hidden: bool,
    deleted: bool,
    half_points: Option<u16>,
    font: Option<i32>,
    color: usize,
    highlight: usize,
}

#[derive(Clone, Copy, Default)]
struct Para {
    alignment: Option<Alignment>,
    rtl: bool,
    left: i32,
    right: i32,
    first: i32,
    before: i32,
    after: i32,
    line: i32,
    line_multiple: bool,
    style: i32,
    list: bool,
    level: u8,
    in_table: bool,
    keep_next: bool,
    break_before: bool,
}

#[derive(Clone, Copy)]
struct State {
    dest: Dest,
    chars: Chars,
    para: Para,
    unicode_skip: u32,
}

#[derive(Default)]
struct Font {
    name: String,
    charset: Option<i32>,
    done: bool,
}

/// The paragraph or table cell being filled.
#[derive(Default)]
struct Buffer {
    text: String,
    runs: Vec<(usize, usize, Chars)>,
    /// A paragraph ended inside the cell; the next text starts a new line.
    line_break_due: bool,
}

struct Reader<'a> {
    data: &'a [u8],
    at: usize,
    stack: Vec<State>,
    state: State,
    /// Fallback characters still to skip after `\u`.
    skipping: u32,
    high_surrogate: Option<u16>,
    ansi_code_page: u32,
    default_font: i32,
    fonts: HashMap<i32, Font>,
    font_in_table: i32,
    colors: Vec<Option<[u8; 3]>>,
    color: [Option<u8>; 3],
    style_name: String,
    headings: HashMap<i32, u8>,
    title: String,
    list_text: String,
    buffer: Buffer,
    row: Vec<Buffer>,
    rows: Vec<Vec<Buffer>>,
    cells: usize,
    style_runs: usize,
    blocks: Vec<RichBlock>,
    /// Paper width and height, then top, bottom, left and right margins, twips.
    page: [Option<i32>; 6],
    dropped: BTreeSet<&'static str>,
}

/// Reads an RTF file. `title` is used when the file names none.
pub fn import_rtf(bytes: &[u8], title: &str) -> Result<TextImport, String> {
    check_size(bytes)?;
    let data = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    if !data.starts_with(b"{\\rtf") {
        return Err("the file is not an RTF document".into());
    }
    let mut reader = Reader {
        data,
        at: 0,
        stack: Vec::new(),
        state: State {
            dest: Dest::Body,
            chars: Chars::default(),
            para: Para::default(),
            unicode_skip: 1,
        },
        skipping: 0,
        high_surrogate: None,
        ansi_code_page: 1252,
        default_font: 0,
        fonts: HashMap::new(),
        font_in_table: 0,
        colors: Vec::new(),
        color: [None; 3],
        style_name: String::new(),
        headings: HashMap::new(),
        title: String::new(),
        list_text: String::new(),
        buffer: Buffer::default(),
        row: Vec::new(),
        rows: Vec::new(),
        cells: 0,
        style_runs: 0,
        blocks: Vec::new(),
        page: [None; 6],
        dropped: BTreeSet::new(),
    };
    reader.read()?;
    reader.finish(title)
}

impl Reader<'_> {
    fn read(&mut self) -> Result<(), String> {
        while let Some(&byte) = self.data.get(self.at) {
            self.at += 1;
            match byte {
                b'{' => {
                    if self.stack.len() >= MAX_GROUP_DEPTH {
                        return Err("RTF groups are nested too deeply".into());
                    }
                    self.skipping = 0;
                    self.stack.push(self.state);
                }
                b'}' => {
                    self.skipping = 0;
                    let Some(outer) = self.stack.pop() else {
                        return Err("RTF closes a group it never opened".into());
                    };
                    self.state = outer;
                    // Anything after the document group is not part of it.
                    if self.stack.is_empty() {
                        return Ok(());
                    }
                }
                b'\\' => self.control()?,
                b'\r' | b'\n' => {}
                _ => self.byte(byte)?,
            }
        }
        Err("the RTF file is truncated".into())
    }

    fn control(&mut self) -> Result<(), String> {
        let Some(&first) = self.data.get(self.at) else {
            return Ok(());
        };
        if !first.is_ascii_alphabetic() {
            self.at += 1;
            return self.symbol(first);
        }
        let start = self.at;
        while self.data.get(self.at).is_some_and(u8::is_ascii_alphabetic) {
            self.at += 1;
        }
        let word = &self.data[start..self.at];
        let negative = self.data.get(self.at) == Some(&b'-');
        if negative {
            self.at += 1;
        }
        let mut number: Option<i32> = None;
        while let Some(digit) = self.data.get(self.at).filter(|b| b.is_ascii_digit()) {
            let value = number.unwrap_or(0);
            number = Some(
                value
                    .saturating_mul(10)
                    .saturating_add(i32::from(digit - b'0')),
            );
            self.at += 1;
        }
        if negative {
            number = number.map(|value| -value);
        }
        if self.data.get(self.at) == Some(&b' ') {
            self.at += 1;
        }
        if word == b"bin" {
            let length = usize::try_from(number.unwrap_or(0))
                .map_err(|_| "RTF has a negative binary length".to_string())?;
            if length > self.data.len() - self.at {
                return Err("RTF binary data runs past the end of the file".into());
            }
            self.at += length;
            self.skipping = self.skipping.saturating_sub(1);
            return Ok(());
        }
        if self.skipping > 0 {
            self.skipping -= 1;
            return Ok(());
        }
        if self.state.dest == Dest::Skip {
            return Ok(());
        }
        // `word` is ASCII letters, so this cannot fail.
        let word = std::str::from_utf8(word).unwrap_or_default();
        self.word(word, number)
    }

    fn symbol(&mut self, symbol: u8) -> Result<(), String> {
        let hex = if symbol == b'\'' {
            let digits = self.data.get(self.at..self.at + 2);
            let value = digits
                .and_then(|digits| std::str::from_utf8(digits).ok())
                .and_then(|digits| u8::from_str_radix(digits, 16).ok())
                .ok_or_else(|| "RTF has a malformed \\' character".to_string())?;
            self.at += 2;
            Some(value)
        } else {
            None
        };
        if self.skipping > 0 {
            self.skipping -= 1;
            return Ok(());
        }
        match symbol {
            b'\'' => self.byte(hex.unwrap_or_default()),
            b'\\' | b'{' | b'}' => self.put(char::from(symbol)),
            b'~' => self.put('\u{a0}'),
            b'-' => self.put('\u{ad}'),
            b'_' => self.put('\u{2011}'),
            b'\t' => self.put('\t'),
            b'\r' | b'\n' if self.state.dest == Dest::Body => self.end_paragraph(),
            b'*' => {
                self.starred();
                Ok(())
            }
            _ => Ok(()),
        }
    }

    /// `\*` marks a destination that a reader may skip if it does not know it.
    fn starred(&mut self) {
        let rest = &self.data[self.at..];
        let name: &[u8] = rest.strip_prefix(b"\\").map_or(&[], |rest| {
            let end = rest
                .iter()
                .position(|b| !b.is_ascii_alphabetic())
                .unwrap_or(rest.len());
            &rest[..end]
        });
        // The known ones are handled by their own control word.
        // LibreOffice stars footnotes, so a dropped one must still be named.
        const KNOWN: [&[u8]; 8] = [
            b"shppict",
            b"shpinst",
            b"fldinst",
            b"annotation",
            b"footnote",
            b"pict",
            b"object",
            b"mmath",
        ];
        if !KNOWN.contains(&name) {
            if matches!(name, b"nesttableprops") {
                self.dropped.insert("nested tables (their text is kept)");
            }
            self.state.dest = Dest::Skip;
        }
    }

    /// Skips the current group, naming what it held.
    fn skip(&mut self, what: Option<&'static str>) {
        if let Some(what) = what {
            self.dropped.insert(what);
        }
        self.state.dest = Dest::Skip;
    }

    fn word(&mut self, word: &str, number: Option<i32>) -> Result<(), String> {
        let on = number != Some(0);
        let value = number.unwrap_or(0);
        match word {
            // Destinations.
            "fonttbl" => self.state.dest = Dest::FontTable,
            "colortbl" => self.state.dest = Dest::ColorTable,
            "stylesheet" => self.state.dest = Dest::StyleSheet,
            "info" => self.state.dest = Dest::Info,
            "title" if self.state.dest == Dest::Info => self.state.dest = Dest::Title,
            "listtext" | "pntext" => {
                self.state.dest = Dest::ListText;
                self.list_text.clear();
            }
            "header" | "headerl" | "headerr" | "headerf" | "footer" | "footerl" | "footerr"
            | "footerf" => self.skip(Some("headers and footers")),
            "footnote" => self.skip(Some("footnotes and endnotes")),
            "annotation" => self.skip(Some("comments")),
            "pict" | "shppict" => self.skip(Some("pictures")),
            "object" => self.skip(Some("embedded objects")),
            "shp" | "shpinst" | "do" => self.skip(Some("drawing shapes and text boxes")),
            "mmath" => self.skip(Some("equations")),
            "fldinst" => self.skip(Some(
                "field codes such as link addresses (the shown text is kept)",
            )),
            "nonshppict" | "listtable" | "listoverridetable" | "revtbl" | "rsidtbl" | "filetbl"
            | "private" | "xe" | "tc" | "tcn" | "txe" | "rxe" | "pntxta" | "pntxtb" => {
                self.skip(None)
            }
            // Character sets.
            "ansi" => self.ansi_code_page = 1252,
            "mac" => self.ansi_code_page = 10000,
            "pc" => self.ansi_code_page = 437,
            "pca" => self.ansi_code_page = 850,
            "ansicpg" => self.ansi_code_page = u32::try_from(value).unwrap_or(1252),
            "uc" => self.state.unicode_skip = u32::try_from(value).unwrap_or(1),
            "u" => {
                // Negative values are the signed form of UTF-16 units.
                self.unit(value as u16)?;
                self.skipping = self.state.unicode_skip;
            }
            "deff" => self.default_font = value,
            "fcharset" if self.state.dest == Dest::FontTable => {
                if let Some(font) = self.fonts.get_mut(&self.font_in_table) {
                    font.charset = Some(value);
                }
            }
            "f" if self.state.dest == Dest::FontTable => {
                if self.fonts.len() < MAX_TABLE_ENTRIES {
                    self.font_in_table = value;
                    self.fonts.insert(value, Font::default());
                }
            }
            "f" => self.state.chars.font = Some(value),
            "red" | "green" | "blue" if self.state.dest == Dest::ColorTable => {
                let channel = match word {
                    "red" => 0,
                    "green" => 1,
                    _ => 2,
                };
                self.color[channel] = Some(value.clamp(0, 255) as u8);
            }
            // Characters.
            "plain" => self.state.chars = Chars::default(),
            "b" => self.state.chars.bold = on,
            "i" => self.state.chars.italic = on,
            "ul" | "uld" | "uldb" | "ulw" | "ulwave" | "uldash" | "ulth" => {
                self.state.chars.underline = on;
            }
            "ulnone" => self.state.chars.underline = false,
            "strike" | "striked" => self.state.chars.strike = on,
            "super" => {
                self.state.chars.superscript = on;
                self.state.chars.subscript = false;
            }
            "sub" => {
                self.state.chars.subscript = on;
                self.state.chars.superscript = false;
            }
            "nosupersub" => {
                self.state.chars.superscript = false;
                self.state.chars.subscript = false;
            }
            "v" => self.state.chars.hidden = on,
            "deleted" => self.state.chars.deleted = on,
            "revised" if on => {
                self.dropped
                    .insert("tracked changes (insertions are kept as accepted)");
            }
            "fs" => self.state.chars.half_points = u16::try_from(value.clamp(2, 3276)).ok(),
            "cf" => self.state.chars.color = usize::try_from(value).unwrap_or(0),
            "highlight" | "cb" => {
                self.state.chars.highlight = usize::try_from(value).unwrap_or(0);
            }
            "caps" | "scaps" if on => {
                self.dropped
                    .insert("all-capitals and small-capitals styling");
            }
            // Paragraphs.
            "pard" => self.state.para = Para::default(),
            "ql" => self.state.para.alignment = Some(Alignment::Left),
            "qr" => self.state.para.alignment = Some(Alignment::Right),
            "qc" => self.state.para.alignment = Some(Alignment::Center),
            "qj" => self.state.para.alignment = Some(Alignment::Justify),
            "rtlpar" => self.state.para.rtl = true,
            "ltrpar" => self.state.para.rtl = false,
            "li" => self.state.para.left = value,
            "ri" => self.state.para.right = value,
            "fi" => self.state.para.first = value,
            "sb" => self.state.para.before = value,
            "sa" => self.state.para.after = value,
            "sl" => self.state.para.line = value,
            "slmult" => self.state.para.line_multiple = value == 1,
            "s" => self.state.para.style = value,
            "ls" | "pnlvlblt" | "pnlvlbody" => self.state.para.list = true,
            "ilvl" => self.state.para.level = value.clamp(0, 8) as u8,
            "keepn" => self.state.para.keep_next = true,
            "pagebb" => self.state.para.break_before = true,
            "intbl" => self.state.para.in_table = true,
            // Text and breaks.
            "par" if self.state.dest == Dest::Body => self.end_paragraph()?,
            "sect" if self.state.dest == Dest::Body => {
                self.dropped.insert("section breaks and per-section layout");
                self.end_paragraph()?;
            }
            "line" => self.put('\u{b}')?,
            "page" => self.put('\u{c}')?,
            "tab" => self.put('\t')?,
            "emdash" => self.put('\u{2014}')?,
            "endash" => self.put('\u{2013}')?,
            "bullet" => self.put('\u{2022}')?,
            "lquote" => self.put('\u{2018}')?,
            "rquote" => self.put('\u{2019}')?,
            "ldblquote" => self.put('\u{201c}')?,
            "rdblquote" => self.put('\u{201d}')?,
            "emspace" => self.put('\u{2003}')?,
            "enspace" => self.put('\u{2002}')?,
            "qmspace" => self.put('\u{2005}')?,
            // Tables.
            "trowd" => {
                self.dropped
                    .insert("table column widths, borders, shading and merged cells");
            }
            "cell" if self.state.dest == Dest::Body => self.end_cell()?,
            "row" if self.state.dest == Dest::Body => self.end_row(),
            "nestcell" => {
                self.dropped.insert("nested tables (their text is kept)");
                self.put('\t')?;
            }
            // Page.
            "paperw" => self.page[0] = number,
            "paperh" => self.page[1] = number,
            "margt" => self.page[2] = number,
            "margb" => self.page[3] = number,
            "margl" => self.page[4] = number,
            "margr" => self.page[5] = number,
            "cols" if value > 1 => {
                self.dropped.insert("multiple columns");
            }
            _ => {}
        }
        Ok(())
    }

    /// The code page of a byte written in the current font.
    fn code_page(&self) -> u32 {
        let charset = (self.state.dest != Dest::FontTable)
            .then(|| self.state.chars.font.unwrap_or(self.default_font))
            .and_then(|font| self.fonts.get(&font))
            .and_then(|font| font.charset);
        match charset {
            Some(77) => 10000,
            Some(161) => 1253,
            Some(162) => 1254,
            Some(177) => 1255,
            Some(178) => 1256,
            Some(186) => 1257,
            Some(204) => 1251,
            Some(238) => 1250,
            Some(128) => 932,
            Some(129) => 949,
            Some(134) => 936,
            Some(136) => 950,
            _ => self.ansi_code_page,
        }
    }

    fn byte(&mut self, byte: u8) -> Result<(), String> {
        if self.skipping > 0 {
            self.skipping -= 1;
            return Ok(());
        }
        if self.state.dest == Dest::Skip {
            return Ok(());
        }
        match decode_byte(self.code_page(), byte) {
            Some(c) => self.put(c),
            None => {
                self.dropped
                    .insert("characters in a text encoding Writer cannot read (shown as \u{fffd})");
                self.put('\u{fffd}')
            }
        }
    }

    /// One UTF-16 code unit from `\u`.
    fn unit(&mut self, unit: u16) -> Result<(), String> {
        if (0xD800..0xDC00).contains(&unit) {
            self.high_surrogate = Some(unit);
            return Ok(());
        }
        let high = self.high_surrogate.take();
        let c = char::decode_utf16(high.into_iter().chain([unit]))
            .last()
            .and_then(Result::ok)
            .unwrap_or('\u{fffd}');
        self.put(c)
    }

    fn put(&mut self, c: char) -> Result<(), String> {
        match self.state.dest {
            Dest::Body => {}
            Dest::Skip | Dest::Info => return Ok(()),
            Dest::Title => {
                if self.title.len() < MAX_NAME_BYTES && !c.is_control() {
                    self.title.push(c);
                }
                return Ok(());
            }
            Dest::ListText => {
                if self.list_text.len() < MAX_NAME_BYTES {
                    self.list_text.push(c);
                }
                return Ok(());
            }
            Dest::FontTable => {
                if let Some(font) = self.fonts.get_mut(&self.font_in_table) {
                    if c == ';' {
                        font.done = true;
                    } else if !font.done && font.name.len() < MAX_NAME_BYTES && !c.is_control() {
                        font.name.push(c);
                    }
                }
                return Ok(());
            }
            Dest::ColorTable => {
                if c == ';' && self.colors.len() < MAX_TABLE_ENTRIES {
                    let [r, g, b] = std::mem::take(&mut self.color);
                    let set = r.is_some() || g.is_some() || b.is_some();
                    self.colors
                        .push(set.then(|| [r.unwrap_or(0), g.unwrap_or(0), b.unwrap_or(0)]));
                }
                return Ok(());
            }
            Dest::StyleSheet => {
                if c == ';' {
                    let name = std::mem::take(&mut self.style_name).to_ascii_lowercase();
                    let level = name
                        .trim()
                        .strip_prefix("heading ")
                        .and_then(|level| level.parse::<u8>().ok())
                        .filter(|level| (1..=6).contains(level));
                    if let Some(level) = level {
                        if self.headings.len() < MAX_TABLE_ENTRIES {
                            self.headings.insert(self.state.para.style, level);
                        }
                    }
                } else if self.style_name.len() < MAX_NAME_BYTES {
                    self.style_name.push(c);
                }
                return Ok(());
            }
        }
        let chars = self.state.chars;
        if chars.hidden {
            self.dropped.insert("hidden text");
            return Ok(());
        }
        if chars.deleted {
            self.dropped
                .insert("tracked changes (deletions are left out)");
            return Ok(());
        }
        // Control characters would collide with Writer's own separators.
        if c.is_control() && !matches!(c, '\t' | '\u{b}' | '\u{c}') {
            return Ok(());
        }
        let buffer = &mut self.buffer;
        if buffer.line_break_due {
            buffer.line_break_due = false;
            buffer.text.push('\u{b}');
            // The break belongs to the run before it, so a cell keeps it.
            if let Some(run) = buffer.runs.last_mut() {
                run.1 = buffer.text.len();
            }
        }
        let start = buffer.text.len();
        buffer.text.push(c);
        let end = buffer.text.len();
        if end > MAX_PARAGRAPH_BYTES {
            return Err("a paragraph is too long to edit".into());
        }
        match buffer.runs.last_mut() {
            Some(run) if run.1 == start && same_look(&run.2, &chars) => run.1 = end,
            _ => {
                self.style_runs += 1;
                if self.style_runs > MAX_STYLE_RUNS {
                    return Err("the file has too many formatting changes".into());
                }
                buffer.runs.push((start, end, chars));
            }
        }
        Ok(())
    }

    fn end_paragraph(&mut self) -> Result<(), String> {
        if self.state.para.in_table {
            self.buffer.line_break_due = true;
            self.list_text.clear();
            return Ok(());
        }
        self.flush_table()?;
        let buffer = std::mem::take(&mut self.buffer);
        let para = self.state.para;
        let list_text = std::mem::take(&mut self.list_text);
        let marker = list_text.trim();
        let mut block = RichBlock::new(self.blocks.len() as u64 + 1, "paragraph", "");
        block.text = Text::from_str(&buffer.text);
        block.runs = buffer
            .runs
            .iter()
            .filter_map(|&(start, end, chars)| {
                let style = self.character_style(chars);
                (style != CharacterStyle::default()).then_some(StyleRun { start, end, style })
            })
            .collect();
        let is_list = para.list || !marker.is_empty();
        block.kind = if is_list {
            let numbered = marker.starts_with(|c: char| c.is_ascii_digit())
                || (marker.len() > 1
                    && marker.len() < 6
                    && marker.ends_with(['.', ')'])
                    && marker.starts_with(char::is_alphabetic));
            if numbered {
                "list-numbered".into()
            } else {
                "list-bulleted".into()
            }
        } else if let Some(level) = self.headings.get(&para.style) {
            format!("heading{level}")
        } else {
            "paragraph".into()
        };
        block.style = self.paragraph_style(para, is_list);
        block.layout_flags.keep_with_next = para.keep_next;
        block.layout_flags.page_break_before = para.break_before;
        push_block(&mut self.blocks, block)
    }

    fn paragraph_style(&mut self, para: Para, is_list: bool) -> ParagraphStyle {
        let points = |twips: i32| twips.clamp(-31_680, 31_680) as f32 / 20.0;
        // `Start` is the left of a left-to-right paragraph and the right of a
        // right-to-left one.
        let alignment = match (para.alignment, para.rtl) {
            (None, _) | (Some(Alignment::Left), false) | (Some(Alignment::Right), true) => {
                Alignment::Start
            }
            (Some(alignment), _) => alignment,
        };
        let mut style = ParagraphStyle {
            alignment,
            ..ParagraphStyle::default()
        };
        if para.rtl {
            style.direction = ParagraphDirection::RightToLeft;
        }
        style.space_before = points(para.before).max(0.0);
        style.space_after = points(para.after).max(0.0);
        style.line_spacing = 1.0;
        if para.line != 0 {
            if para.line_multiple && para.line > 0 {
                style.line_spacing = (para.line as f32 / 240.0).clamp(0.5, 5.0);
            } else {
                self.dropped.insert("exact line spacing");
            }
        }
        if is_list {
            style.list_level = para.level;
        } else {
            style.left_indent = points(para.left);
            style.right_indent = points(para.right);
            style.first_line_indent = points(para.first);
        }
        style
    }

    fn rgba(&self, index: usize) -> Option<String> {
        let [r, g, b] = (*self.colors.get(index)?)?;
        Some(format!("#{r:02X}{g:02X}{b:02X}FF"))
    }

    fn family(&self, chars: Chars) -> String {
        self.fonts
            .get(&chars.font.unwrap_or(self.default_font))
            .map(|font| font.name.trim().to_string())
            .unwrap_or_default()
    }

    fn character_style(&self, chars: Chars) -> CharacterStyle {
        let mut style = CharacterStyle {
            font_family: self.family(chars),
            italic: chars.italic,
            underline: chars.underline,
            strikethrough: chars.strike,
            superscript: chars.superscript,
            subscript: chars.subscript,
            background: self.rgba(chars.highlight),
            ..CharacterStyle::default()
        };
        if chars.bold {
            style.weight = FontWeight::Bold;
        }
        if let Some(half_points) = chars.half_points {
            style.font_size = f32::from(half_points) / 2.0;
            style.explicit_size = style.font_size != CharacterStyle::default().font_size;
        }
        if let Some(color) = self.rgba(chars.color) {
            style.color = Some(color);
        }
        style
    }

    fn end_cell(&mut self) -> Result<(), String> {
        self.cells += 1;
        if self.cells > MAX_TABLE_CELLS || self.row.len() >= MAX_TABLE_COLUMNS {
            return Err("a table is too large".into());
        }
        self.list_text.clear();
        self.row.push(std::mem::take(&mut self.buffer));
        Ok(())
    }

    fn end_row(&mut self) {
        if !self.row.is_empty() {
            self.rows.push(std::mem::take(&mut self.row));
        }
    }

    fn flush_table(&mut self) -> Result<(), String> {
        self.end_row();
        let rows = std::mem::take(&mut self.rows);
        let width = rows.iter().map(Vec::len).max().unwrap_or(0);
        if width == 0 {
            return Ok(());
        }
        if rows.len().saturating_mul(width) > MAX_TABLE_CELLS {
            return Err("a table is too large".into());
        }
        let mut table = Table::new(rows.len(), width);
        for (row_index, row) in rows.iter().enumerate() {
            for (column, cell) in row.iter().enumerate() {
                let runs = cell
                    .runs
                    .iter()
                    .map(|&(start, end, chars)| {
                        let mut run = TextRun::plain(cell.text[start..end].to_string());
                        run.bold = chars.bold;
                        run.italic = chars.italic;
                        run.underline = chars.underline;
                        run.strikethrough = chars.strike;
                        run.superscript = chars.superscript;
                        run.subscript = chars.subscript;
                        run.font_size_pt = chars.half_points.map(|h| f32::from(h) / 2.0);
                        run.font_family = Some(self.family(chars)).filter(|f| !f.is_empty());
                        run.color = self.rgba(chars.color);
                        run
                    })
                    .collect();
                table.set_cell_rich_text(row_index, column, runs);
            }
        }
        let id = self.blocks.len() as u64 + 1;
        push_block(&mut self.blocks, RichBlock::table_block(id, table))
    }

    fn finish(mut self, title: &str) -> Result<TextImport, String> {
        // Text left after the last paragraph mark is a paragraph too.
        self.state.dest = Dest::Body;
        if !self.buffer.text.is_empty() {
            if !self.row.is_empty() || !self.rows.is_empty() {
                self.state.para.in_table = false;
            }
            self.end_paragraph()?;
        }
        self.flush_table()?;
        let title = match self.title.trim() {
            "" => title,
            named => named,
        };
        let mut document = WriterDocument::new("imported-rtf", title);
        document.blocks = std::mem::take(&mut self.blocks);
        if self.page.iter().any(Option::is_some) {
            // The defaults RTF gives a page that names only some of these.
            let defaults = [12_240, 15_840, 1_440, 1_440, 1_800, 1_800];
            let [width, height, top, bottom, left, right] = std::array::from_fn(|index| {
                self.page[index].unwrap_or(defaults[index]) as f32 / 20.0
            });
            if document
                .page
                .set_custom_geometry_points(width, height, top, bottom, left, right)
                .is_err()
            {
                self.dropped.insert("page size and margins");
            }
        }
        Ok(TextImport {
            document,
            dropped: self.dropped.into_iter().map(str::to_owned).collect(),
        })
    }
}

fn same_look(left: &Chars, right: &Chars) -> bool {
    left.bold == right.bold
        && left.italic == right.italic
        && left.underline == right.underline
        && left.strike == right.strike
        && left.superscript == right.superscript
        && left.subscript == right.subscript
        && left.half_points == right.half_points
        && left.font == right.font
        && left.color == right.color
        && left.highlight == right.highlight
}
