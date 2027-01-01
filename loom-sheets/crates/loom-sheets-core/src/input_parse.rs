//! Locale-aware user input recognition for typed values and CSV import.
//!
//! Recognizes percentages (`12%`), currency (`$5`, `($5.00)`, `€10`, `£25`),
//! en-US thousands grouping (`1,234`) and parenthesized accounting
//! negatives (`(5)`), ISO & common dates (`2026-01-02`, `01/02/2026`), times
//! (`14:30`, `1:30 PM`), fractions (`1/2`, `1 1/2`), and forced text via
//! leading apostrophe (`'12%`). This is the typed-input path only; the
//! formula parser is unaffected (commas stay argument separators there).

use crate::dates::ymd_to_serial;
use crate::number_text::parse_finite_number;
use crate::style::{CellStyle, NumberFormat};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedUserInput {
    pub raw: String,
    pub text: bool,
    pub number_format: Option<NumberFormat>,
    pub decimal_places: Option<u8>,
}

impl ParsedUserInput {
    fn plain(raw: impl Into<String>) -> Self {
        Self {
            raw: raw.into(),
            text: false,
            number_format: None,
            decimal_places: None,
        }
    }
}

pub fn parse_user_input(input: &str) -> ParsedUserInput {
    if input.is_empty() || input.starts_with('=') {
        return ParsedUserInput::plain(input);
    }
    if let Some(rest) = input.strip_prefix('\'') {
        return ParsedUserInput {
            raw: rest.to_string(),
            text: true,
            number_format: None,
            decimal_places: None,
        };
    }
    let trimmed = input.trim();
    if trimmed.is_empty()
        || parse_finite_number(trimmed).is_some()
        || trimmed.eq_ignore_ascii_case("true")
        || trimmed.eq_ignore_ascii_case("false")
    {
        return ParsedUserInput::plain(input);
    }
    if let Some(parsed) = try_percentage(trimmed) {
        return parsed;
    }
    if let Some(parsed) = try_currency(trimmed) {
        return parsed;
    }
    if let Some(val) = parse_grouped_or_parenthesized(trimmed) {
        return ParsedUserInput::plain(val.to_string());
    }
    if let Some(parsed) = try_date(trimmed) {
        return parsed;
    }
    if let Some(parsed) = try_time(trimmed) {
        return parsed;
    }
    if let Some(parsed) = try_fraction(trimmed) {
        return parsed;
    }
    ParsedUserInput::plain(input)
}

fn decimal_count(s: &str) -> u8 {
    s.split_once('.')
        .map_or(0, |(_, frac)| frac.trim().len().min(6) as u8)
}

/// A typed number with en-US thousands grouping (`1,234`, `-1,234.5`) or
/// as a parenthesized accounting negative (`(5)`, `(1,234.50)`). Grouping
/// is strict — first group 1–3 digits, later groups exactly 3 — so `1,2`
/// and `12,34` stay text. A parenthesized body carries no sign of its own.
fn parse_grouped_or_parenthesized_with_body(s: &str) -> Option<(f64, &str)> {
    let (neg, body) = match s.strip_prefix('(').and_then(|t| t.strip_suffix(')')) {
        Some(inner) => {
            let inner = inner.trim();
            if inner.starts_with(['-', '+', '(']) {
                return None;
            }
            (true, inner)
        }
        None => (false, s),
    };
    let val = if body.contains(',') {
        parse_grouped_number(body)?
    } else {
        parse_finite_number(body)?
    };
    Some((if neg { -val } else { val }, body))
}

fn parse_grouped_or_parenthesized(s: &str) -> Option<f64> {
    parse_grouped_or_parenthesized_with_body(s).map(|(v, _)| v)
}

fn parse_grouped_number(s: &str) -> Option<f64> {
    let (sign, body) = if let Some(rest) = s.strip_prefix('-') {
        ("-", rest)
    } else if let Some(rest) = s.strip_prefix('+') {
        ("+", rest)
    } else {
        ("", s)
    };
    let (int_part, frac_part) = match body.split_once('.') {
        Some((i, f)) => (i, Some(f)),
        None => (body, None),
    };
    if frac_part.is_some_and(|f| !f.bytes().all(|b| b.is_ascii_digit())) {
        return None;
    }
    let mut groups = int_part.split(',');
    let first = groups.next()?;
    if first.is_empty() || first.len() > 3 || !first.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    for group in groups {
        if group.len() != 3 || !group.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
    }
    let cleaned = format!("{sign}{}", body.replace(',', ""));
    parse_finite_number(&cleaned)
}

fn try_percentage(s: &str) -> Option<ParsedUserInput> {
    let body = s.strip_suffix('%')?.trim();
    let (val, num_body) = parse_grouped_or_parenthesized_with_body(body)?;
    let dec = decimal_count(num_body);
    Some(ParsedUserInput {
        raw: (val / 100.0).to_string(),
        text: false,
        number_format: Some(NumberFormat::Percentage),
        decimal_places: Some(dec),
    })
}

fn try_currency(s: &str) -> Option<ParsedUserInput> {
    let (neg, inner) = match s.strip_prefix('(').and_then(|t| t.strip_suffix(')')) {
        Some(i) => (true, i.trim()),
        None => (false, s),
    };
    let (sign_neg, rest) = if let Some(r) = inner.strip_prefix('-') {
        (true, r.trim())
    } else if let Some(r) = inner.strip_prefix('+') {
        (false, r.trim())
    } else {
        (false, inner)
    };
    let (format, rest) = [
        ('$', NumberFormat::Currency),
        ('€', NumberFormat::CurrencyEuro),
        ('£', NumberFormat::CurrencyPound),
    ]
    .into_iter()
    .find_map(|(symbol, format)| Some((format, rest.strip_prefix(symbol)?.trim())))?;
    let (rest, post_neg) = if let Some(r) = rest.strip_prefix('-') {
        (r.trim(), true)
    } else {
        (rest, false)
    };
    // One negative marker only, and grouping only in threes.
    let markers = usize::from(neg) + usize::from(sign_neg) + usize::from(post_neg);
    if markers > 1 || rest.starts_with(['-', '+']) {
        return None;
    }
    let cleaned = rest.replace(',', "");
    let val = if rest.contains(',') {
        parse_grouped_number(rest)?
    } else {
        parse_finite_number(&cleaned)?
    };
    let final_val = if markers == 1 { -val } else { val };
    let dec = decimal_count(cleaned.split(['e', 'E']).next().unwrap_or_default());
    Some(ParsedUserInput {
        raw: final_val.to_string(),
        text: false,
        number_format: Some(format),
        decimal_places: Some(dec),
    })
}

/// Unsigned ASCII digits; Rust's integer parsing also takes a leading `+`.
fn digits(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit())
}

fn try_date(s: &str) -> Option<ParsedUserInput> {
    fn as_date(y: i64, m: i64, d: i64) -> Option<ParsedUserInput> {
        // 1900-02-29 is Excel's phantom leap day; it has a serial.
        if (1..=12).contains(&m)
            && d >= 1
            && (d <= crate::dates::days_in_month(y, m) || (y, m, d) == (1900, 2, 29))
        {
            if let Some(serial) = ymd_to_serial(y, m, d) {
                return Some(ParsedUserInput {
                    raw: serial.to_string(),
                    text: false,
                    number_format: Some(NumberFormat::DateIso),
                    decimal_places: None,
                });
            }
        }
        None
    }
    // ISO: YYYY-MM-DD
    let parts: Vec<&str> = s.split('-').collect();
    if parts.len() == 3 && parts[0].len() == 4 && parts.iter().all(|p| digits(p)) {
        if let (Ok(y), Ok(m), Ok(d)) = (
            parts[0].parse::<i64>(),
            parts[1].parse::<i64>(),
            parts[2].parse::<i64>(),
        ) {
            if let Some(parsed) = as_date(y, m, d) {
                return Some(parsed);
            }
        }
    }
    // en-US: M/D/YYYY (the locale Loom follows for DATEVALUE). Requires a
    // 4-digit year so plain fractions (`1/2`) stay fractions, and a valid
    // month/day so invalid dates stay text.
    let parts: Vec<&str> = s.split('/').collect();
    if parts.len() == 3 && parts[2].len() == 4 && parts.iter().all(|p| digits(p)) {
        if let (Ok(m), Ok(d), Ok(y)) = (
            parts[0].parse::<i64>(),
            parts[1].parse::<i64>(),
            parts[2].parse::<i64>(),
        ) {
            if let Some(parsed) = as_date(y, m, d) {
                return Some(parsed);
            }
        }
    }
    None
}

fn try_time(s: &str) -> Option<ParsedUserInput> {
    let upper = s.to_ascii_uppercase();
    let (is_pm, is_am, body) = if let Some(b) = upper.strip_suffix("PM") {
        (true, false, b.trim())
    } else if let Some(b) = upper.strip_suffix("AM") {
        (false, true, b.trim())
    } else {
        (false, false, upper.as_str())
    };
    let parts: Vec<&str> = body.split(':').collect();
    if (parts.len() != 2 && parts.len() != 3) || !parts.iter().all(|p| digits(p)) {
        return None;
    }
    let mut h: u32 = parts[0].parse().ok()?;
    let m: u32 = parts[1].parse().ok()?;
    let sec: u32 = if parts.len() == 3 {
        parts[2].parse().ok()?
    } else {
        0
    };
    if m >= 60 || sec >= 60 {
        return None;
    }
    if is_am || is_pm {
        if h == 0 || h > 12 {
            return None;
        }
        if is_am && h == 12 {
            h = 0;
        } else if is_pm && h < 12 {
            h += 12;
        }
    } else if h >= 24 {
        return None;
    }
    let frac = (h * 3600 + m * 60 + sec) as f64 / 86_400.0;
    Some(ParsedUserInput {
        raw: frac.to_string(),
        text: false,
        number_format: Some(NumberFormat::Time),
        decimal_places: None,
    })
}

fn try_fraction(s: &str) -> Option<ParsedUserInput> {
    // One leading sign covers the whole value: `-0 1/2` is -0.5.
    let (sign, body) = match s.strip_prefix('-') {
        Some(body) => (-1.0, body),
        None => (1.0, s.strip_prefix('+').unwrap_or(s)),
    };
    let (whole, frac_part) = match body.split_once(' ') {
        Some((w, f)) => (w.trim(), f.trim()),
        None => ("0", body),
    };
    let (num_s, den_s) = frac_part.split_once('/')?;
    let (num_s, den_s) = (num_s.trim(), den_s.trim());
    if !(digits(whole) && digits(num_s) && digits(den_s)) {
        return None;
    }
    let num: i64 = num_s.parse().ok()?;
    let den: i64 = den_s.parse().ok()?;
    if den == 0 {
        return None;
    }
    let val = sign * (parse_finite_number(whole)? + num as f64 / den as f64);
    Some(ParsedUserInput::plain(val.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{evaluate, CellRef, Sheet, Value};

    fn raw_of(input: &str) -> String {
        parse_user_input(input).raw
    }

    #[test]
    fn thousands_separator_and_accounting_negatives_parse_as_numbers() {
        // #132: en-US grouping and parenthesized negatives are numbers.
        assert_eq!(raw_of("1,234"), "1234");
        assert_eq!(raw_of("1,234,567.89"), "1234567.89");
        assert_eq!(raw_of("-1,234"), "-1234");
        assert_eq!(raw_of("(5)"), "-5");
        assert_eq!(raw_of("(1,234.50)"), "-1234.5");
        assert!(!parse_user_input("1,234").text);
        assert_eq!(
            parse_user_input("1,234%").number_format,
            Some(NumberFormat::Percentage)
        );
        assert_eq!(raw_of("1,234%"), "12.34");
    }

    #[test]
    fn malformed_grouping_stays_text() {
        // `1,2` is not en-US grouping (and not a decimal comma here).
        for input in ["1,2", "12,34", ",234", "1,2345", "(-5)", "(5"] {
            assert_eq!(raw_of(input), input, "{input:?} must stay text");
            assert_eq!(parse_user_input(input).number_format, None);
        }
    }

    #[test]
    fn typed_values_evaluate_as_numbers() {
        let mut sheet = Sheet::new("t");
        sheet.set_user_input(CellRef::parse("A1").unwrap(), "1,234");
        sheet.set_user_input(CellRef::parse("A2").unwrap(), "(5)");
        let vals = evaluate(&sheet);
        assert_eq!(
            vals.get(&CellRef::parse("A1").unwrap()),
            Some(&Value::Number(1234.0))
        );
        assert_eq!(
            vals.get(&CellRef::parse("A2").unwrap()),
            Some(&Value::Number(-5.0))
        );
    }

    #[test]
    fn iso_date_text_reparses_to_the_same_serial() {
        // The formula bar shows the formatted date for a typed date cell
        // (#132); committing that text must round-trip to the same serial.
        let parsed = parse_user_input("2026-01-02");
        assert_eq!(parsed.raw, "46024");
        assert_eq!(parsed.number_format, Some(NumberFormat::DateIso));
        let shown = crate::style::CellStyle {
            number_format: NumberFormat::DateIso,
            ..crate::style::CellStyle::default()
        }
        .format_value(&parsed.raw);
        assert_eq!(shown, "2026-01-02");
        assert_eq!(raw_of(&shown), "46024");
    }
}

#[cfg(test)]
mod wave_c3_input_parse_tests {
    use super::*;

    #[test]
    fn deeply_nested_parens_do_not_overflow_stack_and_accounting_pct_keeps_precision() {
        let deep = format!("{}5{}", "(".repeat(15_000), ")".repeat(15_000));
        let parsed = parse_user_input(&deep);
        assert!(!parsed.raw.is_empty());

        let pct = parse_user_input("(1.25)%");
        assert_eq!(pct.raw, "-0.0125");
        assert_eq!(pct.number_format, Some(crate::NumberFormat::Percentage));
        assert_eq!(pct.decimal_places, Some(2));
    }
}

/// The style a typed number format gives a cell, or `None` when the cell keeps
/// its style.
///
/// A typed format applies to a General cell, taking the typed decimal places.
/// A typed currency symbol also replaces the symbol of a cell that already has
/// a currency format, keeping that cell's decimal places. Every other format
/// (percentage, date, time, number, ...) is left alone.
///
/// The file does not record whether a currency format was typed or chosen from
/// the menu, so a menu-chosen currency is replaced by a typed symbol too.
pub fn style_for_typed_format(
    current: &CellStyle,
    format: NumberFormat,
    decimals: Option<u8>,
) -> Option<CellStyle> {
    let mut style = current.clone();
    if current.number_format == NumberFormat::General {
        style.number_format = format;
        if let Some(decimals) = decimals {
            style.decimal_places = Some(decimals);
        }
    } else if current.number_format.is_currency() && format.is_currency() {
        style.number_format = format;
    } else {
        return None;
    }
    (style != *current).then_some(style)
}

#[cfg(test)]
mod currency_symbol_tests {
    use super::*;
    use crate::{format_cell_display, NumberFormat};

    #[test]
    fn a_typed_currency_keeps_its_symbol() {
        for (input, format, shown) in [
            ("$5", NumberFormat::Currency, "$5.00"),
            ("€10", NumberFormat::CurrencyEuro, "€10.00"),
            ("-£2,500", NumberFormat::CurrencyPound, "-£2,500.00"),
        ] {
            let parsed = parse_user_input(input);
            assert_eq!(parsed.number_format, Some(format), "{input}");
            assert_eq!(format_cell_display(&parsed.raw, format), shown);
        }
    }

    #[test]
    fn a_typed_symbol_replaces_an_earlier_inferred_symbol_and_keeps_decimals() {
        let mut sheet = crate::Sheet::new("Sheet1");
        let cell = crate::CellRef::parse("A1").unwrap();
        sheet.set_user_input(cell, "€10.50");
        assert_eq!(
            sheet.cell_style(cell).number_format,
            NumberFormat::CurrencyEuro
        );
        sheet.set_user_input(cell, "$25");
        let style = sheet.cell_style(cell);
        assert_eq!(style.number_format, NumberFormat::Currency);
        assert_eq!(sheet.raw(cell), Some("25"));
        assert_eq!(style.format_value("25"), "$25.00");

        // A decimal place count the user already chose survives the swap.
        sheet.set_cell_style(
            cell,
            crate::style::CellStyle {
                number_format: NumberFormat::CurrencyEuro,
                decimal_places: Some(0),
                ..Default::default()
            },
        );
        sheet.set_user_input(cell, "$25.50");
        let style = sheet.cell_style(cell);
        assert_eq!(style.number_format, NumberFormat::Currency);
        assert_eq!(style.decimal_places, Some(0));
    }

    #[test]
    fn a_typed_symbol_leaves_a_non_currency_format_alone() {
        let mut sheet = crate::Sheet::new("Sheet1");
        let cell = crate::CellRef::parse("A1").unwrap();
        sheet.set_cell_style(
            cell,
            crate::style::CellStyle {
                number_format: NumberFormat::Percentage,
                ..Default::default()
            },
        );
        sheet.set_user_input(cell, "$25");
        assert_eq!(
            sheet.cell_style(cell).number_format,
            NumberFormat::Percentage
        );
    }
}

#[cfg(test)]
mod typed_edge_case_tests {
    //! Typed-input edge cases from issue #199, checked against Excel's
    //! en-US results. Invalid forms are kept as typed, never a signed number.
    use super::*;

    /// Not recognised as a typed number: the input is kept exactly as typed.
    fn is_text(input: &str) -> bool {
        let parsed = parse_user_input(input);
        parsed.number_format.is_none() && parsed.raw == input
    }

    fn raw_of(input: &str) -> String {
        parse_user_input(input).raw
    }

    #[test]
    fn double_negative_currency_is_not_positive() {
        assert!(is_text("(-$5)"), "two negative markers are text");
        assert!(is_text("($-5)"), "two negative markers are text");
        assert_eq!(raw_of("($5)"), "-5");
        assert_eq!(raw_of("-$5"), "-5");
        assert_eq!(raw_of("$-5"), "-5");
    }

    #[test]
    fn currency_grouping_is_only_in_threes() {
        assert!(is_text("$1,2"));
        assert!(is_text("$12,34,5"));
        assert_eq!(raw_of("$1,234"), "1234");
        assert_eq!(raw_of("$1,234,567"), "1234567");
    }

    #[test]
    fn euro_and_pound_keep_their_symbol_format() {
        assert_eq!(
            parse_user_input("€5").number_format,
            Some(NumberFormat::CurrencyEuro)
        );
        assert_eq!(
            parse_user_input("£5").number_format,
            Some(NumberFormat::CurrencyPound)
        );
    }

    #[test]
    fn currency_decimals_ignore_the_exponent() {
        assert_eq!(parse_user_input("$1.5e2").decimal_places, Some(1));
    }

    #[test]
    fn impossible_calendar_dates_stay_text() {
        assert!(is_text("2026-02-31"));
        assert!(is_text("04/31/2026"));
        assert!(!is_text("2024-02-29"), "leap day is a real date");
    }

    #[test]
    fn fractions_take_one_sign_and_reject_signed_numerators() {
        assert_eq!(raw_of("-0 1/2"), "-0.5");
        assert_eq!(raw_of("-1 1/2"), "-1.5");
        assert!(is_text("1 -1/2"));
        assert!(is_text("1e3 1/2"));
    }

    #[test]
    fn signed_time_and_date_parts_are_text() {
        assert!(is_text("+14:+30"));
        assert!(is_text("2026-+01-+02"));
    }
}
