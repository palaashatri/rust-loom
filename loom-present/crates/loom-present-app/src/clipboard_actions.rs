//! Multi-format clipboard actions for Present (W2 interop).

use loom_clipboard::{read_clipboard, tsv_to_table, write_clipboard, ClipboardData};
use loom_present_core::{ElementType, SlideElement, StyledTextRun, FONT_SIZE_RANGE};
use slint::ComponentHandle;
use std::rc::Rc;

use crate::{GuiState, PresentApp};

pub(crate) fn wire(app: &PresentApp, state: &Rc<GuiState>) {
    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.on_copy(move || {
            if let Some(app) = app_ref.upgrade() {
                copy_action(&app, &state);
            }
        });
    }
    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.on_cut(move || {
            if let Some(app) = app_ref.upgrade() {
                cut_action(&app, &state);
            }
        });
    }
    {
        let state = state.clone();
        let app_ref = app.as_weak();
        app.on_paste(move || {
            if let Some(app) = app_ref.upgrade() {
                paste_action(&app, &state);
            }
        });
    }
}

pub(crate) fn copy_action(app: &PresentApp, state: &GuiState) {
    let session = state.session.borrow();
    let Some(slide) = session.document.active_slide() else {
        return;
    };

    if let Some(id) = session.selected_elements.first() {
        if let Some(elem) = slide.elements.iter().find(|e| &e.id == id) {
            match elem.element_type {
                ElementType::Table => {
                    if let Some(table) = elem.table() {
                        let clip = ClipboardData::from_table(&table);
                        if write_clipboard(&clip).is_ok() {
                            crate::set_status(
                                app,
                                with_rich_note(format!(
                                    "Copied table ({}x{})",
                                    table.row_count(),
                                    table.col_count()
                                )),
                            );
                        }
                    }
                }
                ElementType::Chart => {
                    if let Some(chart) = elem.chart() {
                        let clip = ClipboardData::from_chart(&chart);
                        if write_clipboard(&clip).is_ok() {
                            crate::set_status(app, with_rich_note("Copied chart".to_string()));
                        }
                    }
                }
                _ => {
                    if !elem.content.is_empty() {
                        let clip = ClipboardData {
                            plain_text: Some(elem.content.clone()),
                            html: Some(runs_to_html(&resolved_copy_runs(elem))),
                            ..Default::default()
                        };
                        if write_clipboard(&clip).is_ok() {
                            crate::set_status(app, "Copied text");
                        }
                    }
                }
            }
        }
    }
}

/// Runs as copied: attributes a run leaves unset inherit the source
/// object's own style (as the canvas resolves them); explicit run
/// overrides, including explicit `false`, are preserved.
fn resolved_copy_runs(elem: &SlideElement) -> Vec<StyledTextRun> {
    let style = &elem.style;
    elem.effective_runs()
        .into_iter()
        .map(|mut run| {
            run.font_family = run.font_family.or_else(|| style.font_family.clone());
            run.font_size_pt = run.font_size_pt.or(style.font_size_pt);
            run.bold = run.bold.or(style.bold);
            run.italic = run.italic.or(Some(style.italic));
            run.underline = run.underline.or(Some(style.underline));
            run.strikethrough = run.strikethrough.or(Some(style.strikethrough));
            run.color = run.color.or_else(|| style.color.clone());
            run
        })
        .collect()
}

/// Appends the plain-text-only warning on systems without rich clipboard formats.
fn with_rich_note(status: String) -> String {
    match loom_clipboard::rich_format_note() {
        Some(note) => format!("{status} - {note}"),
        None => status,
    }
}

pub(crate) fn cut_action(app: &PresentApp, state: &GuiState) {
    copy_action(app, state);
    let mut session = state.session.borrow_mut();
    if let Some(id) = session.selected_elements.first().cloned() {
        session.checkpoint();
        if let Some(slide) = session.document.active_slide_mut() {
            slide.elements.retain(|e| e.id != id);
        }
        session.selected_elements.clear();
        state.selected_element.set(0);
        drop(session);
        crate::refresh(app, state);
        crate::set_status(app, "Cut element");
    }
}

pub(crate) fn paste_action(app: &PresentApp, state: &GuiState) {
    let Ok(clip) = read_clipboard() else {
        crate::set_failure_status(app, "Clipboard unavailable");
        return;
    };

    // 1. Chart payload
    if let Some(chart) = clip.to_chart() {
        let res = state.session.borrow_mut().insert_chart(chart);
        match res {
            Ok(_) => {
                crate::refresh(app, state);
                crate::set_status(app, "Pasted chart");
                return;
            }
            Err(e) => {
                crate::set_failure_status(app, format!("Paste chart failed: {e}"));
                return;
            }
        }
    }

    // 2. Table payload: the private format or an HTML table. (A plain-text
    // payload also resolves through `to_table`, so it must not win here;
    // rich and plain text paste as text below.)
    let html_is_table = clip
        .html
        .as_deref()
        .is_some_and(|html| html.to_ascii_lowercase().contains("<table"));
    let private_table = clip
        .loom_objects_json
        .as_deref()
        .is_some_and(|json| loom_objects::Table::from_json(json).is_ok());
    if private_table || html_is_table {
        // Only a genuinely parsed table takes this path: `to_table`
        // would fall back to TSV/plain text and turn rich text into a
        // 1x1 table.
        let parsed_table = clip
            .loom_objects_json
            .as_deref()
            .and_then(|json| loom_objects::Table::from_json(json).ok())
            .or_else(|| clip.html.as_deref().and_then(loom_clipboard::html_to_table));
        if let Some(table) = parsed_table {
            let res = state.session.borrow_mut().insert_table(table);
            match res {
                Ok(_) => {
                    crate::refresh(app, state);
                    let status = match clip.truncation_note() {
                        Some(note) => format!("Pasted table - {note}"),
                        None => "Pasted table".to_string(),
                    };
                    crate::set_status(app, status);
                    return;
                }
                Err(e) => {
                    crate::set_failure_status(app, format!("Paste table failed: {e}"));
                    return;
                }
            }
        }
    }

    // 3. Rich text: HTML runs become styled runs of a new text object.
    if !html_is_table {
        if let Some(html) = &clip.html {
            let runs = html_to_styled_runs(html);
            let text: String = runs.iter().map(|run| run.text.as_str()).collect();
            if !text.is_empty() {
                if insert_pasted_text(state, runs) {
                    crate::refresh(app, state);
                    crate::set_status(app, "Pasted text");
                } else {
                    crate::set_failure_status(
                        app,
                        "Paste text failed: no active slide to paste into",
                    );
                }
                return;
            }
        }
    }

    // 4. TSV text with any tab, including a single tab-delimited row
    // (native readers also populate `plain_text` with the same value).
    let tsv_text = clip.tsv.as_deref().filter(|text| text.contains('\t'));
    if let Some(text) = tsv_text {
        let table = tsv_to_table(text);
        let res = state.session.borrow_mut().insert_table(table);
        match res {
            Ok(_) => {
                crate::refresh(app, state);
                crate::set_status(app, "Pasted table");
                return;
            }
            Err(e) => {
                crate::set_status(app, format!("Paste table failed: {e}"));
                return;
            }
        }
    }

    // 5. Plain text fallback.
    let plain = clip.plain_text.or(clip.tsv);
    if let Some(text) = plain.filter(|text| !text.is_empty()) {
        if insert_pasted_text(state, vec![StyledTextRun::plain(text)]) {
            crate::refresh(app, state);
            crate::set_status(app, "Pasted text");
        } else {
            crate::set_status(app, "Paste text failed: no active slide to paste into");
        }
    }
}

/// Inserts pasted text as a new, selected text object on the active slide.
/// Returns false when nothing was inserted (no active slide), so callers
/// only report success for a paste that actually landed.
fn insert_pasted_text(state: &GuiState, runs: Vec<StyledTextRun>) -> bool {
    let text: String = runs.iter().map(|run| run.text.as_str()).collect();
    if text.is_empty() {
        return false;
    }
    let lines = text.lines().count().max(1) as f32;
    let height = (36.0 + lines * 26.0).min(320.0);
    let mut session = state.session.borrow_mut();
    let count = session
        .document
        .active_slide()
        .map_or(1, |slide| slide.elements.len() + 1);
    let (x, y) = crate::added_object_origin(&session, (120.0, 220.0), (520.0, height));
    let mut element = crate::text_element(
        &format!("pasted-text-{count}"),
        ElementType::BodyText,
        &text,
        x,
        y,
        520.0,
        height,
    );
    element.set_runs(runs);
    if !session.add_element(element) {
        return false;
    }
    let (index, id) = session
        .document
        .active_slide()
        .map(|slide| {
            (
                slide.elements.len().saturating_sub(1),
                slide.elements.last().map(|element| element.id.clone()),
            )
        })
        .unwrap_or((0, None));
    state.selected_element.set(index);
    if let Some(id) = id {
        session.select_element(&id, false);
    }
    true
}

/// Writes styled runs as minimal HTML: `<b>`/`<i>`/`<u>`/`<s>` plus a
/// `<span style="color:…; font-family:…; font-size:…pt">` when a run carries
/// those. Line breaks become `<br>`.
pub(crate) fn runs_to_html(runs: &[StyledTextRun]) -> String {
    let mut out = String::new();
    for run in runs {
        if run.text.is_empty() {
            continue;
        }
        let mut html = escape_html(&run.text).replace('\n', "<br>");
        if run.strikethrough == Some(true) {
            html = format!("<s>{html}</s>");
        }
        if run.underline == Some(true) {
            html = format!("<u>{html}</u>");
        }
        if run.italic == Some(true) {
            html = format!("<i>{html}</i>");
        }
        if run.bold == Some(true) {
            html = format!("<b>{html}</b>");
        }
        let mut css = String::new();
        if let Some(color) = run.color.as_deref().and_then(parse_color_value) {
            css.push_str(&format!("color: {color}; "));
        }
        if let Some(family) = run.font_family.as_deref() {
            let family: String = family
                .chars()
                .filter(|ch| !matches!(ch, '"' | '\'' | '<' | '>' | ';'))
                .collect();
            let family = family.trim();
            if !family.is_empty() {
                css.push_str(&format!("font-family: {family}; "));
            }
        }
        if let Some(size) = run.font_size_pt {
            if size.is_finite() && size > 0.0 {
                let size = if (size - size.round()).abs() < 0.01 {
                    format!("{:.0}", size)
                } else {
                    format!("{size}")
                };
                css.push_str(&format!("font-size: {size}pt; "));
            }
        }
        if !css.is_empty() {
            html = format!("<span style=\"{}\">{html}</span>", css.trim());
        }
        out.push_str(&html);
    }
    out
}

fn escape_html(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

#[derive(Debug, Clone, Default)]
struct HtmlRunStyle {
    bold: bool,
    italic: bool,
    underline: bool,
    strikethrough: bool,
    color: Option<String>,
    font_family: Option<String>,
    font_size_pt: Option<f32>,
}

impl HtmlRunStyle {
    fn run(&self, text: String) -> StyledTextRun {
        StyledTextRun {
            text,
            font_family: self.font_family.clone(),
            font_size_pt: self.font_size_pt,
            bold: self.bold.then_some(true),
            italic: self.italic.then_some(true),
            underline: self.underline.then_some(true),
            strikethrough: self.strikethrough.then_some(true),
            color: self.color.clone(),
        }
    }
}

/// Parses minimal HTML into styled runs: `<b>`/`<i>`/`<u>`/`<s>`, `<span>`
/// and `<font>` inline styles (colour, family, size, weight, style,
/// decoration), `<br>` and paragraph breaks. Links, super/subscripts and
/// other tags flatten to their text, matching the Present row of the
/// rich-text capability matrix (`loom-text` capabilities).
pub(crate) fn html_to_styled_runs(html: &str) -> Vec<StyledTextRun> {
    let mut runs: Vec<StyledTextRun> = Vec::new();
    let mut style = HtmlRunStyle::default();
    // (tag name, style saved before the tag applied)
    let mut stack: Vec<(String, HtmlRunStyle)> = Vec::new();
    let mut skip_tag: Option<String> = None;
    let mut pending_break = false;
    let mut rest = html;
    while let Some(lt) = rest.find('<') {
        if skip_tag.is_none() {
            push_html_text_with_pending(&mut runs, &rest[..lt], &style, &mut pending_break);
        }
        let after_lt = &rest[lt + 1..];
        let Some(gt) = find_tag_end(after_lt) else {
            // Leave the incomplete tail to the final append below.
            rest = &rest[lt..];
            break;
        };
        let raw_tag = after_lt[..gt].trim();
        rest = &after_lt[gt + 1..];
        let closing = raw_tag.starts_with('/');
        let self_closing = raw_tag.ends_with('/');
        let name = raw_tag
            .trim_start_matches('/')
            .trim_end_matches('/')
            .split_whitespace()
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase();
        if name.is_empty() || name.starts_with('!') || name.starts_with('?') {
            continue;
        }
        if let Some(skip) = &skip_tag {
            if closing && &name == skip {
                skip_tag = None;
            }
            continue;
        }
        if closing {
            if matches!(name.as_str(), "p" | "div" | "li") {
                // Break before the next visible text (see pending_break).
                pending_break = true;
                pop_html_tag(&mut stack, &name, &mut style);
                continue;
            }
            pop_html_tag(&mut stack, &name, &mut style);
            continue;
        }
        match name.as_str() {
            "script" | "style" => {
                if !self_closing {
                    skip_tag = Some(name);
                }
            }
            "br" => push_html_text(&mut runs, "\n", &style),
            "p" | "div" | "li" => {
                // Only the last emitted run decides the break; empty
                // runs are never emitted, so no full-text rebuild needed.
                let trailing = runs.iter().rev().find_map(|run| run.text.chars().last());
                if trailing.is_some_and(|ch| ch != '\n') {
                    push_html_text(&mut runs, "\n", &style);
                }
                pending_break = false;
                stack.push((name, style.clone()));
            }
            "b" | "strong" => {
                stack.push((name, style.clone()));
                style.bold = true;
            }
            "i" | "em" => {
                stack.push((name, style.clone()));
                style.italic = true;
            }
            "u" => {
                stack.push((name, style.clone()));
                style.underline = true;
            }
            "s" | "del" | "strike" => {
                stack.push((name, style.clone()));
                style.strikethrough = true;
            }
            "span" => {
                stack.push((name.clone(), style.clone()));
                if let Some(css) = attr_value(raw_tag, "style") {
                    apply_css(&mut style, css);
                }
            }
            "font" => {
                stack.push((name.clone(), style.clone()));
                if let Some(color) = attr_value(raw_tag, "color").and_then(parse_color_value) {
                    style.color = Some(color);
                }
                if let Some(face) = attr_value(raw_tag, "face") {
                    if let Some(family) = parse_font_family(face) {
                        style.font_family = Some(family);
                    }
                }
                if let Some(size) =
                    attr_value(raw_tag, "size").and_then(|v| parse_font_size(v, style.font_size_pt))
                {
                    style.font_size_pt = Some(size);
                }
            }
            "hr" | "img" | "meta" | "link" | "input" | "col" => {}
            _ => {
                if !self_closing {
                    stack.push((name, style.clone()));
                }
            }
        }
    }
    if skip_tag.is_none() && !rest.is_empty() {
        push_html_text_with_pending(&mut runs, rest, &style, &mut pending_break);
    }
    loom_present_core::rich_text::normalize_runs(runs)
}

fn push_html_text(runs: &mut Vec<StyledTextRun>, raw: &str, style: &HtmlRunStyle) {
    let text = unescape_html(raw);
    if text.is_empty() {
        return;
    }
    runs.push(style.run(text));
}

/// Text push that first emits a pending block-close break, so inline
/// text after a block stays on its own line without a trailing newline
/// when nothing follows and without doubling between adjacent blocks.
fn push_html_text_with_pending(
    runs: &mut Vec<StyledTextRun>,
    raw: &str,
    style: &HtmlRunStyle,
    pending_break: &mut bool,
) {
    let text = unescape_html(raw);
    if text.is_empty() {
        return;
    }
    if *pending_break {
        *pending_break = false;
        let trailing = runs.iter().rev().find_map(|run| run.text.chars().last());
        if trailing.is_some_and(|ch| ch != '\n') {
            runs.push(style.run("\n".to_string()));
        }
    }
    runs.push(style.run(text));
}

/// Index of the `>` ending a tag, ignoring `>` inside quoted attribute
/// values (a quote only opens after `=`, so apostrophes in unquoted
/// values stay literal).
fn find_tag_end(after_lt: &str) -> Option<usize> {
    let mut quote: Option<u8> = None;
    let mut prev_significant: u8 = 0;
    for (i, &b) in after_lt.as_bytes().iter().enumerate() {
        match quote {
            Some(q) => {
                if b == q {
                    quote = None;
                    prev_significant = b;
                }
            }
            None => {
                if b == b'>' {
                    return Some(i);
                }
                if (b == b'"' || b == b'\'') && prev_significant == b'=' {
                    quote = Some(b);
                }
                if !b.is_ascii_whitespace() {
                    prev_significant = b;
                }
            }
        }
    }
    None
}

fn pop_html_tag(stack: &mut Vec<(String, HtmlRunStyle)>, name: &str, style: &mut HtmlRunStyle) {
    if let Some(position) = stack.iter().rposition(|(tag, _)| tag == name) {
        let (_, saved) = stack.drain(position..).next().expect("position checked");
        *style = saved;
    }
}

fn attr_value<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    // ASCII-lowercasing preserves byte indices, so the match position in the
    // lowered copy is a valid slice position in the original.
    let lower = tag.to_ascii_lowercase();
    let needle = format!("{}=", name.to_ascii_lowercase());
    let start = lower.find(&needle)? + needle.len();
    let rest = &tag[start..];
    match rest.as_bytes().first().copied() {
        Some(b'"') | Some(b'\'') => {
            let quote = rest.as_bytes()[0] as char;
            rest[1..].find(quote).map(|end| &rest[1..1 + end])
        }
        _ => Some(rest.split_whitespace().next().unwrap_or_default()),
    }
}

fn apply_css(style: &mut HtmlRunStyle, css: &str) {
    for declaration in css.split(';') {
        let Some((key, value)) = declaration.split_once(':') else {
            continue;
        };
        let key = key.trim().to_ascii_lowercase();
        let value = value.trim().trim_end_matches("!important").trim();
        match key.as_str() {
            "color" => {
                if let Some(color) = parse_color_value(value) {
                    style.color = Some(color);
                }
            }
            "font-family" => {
                if let Some(family) = parse_font_family(value) {
                    style.font_family = Some(family);
                }
            }
            "font-size" => {
                if let Some(size) = parse_font_size(value, style.font_size_pt) {
                    style.font_size_pt = Some(size);
                }
            }
            "font-weight" => {
                let numeric = value.parse::<i32>().unwrap_or(0);
                if value.eq_ignore_ascii_case("bold")
                    || value.eq_ignore_ascii_case("bolder")
                    || numeric >= 600
                {
                    style.bold = true;
                } else if value.eq_ignore_ascii_case("normal")
                    || value.eq_ignore_ascii_case("lighter")
                    || (numeric > 0 && numeric < 600)
                {
                    // Explicit reset overrides an inherited bold.
                    style.bold = false;
                }
            }
            "font-style" => {
                if value.eq_ignore_ascii_case("italic") || value.eq_ignore_ascii_case("oblique") {
                    style.italic = true;
                } else if value.eq_ignore_ascii_case("normal") {
                    style.italic = false;
                }
            }
            "text-decoration" | "text-decoration-line" => {
                let value = value.to_ascii_lowercase();
                if value.contains("underline") {
                    style.underline = true;
                }
                if value.contains("line-through") {
                    style.strikethrough = true;
                }
            }
            _ => {}
        }
    }
}

/// A `#RRGGBB` colour from `#RGB`, `#RRGGBB`, `rgb(…)`, or a common name.
fn parse_color_value(raw: &str) -> Option<String> {
    let value = raw.trim().trim_end_matches("!important").trim();
    if let Some(hex) = value.strip_prefix('#') {
        if hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Some(format!("#{}", hex.to_ascii_uppercase()));
        }
        if hex.len() == 3 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            let expanded: String = hex.chars().flat_map(|ch| [ch, ch]).collect();
            return Some(format!("#{}", expanded.to_ascii_uppercase()));
        }
        if hex.len() == 8 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Some(format!("#{}", hex[..6].to_ascii_uppercase()));
        }
        return None;
    }
    if let Some(list) = value
        .strip_prefix("rgb(")
        .and_then(|rest| rest.strip_suffix(')'))
    {
        let channels: Vec<u8> = list
            .split(',')
            .filter_map(|part| part.trim().parse().ok())
            .collect();
        if channels.len() == 3 {
            return Some(format!(
                "#{:02X}{:02X}{:02X}",
                channels[0], channels[1], channels[2]
            ));
        }
        return None;
    }
    let named = match value.to_ascii_lowercase().as_str() {
        "black" => "#000000",
        "white" => "#FFFFFF",
        "red" => "#FF0000",
        "green" => "#008000",
        "blue" => "#0000FF",
        "yellow" => "#FFFF00",
        "orange" => "#FFA500",
        "purple" | "violet" => "#800080",
        "gray" | "grey" => "#808080",
        "silver" => "#C0C0C0",
        "maroon" => "#800000",
        "navy" => "#000080",
        "teal" => "#008080",
        "lime" => "#00FF00",
        "aqua" | "cyan" => "#00FFFF",
        "magenta" | "fuchsia" => "#FF00FF",
        "pink" => "#FFC0CB",
        "brown" => "#A52A2A",
        _ => return None,
    };
    Some(named.to_string())
}

fn parse_font_family(raw: &str) -> Option<String> {
    let first = raw.split(',').next()?.trim();
    let first = first.trim_matches(|ch| ch == '"' || ch == '\'').trim();
    if first.is_empty() {
        return None;
    }
    loom_present_core::normalize_font_family(first).ok()
}

fn parse_font_size(raw: &str, inherited_pt: Option<f32>) -> Option<f32> {
    let value = raw.trim().to_ascii_lowercase();
    let (number, factor) = if let Some(number) = value.strip_suffix("pt") {
        (number, 1.0)
    } else if let Some(number) = value.strip_suffix("px") {
        (number, 0.75)
    } else if let Some(number) = value.strip_suffix("rem") {
        // Root-relative: always against the defined 16 pt root size.
        (number, 16.0)
    } else if let Some(number) = value.strip_suffix("em") {
        // Relative to the inherited size, not an unrelated constant.
        (number, inherited_pt.unwrap_or(16.0))
    } else {
        (value.as_str(), 1.0)
    };
    let size: f32 = number.trim().parse().ok()?;
    let size = size * factor;
    if !size.is_finite() || size <= 0.0 {
        return None;
    }
    Some(size.clamp(FONT_SIZE_RANGE.0, FONT_SIZE_RANGE.1))
}

fn unescape_html(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        let after = &rest[at + 1..];
        // Bounded candidate scan: a valid entity is alphanumerics and
        // '#' up to ';'. Stopping at the first other character keeps a
        // long chunk full of literal ampersands linear, not quadratic.
        let semi = after
            .find(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '#'))
            .filter(|&i| after[i..].starts_with(';'));
        let Some(semi) = semi else {
            out.push('&');
            rest = after;
            continue;
        };
        let entity = &after[..semi];
        match entity {
            "amp" => out.push('&'),
            "lt" => out.push('<'),
            "gt" => out.push('>'),
            "quot" => out.push('"'),
            "apos" => out.push('\''),
            "nbsp" => out.push(' '),
            _ => {
                let codepoint = entity
                    .strip_prefix("#x")
                    .or_else(|| entity.strip_prefix("#X"))
                    .and_then(|hex| u32::from_str_radix(hex, 16).ok())
                    .or_else(|| {
                        entity
                            .strip_prefix('#')
                            .and_then(|dec| dec.parse::<u32>().ok())
                    });
                match codepoint.and_then(char::from_u32) {
                    Some(ch) => out.push(ch),
                    None => {
                        out.push('&');
                        out.push_str(entity);
                        out.push(';');
                    }
                }
            }
        }
        rest = &after[semi + 1..];
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{empty_session, set_platform, wire_app_callbacks, DragState, FileFilter};
    use loom_clipboard::set_mock_clipboard_enabled;
    use loom_desktop::ScriptedFileDialogs;
    use loom_objects::chart::{Chart, ChartSeries, ChartType};
    use loom_objects::Table;
    use std::cell::{Cell, RefCell};

    fn make_test_app() -> (PresentApp, Rc<GuiState>) {
        set_platform();
        let app = PresentApp::new().expect("create app");
        let session = empty_session();
        let state = Rc::new(GuiState {
            session: RefCell::new(session.clone()),
            last_saved: RefCell::new(session.document),
            last_saved_transitions: RefCell::default(),
            pending_replacement: Cell::new(None),
            selected_element: Cell::new(0),
            inspector_available: Cell::new(true),
            save_path: RefCell::new(None),
            dialogs: Rc::new(ScriptedFileDialogs::default()),
            deck_filter: FileFilter::new("Deck", ["loomdeck"]).expect("filter"),
            pdf_filter: FileFilter::new("PDF", ["pdf"]).expect("filter"),
            menu_service: None,
            drag_state: RefCell::new(DragState::default()),
        });
        wire_app_callbacks(&app, &state);
        wire(&app, &state);
        (app, state)
    }

    #[test]
    fn test_present_paste_sheets_range_inserts_table_element() {
        set_mock_clipboard_enabled(true);
        let (app, state) = make_test_app();

        let mut table = Table::new(2, 2);
        table.set_cell_text(0, 0, "Col1");
        table.set_cell_text(0, 1, "Col2");
        table.set_cell_text(1, 0, "Val1");
        table.set_cell_text(1, 1, "Val2");

        let clip = ClipboardData::from_table(&table);
        write_clipboard(&clip).expect("write mock");

        app.invoke_paste();

        let session = state.session.borrow();
        let slide = session.document.active_slide().expect("active slide");
        let table_elem = slide
            .elements
            .iter()
            .find(|e| e.element_type == ElementType::Table)
            .expect("must contain Table element");
        let restored_tbl = table_elem.table().expect("table must parse");
        assert_eq!(restored_tbl.row_count(), 2);
        assert_eq!(restored_tbl.cell_text(0, 0).as_deref(), Some("Col1"));

        set_mock_clipboard_enabled(false);
    }

    #[test]
    fn test_present_paste_chart_inserts_chart_element() {
        set_mock_clipboard_enabled(true);
        let (app, state) = make_test_app();

        let chart = Chart::from_data(
            "chart-revenue",
            Some("Revenue Growth".into()),
            ChartType::Bar,
            vec!["2024".into(), "2025".into()],
            vec![ChartSeries {
                name: "Revenue".into(),
                values: vec![100.0, 150.0],
                color: None,
            }],
        );

        let clip = ClipboardData::from_chart(&chart);
        write_clipboard(&clip).expect("write mock");

        app.invoke_paste();

        let session = state.session.borrow();
        let slide = session.document.active_slide().expect("active slide");
        let chart_elem = slide
            .elements
            .iter()
            .find(|e| e.element_type == ElementType::Chart)
            .expect("must contain Chart element");
        let restored_chart = chart_elem.chart().expect("chart must parse");
        assert_eq!(restored_chart.title.as_deref(), Some("Revenue Growth"));
        assert_eq!(restored_chart.series.len(), 1);

        set_mock_clipboard_enabled(false);
    }

    #[test]
    fn rich_runs_round_trip_through_html() {
        let runs = vec![
            StyledTextRun::plain("Hello "),
            StyledTextRun {
                text: "bold red".into(),
                bold: Some(true),
                italic: Some(true),
                color: Some("#FF0000".into()),
                font_family: Some("Georgia".into()),
                font_size_pt: Some(20.0),
                ..Default::default()
            },
            StyledTextRun {
                text: " again".into(),
                underline: Some(true),
                ..Default::default()
            },
        ];
        let html = runs_to_html(&runs);
        assert!(html.contains("<b>"), "{html}");
        assert!(html.contains("color: #FF0000"), "{html}");
        assert!(html.contains("font-family: Georgia"), "{html}");
        assert!(html.contains("font-size: 20pt"), "{html}");

        let parsed = html_to_styled_runs(&html);
        let text: String = parsed.iter().map(|run| run.text.as_str()).collect();
        assert_eq!(text, "Hello bold red again");
        assert_eq!(parsed.len(), 3, "{parsed:?}");
        assert_eq!(parsed[0].bold, None);
        assert_eq!(parsed[1].text, "bold red");
        assert_eq!(parsed[1].bold, Some(true));
        assert_eq!(parsed[1].italic, Some(true));
        assert_eq!(parsed[1].color.as_deref(), Some("#FF0000"));
        assert_eq!(parsed[1].font_family.as_deref(), Some("Georgia"));
        assert_eq!(parsed[1].font_size_pt, Some(20.0));
        assert_eq!(parsed[2].underline, Some(true));
    }

    #[test]
    fn external_span_html_parses_colour_family_and_size() {
        let runs = html_to_styled_runs(
            "<p>Hi <span style=\"color: #ff0000; font-family: Georgia; font-size: 20pt\">Red</span> <b>Bold</b></p>",
        );
        let text: String = runs.iter().map(|run| run.text.as_str()).collect();
        assert_eq!(text, "Hi Red Bold", "{runs:?}");
        let red = runs.iter().find(|run| run.text == "Red").expect("red run");
        assert_eq!(red.color.as_deref(), Some("#FF0000"));
        assert_eq!(red.font_family.as_deref(), Some("Georgia"));
        assert_eq!(red.font_size_pt, Some(20.0));
        let bold = runs
            .iter()
            .find(|run| run.text == "Bold")
            .expect("bold run");
        assert_eq!(bold.bold, Some(true));
        assert_eq!(bold.color, None);
    }

    #[test]
    fn test_present_copy_text_writes_rich_html_and_paste_restores_runs() {
        set_mock_clipboard_enabled(true);
        let (app, state) = make_test_app();
        {
            let mut session = state.session.borrow_mut();
            let slide = session.document.active_slide_mut().expect("slide");
            slide.elements[0].set_runs(vec![
                StyledTextRun::plain("Hello "),
                StyledTextRun {
                    text: "bold red".into(),
                    bold: Some(true),
                    color: Some("#FF0000".into()),
                    font_family: Some("Georgia".into()),
                    font_size_pt: Some(20.0),
                    ..Default::default()
                },
            ]);
            let id = slide.elements[0].id.clone();
            session.select_element(&id, false);
        }

        app.invoke_copy();
        let clip = read_clipboard().expect("read clipboard");
        assert_eq!(clip.plain_text.as_deref(), Some("Hello bold red"));
        let html = clip.html.as_deref().expect("rich HTML written");
        assert!(html.contains("<b>bold red</b>"), "{html}");
        assert!(html.contains("color: #FF0000"), "{html}");

        app.invoke_paste();
        let session = state.session.borrow();
        let slide = session.document.active_slide().expect("slide");
        let pasted = slide
            .elements
            .iter()
            .find(|element| element.id != "elem-1" && element.content == "Hello bold red")
            .unwrap_or_else(|| {
                panic!(
                    "pasted text element missing: {:?}",
                    slide.elements.iter().map(|e| &e.id).collect::<Vec<_>>()
                )
            });
        assert_eq!(pasted.element_type, ElementType::BodyText);
        assert_eq!(pasted.runs.len(), 2, "{:?}", pasted.runs);
        assert_eq!(pasted.runs[1].text, "bold red");
        assert_eq!(pasted.runs[1].bold, Some(true));
        assert_eq!(pasted.runs[1].color.as_deref(), Some("#FF0000"));
        assert_eq!(pasted.runs[1].font_family.as_deref(), Some("Georgia"));
        assert_eq!(pasted.runs[1].font_size_pt, Some(20.0));

        set_mock_clipboard_enabled(false);
    }

    #[test]
    fn test_present_paste_plain_text_inserts_plain_text_element() {
        set_mock_clipboard_enabled(true);
        let (app, state) = make_test_app();
        let clip = ClipboardData {
            plain_text: Some("Plain pasted".into()),
            ..Default::default()
        };
        write_clipboard(&clip).expect("write mock");

        app.invoke_paste();

        let session = state.session.borrow();
        let slide = session.document.active_slide().expect("slide");
        let pasted = slide
            .elements
            .iter()
            .find(|element| element.content == "Plain pasted")
            .expect("plain text element pasted");
        assert_eq!(pasted.element_type, ElementType::BodyText);
        assert_eq!(pasted.runs.len(), 1, "{:?}", pasted.runs);
        assert_eq!(pasted.runs[0].bold, None);
        assert_eq!(pasted.runs[0].color, None);

        set_mock_clipboard_enabled(false);
    }

    #[test]
    fn test_present_copy_table_writes_multiformat_for_sheets() {
        set_mock_clipboard_enabled(true);
        let (app, state) = make_test_app();

        let mut table = Table::new(2, 2);
        table.set_cell_text(0, 0, "PresentA");
        table.set_cell_text(1, 1, "PresentB");

        let elem_id = state
            .session
            .borrow_mut()
            .insert_table(table)
            .expect("inserted");
        state.session.borrow_mut().selected_elements = vec![elem_id];

        app.invoke_copy();

        let clip = read_clipboard().expect("read clipboard");
        assert!(
            clip.loom_objects_json.is_some(),
            "must write private format"
        );
        assert!(clip.html.is_some(), "must write HTML table");
        assert!(clip.tsv.is_some(), "must write TSV");

        let sheets_tbl = clip.to_table().expect("parseable by sheets");
        assert_eq!(sheets_tbl.cell_text(0, 0).as_deref(), Some("PresentA"));
        assert_eq!(sheets_tbl.cell_text(1, 1).as_deref(), Some("PresentB"));

        set_mock_clipboard_enabled(false);
    }

    #[test]
    fn html_parser_ignores_quoted_gt_and_keeps_incomplete_tail_once() {
        let runs = html_to_styled_runs("<span title=\"a > b\" style=\"color:red\">Hi</span>");
        let hi = runs.iter().find(|run| run.text == "Hi").expect("Hi run");
        assert_eq!(hi.color.as_deref(), Some("#FF0000"), "{runs:?}");
        let runs = html_to_styled_runs("<b>Hi<");
        let text: String = runs.iter().map(|run| run.text.as_str()).collect();
        assert_eq!(text, "Hi<", "{runs:?}");
    }

    #[test]
    fn html_parser_block_breaks_pending_and_not_doubled() {
        let text_of = |html: &str| {
            html_to_styled_runs(html)
                .iter()
                .map(|run| run.text.clone())
                .collect::<String>()
        };
        assert_eq!(text_of("<p>First</p>Second"), "First\nSecond");
        assert_eq!(text_of("<p>A</p><p>B</p>"), "A\nB");
        assert_eq!(text_of("<p>A</p>"), "A");
    }

    #[test]
    fn html_parser_normal_weight_and_style_reset_inherited() {
        let runs = html_to_styled_runs(
            "<b>A<span style=\"font-weight:normal\">B</span>C</b><i>X<span style=\"font-style:normal\">Y</span></i>",
        );
        let run = |text: &str| runs.iter().find(|r| r.text == text).expect(text);
        assert_ne!(run("B").bold, Some(true), "{runs:?}");
        assert_eq!(run("C").bold, Some(true));
        assert_ne!(run("Y").italic, Some(true), "{runs:?}");
    }

    #[test]
    fn html_parser_em_resolves_against_inherited_size() {
        let runs = html_to_styled_runs(
            "<span style=\"font-size:24pt\"><span style=\"font-size:1em\">A</span><span style=\"font-size:2rem\">B</span></span>",
        );
        let a = runs.iter().find(|run| run.text == "A").expect("A run");
        assert_eq!(a.font_size_pt, Some(24.0), "{runs:?}");
        let b = runs.iter().find(|run| run.text == "B").expect("B run");
        assert_eq!(b.font_size_pt, Some(32.0), "{runs:?}");
    }

    #[test]
    fn html_unescape_bounds_entity_scan() {
        assert_eq!(
            unescape_html("&amp; & &#65; &#x42; &unknown; &amp"),
            "& & A B &unknown; &amp"
        );
        let amps = format!("{}x", "&".repeat(100));
        assert_eq!(unescape_html(&amps), amps);
    }

    #[test]
    fn paste_bold_html_without_table_stays_rich_text() {
        set_mock_clipboard_enabled(true);
        let (app, state) = make_test_app();
        let before = state
            .session
            .borrow()
            .document
            .active_slide()
            .unwrap()
            .elements
            .len();
        write_clipboard(&ClipboardData {
            plain_text: Some("Hello".into()),
            html: Some("<b>Hello</b>".into()),
            ..Default::default()
        })
        .expect("write mock");
        app.invoke_paste();
        let session = state.session.borrow();
        let slide = session.document.active_slide().expect("slide");
        assert_eq!(slide.elements.len(), before + 1);
        let pasted = slide.elements.last().expect("pasted element");
        assert_eq!(pasted.element_type, ElementType::BodyText);
        assert_eq!(pasted.runs.first().and_then(|run| run.bold), Some(true));
        set_mock_clipboard_enabled(false);
    }

    #[test]
    fn paste_single_row_and_multi_row_tsv_insert_tables() {
        set_mock_clipboard_enabled(true);
        let (app, state) = make_test_app();
        write_clipboard(&ClipboardData {
            plain_text: Some("a\tb".into()),
            tsv: Some("a\tb".into()),
            ..Default::default()
        })
        .expect("write mock");
        app.invoke_paste();
        {
            let session = state.session.borrow();
            let slide = session.document.active_slide().expect("slide");
            let table_elem = slide
                .elements
                .iter()
                .find(|e| e.element_type == ElementType::Table)
                .expect("single-row TSV table pasted");
            let table = table_elem.table().expect("table parses");
            assert_eq!((table.row_count(), table.col_count()), (1, 2));
        }
        write_clipboard(&ClipboardData {
            plain_text: Some("a\tb\nc\td".into()),
            tsv: Some("a\tb\nc\td".into()),
            ..Default::default()
        })
        .expect("write mock");
        app.invoke_paste();
        let session = state.session.borrow();
        let slide = session.document.active_slide().expect("slide");
        let tables: Vec<_> = slide
            .elements
            .iter()
            .filter(|e| e.element_type == ElementType::Table)
            .collect();
        assert_eq!(tables.len(), 2, "multi-row TSV paste must not panic");
        assert_eq!(tables[1].table().expect("table parses").row_count(), 2);
        set_mock_clipboard_enabled(false);
    }

    #[test]
    fn paste_without_active_slide_reports_failure() {
        set_mock_clipboard_enabled(true);
        let (app, state) = make_test_app();
        state.session.borrow_mut().document.slides.clear();
        write_clipboard(&ClipboardData {
            plain_text: Some("nowhere to paste".into()),
            ..Default::default()
        })
        .expect("write mock");
        app.invoke_paste();
        assert!(
            app.get_status_left().contains("Paste text failed"),
            "status: {}",
            app.get_status_left()
        );
        set_mock_clipboard_enabled(false);
    }

    #[test]
    fn copy_resolves_inherited_object_family_but_keeps_overrides() {
        set_mock_clipboard_enabled(true);
        let (app, state) = make_test_app();
        {
            let mut session = state.session.borrow_mut();
            let slide = session.document.active_slide_mut().expect("slide");
            slide.elements[0].style.font_family = Some("Georgia".into());
            slide.elements[0].style.bold = Some(true);
            slide.elements[0].set_runs(vec![
                StyledTextRun::plain("inherit "),
                StyledTextRun {
                    text: "explicit".into(),
                    font_family: Some("Menlo".into()),
                    bold: Some(false),
                    ..Default::default()
                },
            ]);
            let id = slide.elements[0].id.clone();
            session.select_element(&id, false);
        }
        app.invoke_copy();
        let clip = read_clipboard().expect("read clipboard");
        let html = clip.html.as_deref().expect("rich HTML written");
        assert!(html.contains("font-family: Georgia"), "{html}");
        assert!(html.contains("font-family: Menlo"), "{html}");
        assert!(html.contains("<b>inherit </b>"), "{html}");
        assert!(!html.contains("<b>explicit</b>"), "{html}");
        set_mock_clipboard_enabled(false);
    }
}
