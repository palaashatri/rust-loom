//! Complex-script run properties (`w:bCs`, `w:iCs`, `w:szCs`, `w:rFonts
//! w:cs`) and the axes that are still dropped.
//!
//! Body and table runs carry the complex-script axes on their character
//! style ([`loom_text::CharacterStyle`]) when the run's own text is in a
//! complex script, so they round-trip through DOCX export. Modeling is
//! interop-only: rendering keeps using the Latin axes, so a complex-script
//! axis never restyles Latin text. Producers stamp `w:cs` fonts on plain
//! Latin runs; those runs keep no complex-script fields and stay silent.
//!
//! Still unmodeled, and therefore still warned about when they disagree
//! with the Latin axes on a complex-script run: the `w:kernCs` kerning
//! threshold everywhere, and every complex-script axis in headers,
//! footers, and footnotes, whose models hold plain text only.

use loom_package::zip::PackageArchive;
use loom_text::CharacterStyle;
use roxmltree::Node;

use super::{xml_property_is_enabled, W_NS};

/// Maximum XML size per DOCX part inspected for complex-script formatting.
/// Parts beyond this are skipped for warning purposes only; their text
/// still imports.
const MAX_PART_XML_BYTES: usize = 8 * 1_024 * 1_024;

#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct ArchiveLosses {
    pub axes: Vec<&'static str>,
    pub locations: Vec<&'static str>,
}

/// Scans `word/document.xml`, any `word/header*.xml` / `word/footer*.xml`, and
/// the resolved footnotes part in `archive` for complex-script run properties
/// that cannot be represented: in the body only `w:kernCs` (the other axes
/// are modeled on the run style), in headers/footers/footnotes every axis
/// that differs from the Latin formatting.
pub(super) fn archive_losses(
    archive: &PackageArchive,
    body_document: Option<&roxmltree::Document<'_>>,
) -> ArchiveLosses {
    let mut losses = ArchiveLosses::default();

    let body_hit = match body_document {
        Some(doc) => collect_losses(doc, &mut losses.axes, true),
        None => scan_archive_part(archive, "word/document.xml", &mut losses.axes, true),
    };
    if body_hit {
        losses.locations.push("body");
    }

    let mut header_hit = false;
    let mut footer_hit = false;
    for path in archive.paths() {
        if is_word_part_matching(path, "header") {
            header_hit |= scan_archive_part(archive, path, &mut losses.axes, false);
        } else if is_word_part_matching(path, "footer") {
            footer_hit |= scan_archive_part(archive, path, &mut losses.axes, false);
        }
    }
    if header_hit {
        losses.locations.push("headers");
    }
    if footer_hit {
        losses.locations.push("footers");
    }
    let footnotes_path = super::super::footnotes::footnotes_part_path(archive)
        .ok()
        .flatten()
        .unwrap_or_else(|| "word/footnotes.xml".to_string());
    if scan_archive_part(archive, &footnotes_path, &mut losses.axes, false) {
        losses.locations.push("footnotes");
    }

    losses
}

/// Builds the user-visible fidelity warning when any part drops complex-script
/// formatting.
pub(super) fn unsupported_warning(
    archive: &PackageArchive,
    body_document: Option<&roxmltree::Document<'_>>,
) -> Option<String> {
    let losses = archive_losses(archive, body_document);
    if losses.axes.is_empty() {
        return None;
    }
    Some(format!(
        "Complex-script (Arabic/Hebrew) run formatting in {} is not supported: {} \
         cannot be represented and is ignored; the affected text itself is imported.",
        losses.locations.join(", "),
        losses.axes.join(", ")
    ))
}

fn is_word_part_matching(path: &str, prefix: &str) -> bool {
    path.strip_prefix("word/").is_some_and(|name| {
        !name.contains('/') && name.starts_with(prefix) && name.ends_with(".xml")
    })
}

fn scan_archive_part(
    archive: &PackageArchive,
    path: &str,
    axes: &mut Vec<&'static str>,
    modeled: bool,
) -> bool {
    let Some(bytes) = archive.get(path) else {
        return false;
    };
    if bytes.len() > MAX_PART_XML_BYTES {
        return false;
    }
    let Ok(xml) = std::str::from_utf8(bytes) else {
        return false;
    };
    let Ok(document) = roxmltree::Document::parse(xml) else {
        return false;
    };
    collect_losses(&document, axes, modeled)
}

/// Whether `run` carries any complex-script text in its `w:t`/`w:delText`
/// children. Only such runs model the `w:*Cs` / `w:cs` axes.
pub(super) fn run_has_complex_script_text(run: Node<'_, '_>) -> bool {
    run.descendants()
        .filter(|node| node.has_tag_name((W_NS, "t")) || node.has_tag_name((W_NS, "delText")))
        .filter_map(|node| node.text())
        .any(|text| text.chars().any(is_complex_script_char))
}

/// Drops the complex-script axes from `style` unless `run` carries
/// complex-script text. LibreOffice (and Word) stamp complex-script
/// properties on ordinary Latin runs — `w:cs` fonts above all — and a
/// Latin run must neither gain the fields nor warn.
pub(super) fn retain_complex_script_axes(style: &mut CharacterStyle, run: Node<'_, '_>) {
    if !run_has_complex_script_text(run) {
        style.cs_font_family = None;
        style.cs_bold = None;
        style.cs_italic = None;
        style.cs_font_size = None;
    }
}

/// Records complex-script run properties in `document` that cannot be
/// represented. When `modeled` is set (body and table runs, whose character
/// style carries the axes), only the unmodeled `w:kernCs` threshold is a
/// loss; otherwise every axis that differs from the Latin formatting is.
/// Returns `true` if at least one loss was observed.
fn collect_losses(
    document: &roxmltree::Document<'_>,
    axes: &mut Vec<&'static str>,
    modeled: bool,
) -> bool {
    const BOLD: &str = "bold (w:bCs)";
    const ITALIC: &str = "italic (w:iCs)";
    const SIZE: &str = "size (w:szCs)";
    const FONT: &str = "font (w:rFonts w:cs)";
    const KERN: &str = "kerning threshold (w:kernCs)";
    let mut found = false;
    let mut record = |loss: &'static str| {
        found = true;
        if !axes.contains(&loss) {
            axes.push(loss);
        }
    };
    for run in document
        .descendants()
        .filter(|node| node.has_tag_name((W_NS, "r")))
    {
        let Some(properties) = run.children().find(|node| node.has_tag_name((W_NS, "rPr"))) else {
            continue;
        };
        // LibreOffice (and Word) stamp complex-script properties on
        // ordinary Latin runs — `w:cs` fonts above all. A dropped axis
        // only matters when the run's own glyphs are complex-script;
        // Latin text is rendered from the Latin axes import already reads.
        if !run_has_complex_script_text(run) {
            continue;
        }
        let toggled = |name: &str| {
            properties
                .children()
                .find(|node| node.has_tag_name((W_NS, name)))
                .map(xml_property_is_enabled)
        };
        let half_points = |name: &str| {
            properties
                .children()
                .find(|node| node.has_tag_name((W_NS, name)))
                .and_then(|node| node.attribute((W_NS, "val")))
                .and_then(|value| value.parse::<f32>().ok())
        };
        let fonts = properties
            .children()
            .find(|node| node.has_tag_name((W_NS, "rFonts")));

        // The kerning threshold has no modeled counterpart anywhere.
        if properties
            .children()
            .any(|node| node.has_tag_name((W_NS, "kernCs")))
        {
            record(KERN);
        }
        if modeled {
            continue;
        }
        if toggled("bCs").is_some_and(|cs| cs != toggled("b").unwrap_or(false)) {
            record(BOLD);
        }
        if toggled("iCs").is_some_and(|cs| cs != toggled("i").unwrap_or(false)) {
            record(ITALIC);
        }
        if half_points("szCs").is_some_and(|cs| Some(cs) != half_points("sz")) {
            record(SIZE);
        }
        let script_font = fonts.and_then(|fonts| fonts.attribute((W_NS, "cs")));
        let latin_font = fonts.and_then(|fonts| fonts.attribute((W_NS, "ascii")));
        if script_font.is_some_and(|font| Some(font) != latin_font) {
            record(FONT);
        }
    }
    found
}

/// Whether `c` belongs to a script Word styles through the complex-script
/// (`w:*Cs`, `w:cs`) axes: Arabic, Hebrew, and the other RTL and Indic /
/// Southeast-Asian scripts. Latin, Greek, Cyrillic, and CJK text never
/// qualifies, so a stray `w:cs` font on an English run stays silent.
fn is_complex_script_char(c: char) -> bool {
    matches!(c,
        // Hebrew and its presentation forms.
        '\u{0590}'..='\u{05FF}' | '\u{FB1D}'..='\u{FB4F}'
        // Arabic blocks and presentation forms.
        | '\u{0600}'..='\u{06FF}' | '\u{0750}'..='\u{077F}'
        | '\u{08A0}'..='\u{08FF}' | '\u{0870}'..='\u{089F}'
        | '\u{FB50}'..='\u{FDFF}' | '\u{FE70}'..='\u{FEFF}'
        // Syriac, Thaana, Nko, Samaritan, Mandaic.
        | '\u{0700}'..='\u{074F}' | '\u{0780}'..='\u{07BF}'
        | '\u{07C0}'..='\u{07FF}' | '\u{0800}'..='\u{085F}'
        // Indic and Southeast-Asian complex scripts (Devanagari through
        // Myanmar in the 0900–0FFF range).
        | '\u{0900}'..='\u{0FFF}'
        // Adlam (1E900 block start) and Hanifi Rohingya.
        | '\u{1E900}'..='\u{1E95F}' | '\u{10D00}'..='\u{10D8F}'
    )
}
