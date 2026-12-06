//! Inline equation blocks and LaTeX-to-Unicode math typesetting helpers.

use crate::{RichBlock, TextSelection, WriterDocument};

/// Block kind used for mathematical equation blocks.
pub const EQUATION_BLOCK_KIND: &str = "equation";

const SUPERSCRIPTS: &[(char, char)] = &[
    ('0', '⁰'),
    ('1', '¹'),
    ('2', '²'),
    ('3', '³'),
    ('4', '⁴'),
    ('5', '⁵'),
    ('6', '⁶'),
    ('7', '⁷'),
    ('8', '⁸'),
    ('9', '⁹'),
    ('+', '⁺'),
    ('-', '⁻'),
    ('=', '⁼'),
    ('(', '⁽'),
    (')', '⁾'),
    ('n', 'ⁿ'),
    ('i', 'ⁱ'),
];

const SUBSCRIPTS: &[(char, char)] = &[
    ('0', '₀'),
    ('1', '₁'),
    ('2', '₂'),
    ('3', '₃'),
    ('4', '₄'),
    ('5', '₅'),
    ('6', '₆'),
    ('7', '₇'),
    ('8', '₈'),
    ('9', '₉'),
    ('+', '₊'),
    ('-', '₋'),
    ('=', '₌'),
    ('(', '₍'),
    (')', '₎'),
    ('a', 'ₐ'),
    ('e', 'ₑ'),
    ('i', 'ᵢ'),
    ('n', 'ₙ'),
    ('x', 'ₓ'),
];

fn map_script(ch: char, table: &[(char, char)]) -> Option<char> {
    table.iter().find(|(k, _)| *k == ch).map(|(_, v)| *v)
}

/// Converts common LaTeX math commands into clean typographic Unicode math text.
pub fn render_latex_math(latex: &str) -> String {
    let mut s = latex.trim().to_string();
    let replacements = [
        ("\\alpha", "α"),
        ("\\beta", "β"),
        ("\\gamma", "γ"),
        ("\\delta", "δ"),
        ("\\epsilon", "ε"),
        ("\\theta", "θ"),
        ("\\lambda", "λ"),
        ("\\mu", "μ"),
        ("\\pi", "π"),
        ("\\sigma", "σ"),
        ("\\phi", "φ"),
        ("\\omega", "ω"),
        ("\\Delta", "Δ"),
        ("\\Sigma", "Σ"),
        ("\\Omega", "Ω"),
        ("\\sum", "∑"),
        ("\\prod", "∏"),
        ("\\int", "∫"),
        ("\\infty", "∞"),
        ("\\pm", "±"),
        ("\\times", "×"),
        ("\\div", "÷"),
        ("\\cdot", "·"),
        ("\\leq", "≤"),
        ("\\geq", "≥"),
        ("\\neq", "≠"),
        ("\\approx", "≈"),
        ("\\equiv", "≡"),
        ("\\sqrt", "√"),
        ("\\partial", "∂"),
        ("\\nabla", "∇"),
        ("\\in", "∈"),
        ("\\notin", "∉"),
        ("\\subset", "⊂"),
        ("\\cup", "∪"),
        ("\\cap", "∩"),
        ("\\to", "→"),
        ("\\rightarrow", "→"),
        ("\\leftarrow", "←"),
        ("\\Rightarrow", "⇒"),
        ("\\forall", "∀"),
        ("\\exists", "∃"),
    ];
    for (cmd, sym) in replacements {
        s = s.replace(cmd, sym);
    }

    fn find_matching_brace(s: &str) -> Option<usize> {
        let mut depth = 1usize;
        for (i, ch) in s.char_indices() {
            match ch {
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        return Some(i);
                    }
                }
                _ => {}
            }
        }
        None
    }

    // Handle \frac{a}{b} -> (a)/(b) or clean simple a/b
    while let Some(pos) = s.find("\\frac{") {
        let rest = &s[pos + 6..];
        if let Some(end_num) = find_matching_brace(rest) {
            let num = &rest[..end_num];
            let after_num = &rest[end_num + 1..];
            if let Some(after_mid) = after_num.strip_prefix('{') {
                if let Some(end_den) = find_matching_brace(after_mid) {
                    let den = &after_mid[..end_den];
                    let formatted = format!("({num})/({den})");
                    let tail_start = pos + 6 + end_num + 2 + end_den + 1;
                    s = format!("{}{}{}", &s[..pos], formatted, &s[tail_start..]);
                    continue;
                }
            }
        }
        break;
    }

    // Convert ^x / ^{xyz} and _x / _{xyz}
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '^' || ch == '_' {
            let table = if ch == '^' { SUPERSCRIPTS } else { SUBSCRIPTS };
            if chars.peek() == Some(&'{') {
                chars.next();
                let mut inner = String::new();
                for c in chars.by_ref() {
                    if c == '}' {
                        break;
                    }
                    inner.push(c);
                }
                if inner.chars().all(|c| map_script(c, table).is_some()) {
                    for c in inner.chars() {
                        out.push(map_script(c, table).unwrap_or(c));
                    }
                } else {
                    out.push(ch);
                    out.push('{');
                    out.push_str(&inner);
                    out.push('}');
                }
            } else if let Some(next_ch) = chars.next() {
                if let Some(mapped) = map_script(next_ch, table) {
                    out.push(mapped);
                } else {
                    out.push(ch);
                    out.push(next_ch);
                }
            }
        } else if ch != '{' && ch != '}' {
            out.push(ch);
        }
    }
    out
}

impl WriterDocument {
    /// Inserts a mathematical equation block after the block enclosing `offset`.
    pub fn insert_equation_block(&mut self, offset: usize, latex: &str) -> Result<u64, String> {
        let trimmed = latex.trim();
        if trimmed.is_empty() {
            return Err("Equation cannot be empty".to_string());
        }
        let rendered = render_latex_math(trimmed);
        let id = self.next_id();
        let mut block = RichBlock::new(id, EQUATION_BLOCK_KIND, &rendered);
        block.equation = Some(trimmed.to_string());
        block.style.alignment = loom_text::Alignment::Center;
        let insert_idx = crate::tables::block_insert_index(self, offset);
        self.blocks.insert(insert_idx, block);
        let start = self.blocks[..insert_idx]
            .iter()
            .map(|b| b.text.len_bytes() + 1)
            .sum::<usize>();
        self.set_selection(TextSelection::caret(start + rendered.len()));
        Ok(id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_common_latex_equations_cleanly() {
        assert_eq!(render_latex_math("E = mc^2"), "E = mc²");
        assert_eq!(
            render_latex_math("\\sum_{i=1}^{n} x_i \\leq \\infty"),
            "∑ᵢ₌₁ⁿ xᵢ ≤ ∞"
        );
        assert_eq!(render_latex_math("\\frac{a}{b} + \\pi"), "(a)/(b) + π");
    }

    #[test]
    fn insert_equation_block_stores_source_and_rendered_text() {
        let mut doc = WriterDocument::new("eq", "Eq");
        doc.replace_paragraphs("Intro");
        let id = doc
            .insert_equation_block(5, "a^2 + b^2 = c^2")
            .expect("insert equation");
        let block = doc.blocks.iter().find(|b| b.id == id).unwrap();
        assert_eq!(block.kind, EQUATION_BLOCK_KIND);
        assert_eq!(block.text.as_str(), "a² + b² = c²");
        assert_eq!(block.equation.as_deref(), Some("a^2 + b^2 = c^2"));
    }
}
