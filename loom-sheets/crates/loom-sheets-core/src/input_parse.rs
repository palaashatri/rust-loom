//! Locale-aware user input recognition for typed values and CSV import.
//!
//! Recognizes percentages (`12%`), currency (`$5`, `($5.00)`, `€10`, `£25`),
//! ISO & common dates (`2026-01-02`, `01/02/2026`), times (`14:30`, `1:30 PM`),
//! fractions (`1/2`, `1 1/2`), and forced text via leading apostrophe (`'12%`).

use crate::dates::ymd_to_serial;
use crate::number_text::parse_finite_number;
use crate::style::NumberFormat;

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

fn try_percentage(s: &str) -> Option<ParsedUserInput> {
    let body = s.strip_suffix('%')?.trim();
    let val = parse_finite_number(body)?;
    let dec = decimal_count(body);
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
    let rest = rest
        .strip_prefix('$')
        .or_else(|| rest.strip_prefix('€'))
        .or_else(|| rest.strip_prefix('£'))?
        .trim();
    let (rest, post_neg) = if let Some(r) = rest.strip_prefix('-') {
        (r.trim(), true)
    } else {
        (rest, false)
    };
    let cleaned = rest.replace(',', "");
    let val = parse_finite_number(&cleaned)?;
    let final_val = if neg ^ sign_neg ^ post_neg { -val } else { val };
    let dec = decimal_count(&cleaned);
    Some(ParsedUserInput {
        raw: final_val.to_string(),
        text: false,
        number_format: Some(NumberFormat::Currency),
        decimal_places: Some(dec),
    })
}

fn try_date(s: &str) -> Option<ParsedUserInput> {
    fn as_date(y: i64, m: i64, d: i64) -> Option<ParsedUserInput> {
        if (1..=12).contains(&m) && (1..=31).contains(&d) {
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
    if parts.len() == 3 && parts[0].len() == 4 {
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
    if parts.len() == 3 && parts[2].len() == 4 {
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
    if parts.len() != 2 && parts.len() != 3 {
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
    let (whole, frac_part) = match s.split_once(' ') {
        Some((w, f)) => (parse_finite_number(w.trim())?, f.trim()),
        None => (0.0, s),
    };
    if whole.fract() != 0.0 {
        return None;
    }
    let (num_s, den_s) = frac_part.split_once('/')?;
    let num: i64 = num_s.trim().parse().ok()?;
    let den: i64 = den_s.trim().parse().ok()?;
    if den <= 0 {
        return None;
    }
    let sign = if whole < 0.0 { -1.0 } else { 1.0 };
    let val = whole + sign * (num as f64 / den as f64);
    Some(ParsedUserInput::plain(val.to_string()))
}
