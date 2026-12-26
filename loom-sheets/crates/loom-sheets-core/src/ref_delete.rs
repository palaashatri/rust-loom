//! Rewrites formula references when a row or column is deleted.

use crate::{MAX_COLUMNS, MAX_ROWS};

/// The zero-based row or column being removed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeletedLine {
    Row(u32),
    Col(u32),
}

/// Whether a sheet qualifier names the sheet called `edited`.
///
/// This is the evaluator's rule: a qualifier is unquoted (`''` is an escaped
/// apostrophe), then compared case-insensitively with the tab name. A tab
/// literally named `'Data'` is therefore not the tab named `Data`.
fn qualifier_names(qualifier: &str, edited: &str) -> bool {
    let name = match qualifier
        .strip_prefix('\'')
        .and_then(|tail| tail.strip_suffix('\''))
    {
        Some(inner) => inner.replace("''", "'"),
        None => qualifier.to_string(),
    };
    name.to_lowercase() == edited.to_lowercase()
}

/// `formula`, found on sheet `host`, after `line` is deleted from sheet `edited`.
///
/// References past the deleted line move by one, `$` ones included, because the
/// data itself moved. Ranges that span it shrink. A reference to nothing but the
/// deleted line becomes `#REF!`. Text that changes nothing is returned as is.
pub fn delete_in_formula(formula: &str, line: DeletedLine, host: &str, edited: &str) -> String {
    if !formula.starts_with('=') {
        return formula.to_string();
    }
    let bytes = formula.as_bytes();
    let host_is_edited = host.to_lowercase() == edited.to_lowercase();
    let mut out = String::with_capacity(formula.len());
    let (mut copied, mut i) = (0, 0);
    // Where the pending `Sheet!` qualifier starts, and whether it names `edited`.
    let mut qualifier: Option<(usize, bool)> = None;
    while i < bytes.len() {
        match bytes[i] {
            b'"' => i = skip_quoted(bytes, i, b'"'),
            b'\'' => {
                let end = skip_quoted(bytes, i, b'\'');
                let bang = skip_spaces(bytes, end);
                if bytes.get(bang) == Some(&b'!') {
                    qualifier = Some((i, qualifier_names(&formula[i..end], edited)));
                    i = bang + 1;
                } else {
                    i = end;
                }
            }
            byte if is_word(byte) => {
                let end = word_end(bytes, i);
                let after = skip_spaces(bytes, end);
                match bytes.get(after) {
                    Some(b'!') => {
                        qualifier = Some((i, qualifier_names(&formula[i..end], edited)));
                        i = after + 1;
                        continue;
                    }
                    // A function name such as `LOG10(` or `LOG10 (`.
                    Some(b'(') => {
                        i = end;
                        qualifier = None;
                        continue;
                    }
                    _ => {}
                }
                let (from, targets_edited) = qualifier.take().unwrap_or((i, host_is_edited));
                let first = Reference::parse(&formula[i..end]);
                let colon = skip_spaces(bytes, end);
                let second = (bytes.get(colon) == Some(&b':')).then(|| {
                    let start = skip_spaces(bytes, colon + 1);
                    let last = word_end(bytes, start);
                    (Reference::parse(&formula[start..last]), last)
                });
                let (replacement, next) = match (first, second) {
                    (Some(a), Some((Some(b), last))) if a.shape() == b.shape() => {
                        (a.delete_range(b, line), last)
                    }
                    (Some(a), _) if a.shape() == (true, true) => (a.delete_single(line), end),
                    _ => (Change::Keep, end),
                };
                if targets_edited {
                    match replacement {
                        Change::Keep => {}
                        Change::Text(text) => {
                            out.push_str(&formula[copied..i]);
                            out.push_str(&text);
                            copied = next;
                        }
                        Change::Gone => {
                            out.push_str(&formula[copied..from]);
                            out.push_str("#REF!");
                            copied = next;
                        }
                    }
                }
                i = next;
            }
            // Spaces keep a pending qualifier: the parser accepts `Sheet! A1`.
            b' ' | b'\t' | b'\n' | b'\r' => i += 1,
            _ => {
                qualifier = None;
                i += 1;
            }
        }
    }
    out.push_str(&formula[copied..]);
    out
}

/// The index of the first byte past any spaces the parser skips.
fn skip_spaces(bytes: &[u8], mut i: usize) -> usize {
    while i < bytes.len() && matches!(bytes[i], b' ' | b'\t' | b'\n' | b'\r') {
        i += 1;
    }
    i
}

fn is_word(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b'$') || !byte.is_ascii()
}

fn word_end(bytes: &[u8], mut i: usize) -> usize {
    while i < bytes.len() && is_word(bytes[i]) {
        i += 1;
    }
    i
}

/// The index past the closing quote; a doubled quote is an escaped one.
fn skip_quoted(bytes: &[u8], mut i: usize, quote: u8) -> usize {
    i += 1;
    while i < bytes.len() {
        if bytes[i] == quote {
            if bytes.get(i + 1) != Some(&quote) {
                return i + 1;
            }
            i += 1;
        }
        i += 1;
    }
    bytes.len()
}

enum Change {
    Keep,
    Text(String),
    Gone,
}

/// One end of a reference: `$B$7`, or a bare column or row inside `A:C` / `2:5`.
#[derive(Clone, Copy)]
struct Reference {
    col: Option<(u32, bool)>,
    row: Option<(u32, bool)>,
}

impl Reference {
    fn parse(word: &str) -> Option<Self> {
        let (col_abs, rest) = match word.strip_prefix('$') {
            Some(rest) => (true, rest),
            None => (false, word),
        };
        let letters = rest.bytes().take_while(u8::is_ascii_alphabetic).count();
        let (letters, rest) = rest.split_at(letters);
        let (row_abs, digits) = match rest.strip_prefix('$') {
            Some(digits) => (true, digits),
            // A bare `$5` pins the row, not a column.
            None => (letters.is_empty() && col_abs, rest),
        };
        if letters.len() > 3 || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        // The same bounds `CellRef::parse` applies: a name such as `YTD2024`
        // is not a cell, however its letters and digits read.
        let col = if letters.is_empty() {
            None
        } else {
            let ordinal = letters.bytes().fold(0, |index, b| {
                index * 26 + u32::from(b.to_ascii_uppercase() - b'A' + 1)
            });
            (ordinal <= MAX_COLUMNS).then_some((ordinal - 1, col_abs))
        };
        let row = match digits.parse::<u32>() {
            Ok(number) if number <= MAX_ROWS => Some((number.checked_sub(1)?, row_abs)),
            Ok(_) => return None,
            Err(_) if digits.is_empty() => None,
            Err(_) => return None,
        };
        if !letters.is_empty() && col.is_none() {
            return None;
        }
        (col.is_some() || row.is_some()).then_some(Self { col, row })
    }

    fn shape(self) -> (bool, bool) {
        (self.col.is_some(), self.row.is_some())
    }

    /// This end's index along the deleted axis, if it has one.
    fn index(self, line: DeletedLine) -> Option<u32> {
        match line {
            DeletedLine::Row(_) => self.row.map(|(row, _)| row),
            DeletedLine::Col(_) => self.col.map(|(col, _)| col),
        }
    }

    fn with_index(mut self, line: DeletedLine, index: u32) -> Self {
        let slot = match line {
            DeletedLine::Row(_) => &mut self.row,
            DeletedLine::Col(_) => &mut self.col,
        };
        if let Some((value, _)) = slot {
            *value = index;
        }
        self
    }

    fn text(self) -> String {
        let mut text = String::new();
        if let Some((col, absolute)) = self.col {
            if absolute {
                text.push('$');
            }
            let mut letters = Vec::new();
            let mut number = col + 1;
            while number > 0 {
                letters.push(char::from(b'A' + ((number - 1) % 26) as u8));
                number = (number - 1) / 26;
            }
            text.extend(letters.iter().rev());
        }
        if let Some((row, absolute)) = self.row {
            if absolute {
                text.push('$');
            }
            text.push_str(&(row + 1).to_string());
        }
        text
    }

    fn delete_single(self, line: DeletedLine) -> Change {
        let deleted = line.index_value();
        match self.index(line) {
            Some(index) if index == deleted => Change::Gone,
            Some(index) if index > deleted => Change::Text(self.with_index(line, index - 1).text()),
            _ => Change::Keep,
        }
    }

    fn delete_range(self, other: Self, line: DeletedLine) -> Change {
        let deleted = line.index_value();
        let (Some(a), Some(b)) = (self.index(line), other.index(line)) else {
            return Change::Keep;
        };
        let (low, high) = (a.min(b), a.max(b));
        if low == deleted && high == deleted {
            return Change::Gone;
        }
        if high < deleted {
            return Change::Keep;
        }
        // The low end stays put when it is the deleted line; the high end
        // pulls in, so the range covers what is left of it.
        let new_low = if low > deleted { low - 1 } else { low };
        let new_high = high - 1;
        let (a, b) = if a <= b {
            (new_low, new_high)
        } else {
            (new_high, new_low)
        };
        Change::Text(format!(
            "{}:{}",
            self.with_index(line, a).text(),
            other.with_index(line, b).text()
        ))
    }
}

impl DeletedLine {
    fn index_value(self) -> u32 {
        match self {
            Self::Row(index) | Self::Col(index) => index,
        }
    }
}

#[cfg(test)]
#[path = "ref_delete_tests.rs"]
mod tests;
