//! Formula lexer, parser and expression tree. `parse_formula` turns the text of a
//! cell into an `Expr` tree; the evaluator in `lib.rs` and the function modules walk it.

use crate::functions::let_binding::repeats_a_name;
use crate::{CalcError, CellRef, Value};

/// Maximum formula body length in characters (matches Excel's 8,192-char limit).
pub const MAX_FORMULA_CHARS: usize = 8_192;
/// Maximum expression nesting depth to prevent stack overflow.
pub const MAX_FORMULA_DEPTH: usize = 64;
/// Maximum *function* nesting depth: Excel's 64. Measured on a 1 MiB thread
/// stack (debug build, the binding profile; release frames are ~5x smaller):
/// before the dispatcher slimming, nested `IF`/`SUM` evaluation cost
/// ~18 KiB per level and overflowed at depth 56/55. The evaluator now routes
/// the logic and `IFERROR` families around the generic dispatcher
/// (`eval.rs`) and the extended dispatcher's large match arms live in
/// `#[inline(never)]` helpers (`functions.rs`), dropping every measured
/// family to the parser-bound ~7.4 KiB/level: depth 64 needs 463 KiB
/// (44% of 1 MiB, max surviving depth 143), so 64 keeps >2x stack headroom.
pub const MAX_FUNC_DEPTH: usize = 64;
/// Maximum AST node count per formula.
const MAX_EXPR_NODES: usize = 2_048;
/// Maximum expression-tree height. Evaluation, dependency collection and
/// cloning recurse per tree level, so height — not just node count — must be
/// bounded for a 1 MiB stack: a ~500-term left-deep chain evaluates safely
/// there while ~800 aborts (measured), so 384 leaves margin. Wide-but-shallow
/// formulas (many arguments) are unaffected.
const MAX_EXPR_HEIGHT: usize = 384;

/// Token types for the formula lexer.
#[derive(Debug, Clone, PartialEq)]
enum Token {
    Number(f64),
    String(String),
    Cell(CellRef),
    Ident(String),
    /// Quoted sheet name for cross-sheet references (`'My Sheet'!A1`).
    SheetName(String),
    /// `!` separating a sheet name from a cell reference.
    Bang,
    Plus,
    Minus,
    Star,
    Slash,
    Caret,
    LParen,
    RParen,
    Comma,
    Colon,
    Eq,
    Lt,
    Gt,
    Le,
    Ge,
    Ne,
    Amp,
    Percent,
    LBrace,
    RBrace,
    Semicolon,
    /// An error literal such as `#N/A`.
    Error(CalcError),
}

/// The error literal at the start of `text` (`#N/A`, `#REF!`, ...), with its
/// length. Only the complete spelling of a known literal is taken, so a
/// following operator such as the `/` in `#REF!/2` is left for the lexer.
fn error_literal_prefix(text: &str) -> Option<(CalcError, usize)> {
    const LITERALS: [(&str, CalcError); 8] = [
        ("#DIV/0!", CalcError::DivZero),
        ("#N/A", CalcError::NA),
        ("#VALUE!", CalcError::Value),
        ("#NAME?", CalcError::Name),
        ("#REF!", CalcError::Ref),
        ("#NUM!", CalcError::Num),
        ("#NULL!", CalcError::Null),
        ("#SPILL!", CalcError::Spill),
    ];
    LITERALS.iter().find_map(|(spelling, error)| {
        text.get(..spelling.len())
            .filter(|head| head.eq_ignore_ascii_case(spelling))
            .map(|_| (*error, spelling.len()))
    })
}

fn lex(input: &str) -> Result<Vec<Token>, CalcError> {
    let mut tokens = Vec::new();
    let bytes = input.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i] as char;
        match c {
            ' ' | '\t' | '\n' | '\r' => {
                i += 1;
            }
            '+' => {
                tokens.push(Token::Plus);
                i += 1;
            }
            '-' => {
                tokens.push(Token::Minus);
                i += 1;
            }
            '*' => {
                tokens.push(Token::Star);
                i += 1;
            }
            '/' => {
                tokens.push(Token::Slash);
                i += 1;
            }
            '&' => {
                tokens.push(Token::Amp);
                i += 1;
            }
            '%' => {
                tokens.push(Token::Percent);
                i += 1;
            }
            '^' => {
                tokens.push(Token::Caret);
                i += 1;
            }
            '(' => {
                tokens.push(Token::LParen);
                i += 1;
            }
            ')' => {
                tokens.push(Token::RParen);
                i += 1;
            }
            ',' => {
                tokens.push(Token::Comma);
                i += 1;
            }
            '{' => {
                tokens.push(Token::LBrace);
                i += 1;
            }
            '}' => {
                tokens.push(Token::RBrace);
                i += 1;
            }
            ';' => {
                tokens.push(Token::Semicolon);
                i += 1;
            }
            '!' => {
                tokens.push(Token::Bang);
                i += 1;
            }
            '\'' => {
                // Quoted sheet name for cross-sheet references: `'My Sheet'!A1`
                // with '' as an escaped quote. Only meaningful directly before
                // a `!`; anything else fails at parse time.
                i += 1;
                let mut name = String::new();
                let mut closed = false;
                while let Some(ch) = input[i..].chars().next() {
                    if ch == '\'' {
                        if bytes.get(i + 1) == Some(&b'\'') {
                            name.push('\'');
                            i += 2;
                        } else {
                            i += 1;
                            closed = true;
                            break;
                        }
                    } else {
                        name.push(ch);
                        i += ch.len_utf8();
                    }
                }
                if !closed || name.is_empty() {
                    return Err(CalcError::Parse);
                }
                tokens.push(Token::SheetName(name));
            }
            ':' => {
                tokens.push(Token::Colon);
                i += 1;
            }
            // Absolute-reference marker: `$A$1` pins column/row during
            // fill/copy shifting (see `shift_formula_references`). The marker
            // carries no evaluation semantics, so only a `$` directly
            // attached to a cell coordinate is accepted here.
            '$' => {
                let run = bytes[i + 1..]
                    .iter()
                    .take_while(|b| b.is_ascii_alphanumeric())
                    .count();
                // Spaces may separate the reference from its range colon.
                let after = bytes[i + 1 + run..].iter().find(|b| **b != b' ');
                // `$SUM(` is a call, and a bare `$2` only pins a row range.
                let row_only = bytes[i + 1..i + 1 + run].iter().all(u8::is_ascii_digit);
                let in_range = after == Some(&b':') || matches!(tokens.last(), Some(Token::Colon));
                if run > 0 && after != Some(&b'(') && (!row_only || in_range) {
                    i += 1;
                } else {
                    return Err(CalcError::Parse);
                }
            }
            '=' => {
                if bytes.get(i + 1) == Some(&b'=') {
                    return Err(CalcError::Parse);
                }
                tokens.push(Token::Eq);
                i += 1;
            }
            '<' => {
                if i + 1 < bytes.len() && bytes[i + 1] == b'=' {
                    tokens.push(Token::Le);
                    i += 2;
                } else if i + 1 < bytes.len() && bytes[i + 1] == b'>' {
                    tokens.push(Token::Ne);
                    i += 2;
                } else {
                    tokens.push(Token::Lt);
                    i += 1;
                }
            }
            '>' => {
                if i + 1 < bytes.len() && bytes[i + 1] == b'=' {
                    tokens.push(Token::Ge);
                    i += 2;
                } else {
                    tokens.push(Token::Gt);
                    i += 1;
                }
            }
            '#' => {
                let (literal, length) =
                    error_literal_prefix(&input[i..]).ok_or(CalcError::Parse)?;
                tokens.push(Token::Error(literal));
                i += length;
            }
            '"' => {
                i += 1;
                let mut s = String::new();
                let mut closed = false;
                while let Some(ch) = input[i..].chars().next() {
                    if ch == '"' {
                        if bytes.get(i + 1) == Some(&b'"') {
                            s.push('"');
                            i += 2;
                        } else {
                            i += 1;
                            closed = true;
                            break;
                        }
                    } else {
                        s.push(ch);
                        i += ch.len_utf8();
                    }
                }
                if !closed {
                    return Err(CalcError::Parse);
                }
                tokens.push(Token::String(s));
            }
            c if c.is_ascii_digit()
                || (c == '.' && bytes.get(i + 1).is_some_and(u8::is_ascii_digit)) =>
            {
                let start = i;
                let mut saw_decimal = false;
                while i < bytes.len() {
                    let ch = bytes[i] as char;
                    if ch.is_ascii_digit() {
                        i += 1;
                    } else if ch == '.' && !saw_decimal {
                        saw_decimal = true;
                        i += 1;
                    } else {
                        break;
                    }
                }
                i = scan_exponent(bytes, i);
                let num: f64 = input[start..i].parse().map_err(|_| CalcError::Parse)?;
                tokens.push(Token::Number(num));
            }
            c if c.is_ascii_alphabetic() => {
                // Could be a cell ref (e.g. A1, $A$1), function name, or bare name.
                let letters_start = i;
                while i < bytes.len() && (bytes[i] as char).is_ascii_alphabetic() {
                    i += 1;
                }
                let letters = &input[letters_start..i];
                // A name with digits, dots or underscores is a function when a
                // `(` follows (`LOG10(`, `STDEV.S(`) and a sheet qualifier when
                // a `!` does (`Sheet2!A1`); otherwise it may still be a cell.
                // The word scan is character-based so non-ASCII sheet names
                // Excel writes unquoted (`日本!A1`, `Données!A1`) lex as one
                // qualifier (#130).
                let word_end = scan_name_end(input, letters_start);
                if word_end > i {
                    let word = &input[letters_start..word_end];
                    if input[word_end..].trim_start().starts_with('!') {
                        // Sheet qualifier: keep the name as written; lookups
                        // lower-case it (see the workbook name map).
                        tokens.push(Token::Ident(word.to_string()));
                        i = word_end;
                        continue;
                    }
                    let after = input[word_end..].trim_start();
                    if after.starts_with('(') {
                        tokens.push(Token::Ident(word.to_uppercase()));
                        i = word_end;
                        continue;
                    }
                    if word.contains(['_', '.']) || !word.is_ascii() {
                        // A LET-style name (`tax_rate`, `x.y`, `café`): never
                        // a cell reference, stored upper-case like function
                        // names so bindings compare case-insensitively.
                        tokens.push(Token::Ident(word.to_uppercase()));
                        i = word_end;
                        continue;
                    }
                }
                // Optional row-absolute marker between column and row (`A$1`).
                if i + 1 < bytes.len()
                    && bytes[i] == b'$'
                    && (bytes[i + 1] as char).is_ascii_digit()
                {
                    i += 1;
                }
                if i < bytes.len() && (bytes[i] as char).is_ascii_digit() {
                    // A cell reference: letters followed by digits, e.g. A1 or AA10.
                    let num_start = i;
                    while i < bytes.len() && (bytes[i] as char).is_ascii_digit() {
                        i += 1;
                    }
                    let full = format!("{letters}{}", &input[num_start..i]);
                    if let Some(cr) = CellRef::parse(&full) {
                        tokens.push(Token::Cell(cr));
                    } else {
                        return Err(CalcError::Name);
                    }
                } else if input[i..].trim_start().starts_with('!') {
                    tokens.push(Token::Ident(letters.to_string()));
                } else {
                    tokens.push(Token::Ident(letters.to_ascii_uppercase()));
                }
            }
            // Names starting with `_` (LET: `_x`) or a non-ASCII letter:
            // scan the whole name word, then apply the same
            // sheet-qualifier / function / bare-name rules as above.
            c if c == '_' || !c.is_ascii() => {
                let word_end = scan_name_end(input, i);
                if word_end == i {
                    return Err(CalcError::Parse);
                }
                let word = &input[i..word_end];
                if input[word_end..].trim_start().starts_with('!') {
                    tokens.push(Token::Ident(word.to_string()));
                } else {
                    tokens.push(Token::Ident(word.to_uppercase()));
                }
                i = word_end;
            }
            _ => return Err(CalcError::Parse),
        }
    }
    Ok(tokens)
}

/// End of the name word starting at `start`: alphanumeric (Unicode),
/// `_` and `.` characters. A zero-length scan means `start` is no name.
fn scan_name_end(input: &str, start: usize) -> usize {
    let mut end = start;
    for ch in input[start..].chars() {
        if ch.is_alphanumeric() || ch == '_' || ch == '.' {
            end += ch.len_utf8();
        } else {
            break;
        }
    }
    end
}

/// Extend a number token over an exponent (`E3`, `e-7`) when one follows.
fn scan_exponent(bytes: &[u8], i: usize) -> usize {
    if !bytes.get(i).is_some_and(|b| *b == b'E' || *b == b'e') {
        return i;
    }
    let mut j = i + 1;
    if bytes.get(j).is_some_and(|b| *b == b'+' || *b == b'-') {
        j += 1;
    }
    if !bytes.get(j).is_some_and(u8::is_ascii_digit) {
        return i;
    }
    while bytes.get(j).is_some_and(u8::is_ascii_digit) {
        j += 1;
    }
    j
}

/// AST expression.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Expr {
    Number(f64),
    Text(String),
    Cell(CellRef),
    /// Cross-sheet cell reference (`Sheet2!A1`); sheet name as written.
    SheetCell {
        sheet: String,
        cell: CellRef,
    },
    /// Cross-sheet range (`Sheet2!A1:B2`).
    SheetRange {
        sheet: String,
        start: CellRef,
        end: CellRef,
    },
    Unary(Box<Expr>),
    Binary {
        lhs: Box<Expr>,
        op: BinOp,
        rhs: Box<Expr>,
    },
    Func {
        name: String,
        args: Vec<Expr>,
    },
    Range {
        start: CellRef,
        end: CellRef,
    },
    /// Local range resolved from `INDIRECT(...)` — preserves dense array spill
    /// semantics while keeping dependency edges intact.
    IndirectRange {
        start: CellRef,
        end: CellRef,
    },
    Bool(bool),
    /// An error literal typed into the formula.
    Error(CalcError),
    /// A bare name that is not a function or a constant. It is `#NAME?`
    /// unless a `LET` binds it.
    Name(String),
    /// A value already computed by `LET`, standing in for a bound name.
    Constant(Value),
    /// An inline array constant such as `{1,2;3,4}`.
    ArrayConst {
        rows: Vec<Vec<Expr>>,
    },
    /// An omitted function argument such as `SUM(1,,2)`.
    Missing,
}

impl Drop for Expr {
    fn drop(&mut self) {
        // Iterative drop prevents stack overflow on deep linear expression chains.
        let mut stack: Vec<Expr> = Vec::new();
        self.push_children(&mut stack);
        while let Some(mut node) = stack.pop() {
            node.push_children(&mut stack);
        }
    }
}

impl Expr {
    fn push_children(&mut self, stack: &mut Vec<Expr>) {
        match self {
            Expr::Unary(inner) => {
                let dummy = Expr::Number(0.0);
                stack.push(std::mem::replace(inner.as_mut(), dummy));
            }
            Expr::Binary { lhs, rhs, .. } => {
                stack.push(std::mem::replace(lhs.as_mut(), Expr::Number(0.0)));
                stack.push(std::mem::replace(rhs.as_mut(), Expr::Number(0.0)));
            }
            Expr::Func { args, .. } => {
                stack.append(args);
            }
            Expr::ArrayConst { rows } => {
                for row in rows.iter_mut() {
                    stack.append(row);
                }
            }
            _ => {}
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Pow,
    Concat,
    Eq,
    Lt,
    Gt,
    Le,
    Ge,
    Ne,
}

/// Parser produces an expression from tokens.
struct Parser {
    tokens: Vec<Token>,
    pos: usize,
    depth: usize,
    func_depth: usize,
    nodes: usize,
}

impl Parser {
    fn new(tokens: Vec<Token>) -> Self {
        Self {
            tokens,
            pos: 0,
            depth: 0,
            func_depth: 0,
            nodes: 0,
        }
    }

    fn enter_depth(&mut self) -> Result<(), CalcError> {
        if self.depth >= MAX_FORMULA_DEPTH {
            return Err(CalcError::Parse);
        }
        self.depth += 1;
        Ok(())
    }

    fn leave_depth(&mut self) {
        self.depth = self.depth.saturating_sub(1);
    }

    fn enter_func_depth(&mut self) -> Result<(), CalcError> {
        if self.func_depth >= MAX_FUNC_DEPTH {
            return Err(CalcError::Parse);
        }
        self.func_depth += 1;
        Ok(())
    }

    fn leave_func_depth(&mut self) {
        self.func_depth = self.func_depth.saturating_sub(1);
    }

    fn bump_node(&mut self) -> Result<(), CalcError> {
        if self.nodes >= MAX_EXPR_NODES {
            return Err(CalcError::Parse);
        }
        self.nodes += 1;
        Ok(())
    }

    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.pos)
    }

    fn next(&mut self) -> Option<Token> {
        let t = self.tokens.get(self.pos).cloned();
        if t.is_some() {
            self.pos += 1;
        }
        t
    }

    fn expect(&mut self, t: &Token) -> Result<(), CalcError> {
        if self.peek() == Some(t) {
            self.pos += 1;
            Ok(())
        } else {
            Err(CalcError::Parse)
        }
    }

    fn parse_expr(&mut self) -> Result<Expr, CalcError> {
        // Handle comparison at top level.
        let mut lhs = self.parse_concat()?;
        // Comparisons chain left to right: `2>1>0` is `(2>1)>0`.
        while let Some(t) = self.peek() {
            let op = match t {
                Token::Eq => BinOp::Eq,
                Token::Lt => BinOp::Lt,
                Token::Gt => BinOp::Gt,
                Token::Le => BinOp::Le,
                Token::Ge => BinOp::Ge,
                Token::Ne => BinOp::Ne,
                _ => break,
            };
            self.pos += 1;
            let rhs = self.parse_concat()?;
            self.bump_node()?;
            lhs = Expr::Binary {
                lhs: Box::new(lhs),
                op,
                rhs: Box::new(rhs),
            };
        }
        Ok(lhs)
    }

    /// `&` binds looser than `+`/`-` and tighter than comparisons.
    fn parse_concat(&mut self) -> Result<Expr, CalcError> {
        let mut lhs = self.parse_additive()?;
        while self.peek() == Some(&Token::Amp) {
            self.pos += 1;
            let rhs = self.parse_additive()?;
            self.bump_node()?;
            lhs = Expr::Binary {
                lhs: Box::new(lhs),
                op: BinOp::Concat,
                rhs: Box::new(rhs),
            };
        }
        Ok(lhs)
    }

    fn parse_additive(&mut self) -> Result<Expr, CalcError> {
        let mut lhs = self.parse_multiplicative()?;
        loop {
            let op = match self.peek() {
                Some(Token::Plus) => Some(BinOp::Add),
                Some(Token::Minus) => Some(BinOp::Sub),
                _ => None,
            };
            if let Some(op) = op {
                self.pos += 1;
                let rhs = self.parse_multiplicative()?;
                self.bump_node()?;
                lhs = Expr::Binary {
                    lhs: Box::new(lhs),
                    op,
                    rhs: Box::new(rhs),
                };
            } else {
                break;
            }
        }
        Ok(lhs)
    }

    fn parse_multiplicative(&mut self) -> Result<Expr, CalcError> {
        let mut lhs = self.parse_unary()?;
        loop {
            let op = match self.peek() {
                Some(Token::Star) => Some(BinOp::Mul),
                Some(Token::Slash) => Some(BinOp::Div),
                _ => None,
            };
            if let Some(op) = op {
                self.pos += 1;
                let rhs = self.parse_unary()?;
                self.bump_node()?;
                lhs = Expr::Binary {
                    lhs: Box::new(lhs),
                    op,
                    rhs: Box::new(rhs),
                };
            } else {
                break;
            }
        }
        Ok(lhs)
    }

    /// Excel: unary minus binds tighter than `^` (`-2^2` is 4).
    fn parse_unary(&mut self) -> Result<Expr, CalcError> {
        self.parse_power()
    }

    fn parse_negated(&mut self) -> Result<Expr, CalcError> {
        // Unary plus changes nothing, not even a text operand's type.
        while let Some(Token::Plus) = self.peek() {
            self.pos += 1;
        }
        if let Some(Token::Minus) = self.peek() {
            self.pos += 1;
            self.enter_depth()?;
            let inner = self.parse_negated();
            self.leave_depth();
            self.bump_node()?;
            return Ok(Expr::Unary(Box::new(inner?)));
        }
        let mut operand = self.parse_primary()?;
        // Postfix percent binds tighter than `^` and unary minus: `-50%` is -0.5.
        while let Some(Token::Percent) = self.peek() {
            self.pos += 1;
            self.bump_node()?;
            operand = Expr::Binary {
                lhs: Box::new(operand),
                op: BinOp::Div,
                rhs: Box::new(Expr::Number(100.0)),
            };
        }
        Ok(operand)
    }

    fn parse_power(&mut self) -> Result<Expr, CalcError> {
        let mut lhs = self.parse_negated()?;
        while let Some(Token::Caret) = self.peek() {
            self.pos += 1;
            let rhs = self.parse_negated()?;
            self.bump_node()?;
            lhs = Expr::Binary {
                lhs: Box::new(lhs),
                op: BinOp::Pow,
                rhs: Box::new(rhs),
            };
        }
        Ok(lhs)
    }

    fn parse_primary(&mut self) -> Result<Expr, CalcError> {
        match self.next() {
            Some(Token::Number(n)) => {
                // Overflow literals (`1e400`) lex to infinity; Excel shows
                // `#NUM!`, never a stored infinity.
                if !n.is_finite() {
                    return Ok(Expr::Error(CalcError::Num));
                }
                if let Some(Token::Colon) = self.peek() {
                    if let Some(r1) = as_whole_row(n) {
                        self.pos += 1;
                        let r2 = match self.next() {
                            Some(Token::Number(m)) => as_whole_row(m).ok_or(CalcError::Parse)?,
                            _ => return Err(CalcError::Parse),
                        };
                        return Ok(Expr::Range {
                            start: CellRef { row: r1, col: 0 },
                            end: CellRef {
                                row: r2,
                                col: crate::MAX_COLUMNS - 1,
                            },
                        });
                    }
                    return Err(CalcError::Parse);
                }
                Ok(Expr::Number(n))
            }
            Some(Token::String(s)) => Ok(Expr::Text(s)),
            Some(Token::Error(error)) => Ok(Expr::Error(error)),
            Some(Token::Cell(r)) => {
                // Check for range.
                if let Some(Token::Colon) = self.peek() {
                    self.pos += 1;
                    let end = match self.next() {
                        Some(Token::Cell(e)) => e,
                        _ => return Err(CalcError::Parse),
                    };
                    return Ok(Expr::Range { start: r, end });
                }
                Ok(Expr::Cell(r))
            }
            Some(Token::Ident(name)) => {
                // Cross-sheet reference: Name!A1 or Name!A1:B2.
                if let Some(Token::Bang) = self.peek() {
                    self.pos += 1;
                    return self.parse_sheet_ref(name);
                }
                // Whole-column range: A:A, A:D, $A:$D.
                if let Some(Token::Colon) = self.peek() {
                    if let Some(c1) = parse_col_index(&name) {
                        self.pos += 1;
                        let c2 = match self.next() {
                            Some(Token::Ident(other)) => {
                                parse_col_index(&other).ok_or(CalcError::Parse)?
                            }
                            _ => return Err(CalcError::Parse),
                        };
                        return Ok(Expr::Range {
                            start: CellRef { row: 0, col: c1 },
                            end: CellRef {
                                row: crate::MAX_ROWS - 1,
                                col: c2,
                            },
                        });
                    }
                    return Err(CalcError::Parse);
                }
                // Function call or bare name.
                if let Some(Token::LParen) = self.peek() {
                    self.pos += 1;
                    self.enter_func_depth()?;
                    let mut args = Vec::new();
                    if let Some(Token::RParen) = self.peek() {
                        self.pos += 1;
                    } else {
                        loop {
                            let arg = if matches!(self.peek(), Some(Token::Comma | Token::RParen)) {
                                Expr::Missing
                            } else {
                                match self.parse_expr() {
                                    Ok(a) => a,
                                    Err(e) => {
                                        self.leave_func_depth();
                                        return Err(e);
                                    }
                                }
                            };
                            args.push(arg);
                            match self.next() {
                                Some(Token::Comma) => continue,
                                Some(Token::RParen) => break,
                                _ => {
                                    self.leave_func_depth();
                                    return Err(CalcError::Parse);
                                }
                            }
                        }
                    }
                    self.leave_func_depth();
                    self.bump_node()?;
                    Ok(Expr::Func { name, args })
                } else {
                    // Bare ident: could be TRUE/FALSE or named error.
                    match name.as_str() {
                        "TRUE" => Ok(Expr::Bool(true)),
                        "FALSE" => Ok(Expr::Bool(false)),
                        "NA" | "ERROR" => Err(CalcError::NA),
                        _ => Ok(Expr::Name(name.clone())),
                    }
                }
            }
            Some(Token::SheetName(name)) => {
                // Quoted cross-sheet reference: 'My Sheet'!A1.
                if let Some(Token::Bang) = self.peek() {
                    self.pos += 1;
                    return self.parse_sheet_ref(name);
                }
                Err(CalcError::Parse)
            }
            Some(Token::LBrace) => self.parse_array_const(),
            Some(Token::LParen) => {
                self.enter_depth()?;
                let e = self.parse_expr();
                let closed = self.expect(&Token::RParen);
                self.leave_depth();
                closed?;
                e
            }
            _ => Err(CalcError::Parse),
        }
    }

    /// Parse the cell or range half of a cross-sheet reference after the
    /// sheet name and `!` were consumed.
    fn parse_sheet_ref(&mut self, sheet: String) -> Result<Expr, CalcError> {
        match self.next() {
            Some(Token::Cell(start)) => {
                if let Some(Token::Colon) = self.peek() {
                    self.pos += 1;
                    let end = match self.next() {
                        Some(Token::Cell(cell)) => cell,
                        _ => return Err(CalcError::Parse),
                    };
                    return Ok(Expr::SheetRange { sheet, start, end });
                }
                Ok(Expr::SheetCell { sheet, cell: start })
            }
            Some(Token::Ident(c1_str)) => {
                let c1 = parse_col_index(&c1_str).ok_or(CalcError::Parse)?;
                self.expect(&Token::Colon)?;
                let c2 = match self.next() {
                    Some(Token::Ident(c2_str)) => {
                        parse_col_index(&c2_str).ok_or(CalcError::Parse)?
                    }
                    _ => return Err(CalcError::Parse),
                };
                Ok(Expr::SheetRange {
                    sheet,
                    start: CellRef { row: 0, col: c1 },
                    end: CellRef {
                        row: crate::MAX_ROWS - 1,
                        col: c2,
                    },
                })
            }
            Some(Token::Number(n1)) => {
                let r1 = as_whole_row(n1).ok_or(CalcError::Parse)?;
                self.expect(&Token::Colon)?;
                let r2 = match self.next() {
                    Some(Token::Number(n2)) => as_whole_row(n2).ok_or(CalcError::Parse)?,
                    _ => return Err(CalcError::Parse),
                };
                Ok(Expr::SheetRange {
                    sheet,
                    start: CellRef { row: r1, col: 0 },
                    end: CellRef {
                        row: r2,
                        col: crate::MAX_COLUMNS - 1,
                    },
                })
            }
            _ => Err(CalcError::Parse),
        }
    }

    fn parse_array_const(&mut self) -> Result<Expr, CalcError> {
        self.enter_depth()?;
        let mut rows: Vec<Vec<Expr>> = Vec::new();
        let mut current_row: Vec<Expr> = Vec::new();
        let mut total_elems = 0usize;
        loop {
            let elem = match self.parse_expr() {
                Ok(e) => e,
                Err(e) => {
                    self.leave_depth();
                    return Err(e);
                }
            };
            total_elems += 1;
            if total_elems > 10_000 {
                self.leave_depth();
                return Err(CalcError::Parse);
            }
            current_row.push(elem);
            match self.next() {
                Some(Token::Comma) => continue,
                Some(Token::Semicolon) => {
                    if let Some(first) = rows.first() {
                        if first.len() != current_row.len() {
                            self.leave_depth();
                            return Err(CalcError::Parse);
                        }
                    }
                    rows.push(std::mem::take(&mut current_row));
                }
                Some(Token::RBrace) => {
                    if let Some(first) = rows.first() {
                        if first.len() != current_row.len() {
                            self.leave_depth();
                            return Err(CalcError::Parse);
                        }
                    }
                    rows.push(current_row);
                    break;
                }
                _ => {
                    self.leave_depth();
                    return Err(CalcError::Parse);
                }
            }
        }
        self.leave_depth();
        self.bump_node()?;
        Ok(Expr::ArrayConst { rows })
    }
}

fn parse_col_index(name: &str) -> Option<u32> {
    if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphabetic()) {
        return None;
    }
    let mut col: u32 = 0;
    for b in name.bytes() {
        col = col * 26 + (b.to_ascii_uppercase() - b'A' + 1) as u32;
        if col > crate::MAX_COLUMNS {
            return None;
        }
    }
    Some(col - 1)
}

fn as_whole_row(n: f64) -> Option<u32> {
    if n.is_finite() && n >= 1.0 && n <= crate::MAX_ROWS as f64 && n.fract() == 0.0 {
        Some(n as u32 - 1)
    } else {
        None
    }
}

/// A parsed formula ready for evaluation.
#[derive(Debug)]
pub struct Formula {
    pub(crate) root: Expr,
}

/// Iterative tree height (root alone = 1), safe on unbounded trees.
fn expr_height(root: &Expr) -> usize {
    let mut max = 0usize;
    let mut stack: Vec<(&Expr, usize)> = vec![(root, 1)];
    while let Some((node, depth)) = stack.pop() {
        max = max.max(depth);
        match node {
            Expr::Unary(inner) => stack.push((inner, depth + 1)),
            Expr::Binary { lhs, rhs, .. } => {
                stack.push((lhs, depth + 1));
                stack.push((rhs, depth + 1));
            }
            Expr::Func { args, .. } => {
                for arg in args {
                    stack.push((arg, depth + 1));
                }
            }
            Expr::ArrayConst { rows } => {
                for row in rows {
                    for elem in row {
                        stack.push((elem, depth + 1));
                    }
                }
            }
            _ => {}
        }
    }
    max
}

/// Parse a formula body (without leading `=`).
pub fn parse_formula(body: &str) -> Result<Formula, CalcError> {
    if body.chars().count() > MAX_FORMULA_CHARS {
        return Err(CalcError::Parse);
    }
    let tokens = lex(body)?;
    let mut p = Parser::new(tokens);
    let root = p.parse_expr()?;
    // Height first: the LET-name walker below recurses, so it must never see
    // an unbounded tree.
    if expr_height(&root) > MAX_EXPR_HEIGHT {
        return Err(CalcError::Parse);
    }
    // Excel refuses to enter a LET that binds one name twice, so that is a parse error.
    if p.pos != p.tokens.len() || repeats_a_name(&root) {
        return Err(CalcError::Parse);
    }
    Ok(Formula { root })
}

#[cfg(test)]
mod error_literal_boundary_tests {
    use super::*;
    use crate::Sheet;

    #[test]
    fn a_ref_error_literal_ends_before_a_following_operator() {
        let tokens = lex("#REF!/2").expect("lex");
        assert_eq!(
            tokens,
            vec![
                Token::Error(CalcError::Ref),
                Token::Slash,
                Token::Number(2.0)
            ]
        );
    }

    #[test]
    fn iferror_falls_back_when_a_reference_error_is_divided() {
        let mut sheet = Sheet::new("Data");
        sheet.set_str("A1", "=IFERROR(#REF!/2,0)");
        assert_eq!(
            crate::eval::evaluate(&sheet).get(&CellRef::parse("A1").unwrap()),
            Some(&Value::Number(0.0))
        );
    }

    #[test]
    fn the_slash_literal_errors_keep_their_full_spelling() {
        assert_eq!(lex("#N/A").expect("lex"), vec![Token::Error(CalcError::NA)]);
        assert_eq!(
            lex("#DIV/0!").expect("lex"),
            vec![Token::Error(CalcError::DivZero)]
        );
    }
}
