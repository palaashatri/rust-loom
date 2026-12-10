//! Normalization of imported run styling that Writer treats as inherited.

use loom_text::{CharacterStyle, FontWeight};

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
