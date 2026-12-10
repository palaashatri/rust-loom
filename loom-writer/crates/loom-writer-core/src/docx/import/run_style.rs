//! Normalization of imported run styling that Writer treats as inherited.

use loom_text::{CharacterStyle, FontWeight};

/// Pages encodes bold/italic runs as font faces in DOCX (`Cambria Bold`,
/// `Cambria Bold Italic`) instead of `w:b`/`w:i`. When a run's family name
/// ends in such a suffix, strip it to the base family and model the cue:
/// bold/italic are set only on axes with no explicit `w:b`/`w:i` element, so
/// an explicit flag (including `w:val="0"`) always wins for its axis while
/// the family name itself still strips. A suffix that would leave no base
/// family is a family name, not a cue. The complex-script family strips the
/// same suffix textually, but no `cs_bold`/`cs_italic` is inferred from a
/// font name; CS gating is unchanged.
pub(super) fn apply_font_name_style_cues(
    style: &mut CharacterStyle,
    has_bold_flag: bool,
    has_italic_flag: bool,
) {
    if !style.font_family.is_empty() {
        let (base, bold_cue, italic_cue) = strip_style_suffix(&style.font_family);
        if bold_cue && !has_bold_flag {
            style.weight = FontWeight::Bold;
        }
        if italic_cue && !has_italic_flag {
            style.italic = true;
        }
        style.font_family = base;
    }
    if let Some(cs_family) = style.cs_font_family.clone() {
        let (base, _, _) = strip_style_suffix(&cs_family);
        style.cs_font_family = Some(base);
    }
}

/// Splits a trailing ` Bold` / ` Italic` / ` Oblique` face cue (or a paired
/// ` Bold Italic` / ` Bold Oblique` / ` Italic Bold`) off a family name,
/// case-insensitively. Returns the name unchanged with no cues when there is
/// no suffix or stripping would leave an empty base.
fn strip_style_suffix(name: &str) -> (String, bool, bool) {
    const SUFFIXES: [(&str, bool, bool); 6] = [
        (" bold italic", true, true),
        (" bold oblique", true, true),
        (" italic bold", true, true),
        (" bold", true, false),
        (" italic", false, true),
        (" oblique", false, true),
    ];
    let lower = name.to_ascii_lowercase();
    for (suffix, bold, italic) in SUFFIXES {
        if let Some(stripped) = lower.strip_suffix(suffix) {
            if stripped.trim().is_empty() {
                return (name.to_owned(), false, false);
            }
            let base = name[..name.len() - suffix.len()].trim_end();
            if !base.is_empty() {
                return (base.to_owned(), bold, italic);
            }
            return (name.to_owned(), false, false);
        }
    }
    (name.to_owned(), false, false)
}

/// Drop an explicit size that only restates the block's inherited size, so a
/// plain Word run stays an unstyled Writer run after import. Run fonts are
/// never cleared: the exporter omits `w:rFonts` for inherited text, so any
/// `w:rFonts` an external document declares is the author's choice.
///
/// A complex-script axis that merely mirrors the Latin axis it falls back
/// to on export (`w:bCs` restating `w:b`, `w:szCs` restating the size the
/// run exports) is dropped back to `None` for the same reason: the export
/// writes the mirror either way, so keeping the restatement would make a
/// save/reopen cycle invent a modeled axis the first import did not have.
pub(super) fn normalize(style: &mut CharacterStyle, kind: &str) {
    let default_size = CharacterStyle::default().font_size;
    let kind_size = if kind.starts_with("heading") {
        crate::PageStyle::default().font_size_for_kind(kind)
    } else {
        default_size
    };
    if (style.font_size - kind_size).abs() < 0.01 {
        style.font_size = default_size;
        style.explicit_size = false;
    }
    if style.cs_bold == Some(style.weight.numeric() >= FontWeight::Bold.numeric()) {
        style.cs_bold = None;
    }
    if style.cs_italic == Some(style.italic) {
        style.cs_italic = None;
    }
    if !style.font_family.is_empty()
        && style.cs_font_family.as_deref() == Some(style.font_family.as_str())
    {
        style.cs_font_family = None;
    }
    let mirror_size = if style.explicit_size {
        style.font_size
    } else {
        kind_size
    };
    if style
        .cs_font_size
        .is_some_and(|cs_size| (cs_size - mirror_size).abs() < 0.01)
    {
        style.cs_font_size = None;
    }
}
