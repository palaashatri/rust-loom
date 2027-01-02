use super::*;
use loom_text::{Alignment, FontWeight, ParagraphDirection};

fn rtf(body: &str) -> TextImport {
    let file = format!(
        "{{\\rtf1\\ansi\\ansicpg1252\\deff0{{\\fonttbl{{\\f0\\fcharset0 Arial;}}\
         {{\\f1\\fcharset204 Courier New;}}}}{body}}}"
    );
    import_rtf(file.as_bytes(), "file").expect("import")
}

fn texts(import: &TextImport) -> Vec<&str> {
    import
        .document
        .blocks
        .iter()
        .map(|b| b.text.as_str())
        .collect()
}

#[test]
fn rtf_paragraphs_and_character_formatting_are_kept() {
    let import = rtf(
        "{\\colortbl;\\red255\\green0\\blue0;}\\pard\\qc Plain {\\b\\i\\fs36\\cf1 bold} tail\\par\n\
         \\pard\\qj two\\line lines\\par",
    );
    assert_eq!(texts(&import), ["Plain bold tail", "two\u{b}lines"]);
    let block = &import.document.blocks[0];
    assert_eq!(block.style.alignment, Alignment::Center);
    assert_eq!(
        import.document.blocks[1].style.alignment,
        Alignment::Justify
    );
    let bold = block
        .runs
        .iter()
        .find(|run| run.start == 6)
        .expect("bold run");
    assert_eq!((bold.end, bold.style.weight), (10, FontWeight::Bold));
    assert!(bold.style.italic);
    assert_eq!(bold.style.font_size, 18.0);
    assert_eq!(bold.style.font_family, "Arial");
    assert_eq!(bold.style.color.as_deref(), Some("#FF0000FF"));
    assert!(import.dropped.is_empty(), "{:?}", import.dropped);
}

#[test]
fn rtf_unicode_and_code_page_characters_decode() {
    let import =
        rtf("\\uc1\\u233?caf\\'e9 \\u-10179?\\u-8704? {\\f1\\'cf\\'f0} \\emdash\\~\\{\\}\\\\\\par");
    assert_eq!(
        texts(&import),
        ["\u{e9}caf\u{e9} \u{1f600} \u{41f}\u{440} \u{2014}\u{a0}{}\\"]
    );
}

#[test]
fn rtf_headings_lists_tables_direction_and_title() {
    let import = rtf(
        "{\\stylesheet{\\s0 Normal;}{\\s2 heading 2;}}{\\info{\\title My Report}{\\author A}}\
         \\pard\\s2 Head\\par\
         \\pard\\ls1\\ilvl1{\\listtext\\'b7\\tab}dot\\par\
         \\pard\\ls2{\\listtext 1.\\tab}one\\par\
         \\trowd\\cellx100\\cellx200\\pard\\intbl a\\cell {\\b b}\\cell\\row\
         \\trowd\\cellx100\\cellx200\\pard\\intbl c\\par d\\cell e\\cell\\row\
         \\pard\\rtlpar after\\par",
    );
    let blocks = &import.document.blocks;
    let kinds: Vec<&str> = blocks.iter().map(|b| b.kind.as_str()).collect();
    assert_eq!(
        kinds,
        [
            "heading2",
            "list-bulleted",
            "list-numbered",
            "table",
            "paragraph"
        ]
    );
    assert_eq!(import.document.title, "My Report");
    assert_eq!(texts(&import)[..3], ["Head", "dot", "one"]);
    assert_eq!(blocks[1].style.list_level, 1);
    let table = blocks[3].table.as_deref().expect("typed table");
    assert_eq!((table.row_count(), table.col_count()), (2, 2));
    assert_eq!(table.cell_text(0, 1).as_deref(), Some("b"));
    assert_eq!(table.cell_text(1, 0).as_deref(), Some("c\u{b}d"));
    assert_eq!(blocks[4].style.direction, ParagraphDirection::RightToLeft);
    // The saved package must read back.
    let saved = crate::save_document(&import.document).expect("save");
    let reopened = crate::load_document(&saved).expect("load");
    assert_eq!(reopened.blocks.len(), 5);
}

#[test]
fn rtf_reports_what_it_drops() {
    let import = rtf(
        "{\\header head}{\\*\\generator Word;}a{\\*\\footnote note}{\\pict\\pngblip 8950}\
         {\\v secret}{\\deleted gone}{\\field{\\*\\fldinst HYPERLINK \"http://x\"}{\\fldrslt link}}\
         {\\object{\\*\\objdata 00}}{\\*\\unknown zzz}\\par",
    );
    assert_eq!(texts(&import), ["alink"]);
    let dropped = import.dropped.join("; ");
    for expected in [
        "headers",
        "footnotes",
        "pictures",
        "hidden text",
        "deletions",
        "link addresses",
        "embedded objects",
    ] {
        assert!(dropped.contains(expected), "{expected}: {dropped}");
    }
}

#[test]
fn rtf_page_geometry_is_kept_and_binary_data_is_skipped() {
    let import = rtf("\\paperw11906\\paperh16838\\margl720{\\*\\x\\bin3 }}{}x\\par");
    assert_eq!(texts(&import), ["x"]);
    let page = import.document.page.page_style();
    assert!((page.width_pt - 595.3).abs() < 0.1);
    assert!((page.margin_left_pt - 36.0).abs() < 0.1);
}

#[test]
fn hostile_rtf_is_refused_not_guessed() {
    let deep = format!("{{\\rtf1{}", "{".repeat(100_000));
    let long = format!("{{\\rtf1 {}}}", "a".repeat(MAX_PARAGRAPH_BYTES + 1));
    let wide = format!("{{\\rtf1 {}\\row}}", "\\cell".repeat(64));
    let paragraphs = format!("{{\\rtf1 {}}}", "\\par ".repeat(MAX_PARAGRAPHS + 1));
    for (bytes, reason) in [
        (b"PK\x03\x04".to_vec(), "not an RTF"),
        (b"{\\rtf1 open".to_vec(), "truncated"),
        (b"{\\rtf1{\\pict\\bin999999999 }}".to_vec(), "past the end"),
        (b"{\\rtf1 \\'zz}".to_vec(), "malformed"),
        (deep.into_bytes(), "too deeply"),
        (long.into_bytes(), "too long"),
        (wide.into_bytes(), "table"),
        (paragraphs.into_bytes(), "paragraphs"),
        (vec![b'{'; MAX_TEXT_IMPORT_BYTES + 1], "limit"),
    ] {
        let error = import_rtf(&bytes, "x").expect_err(reason);
        assert!(error.contains(reason), "{reason}: {error}");
    }
    // Every truncation and a spread of damaged bytes end in a result, not a panic.
    let sample =
        b"{\\rtf1\\ansi{\\fonttbl{\\f0 A;}}\\trowd\\intbl\\u-10179?\\'e9\\cell\\row\\bin2 ab}";
    for end in 0..sample.len() {
        let _ = import_rtf(&sample[..end], "x");
        for byte in [b'{', b'}', b'\\', b'9', 0, 0xFF] {
            let mut damaged = sample.to_vec();
            damaged[end] = byte;
            let _ = import_rtf(&damaged, "x");
        }
    }
    let huge_numbers = b"{\\rtf1\\fs99999999999\\li-99999999999\\u99999999999 ?x\\par}";
    import_rtf(huge_numbers, "x").expect("numbers saturate");
}

#[test]
fn plain_text_keeps_lines_and_reads_common_encodings() {
    let import = import_plain_text(b"\xEF\xBB\xBFa\r\n\r\n\tb\n", "notes").expect("utf-8");
    assert_eq!(texts(&import), ["a", "", "\tb"]);
    assert_eq!(import.document.title, "notes");
    assert!(import.dropped.is_empty());
    let utf16 = import_plain_text(b"\xFF\xFEh\0i\0", "x").expect("utf-16");
    assert_eq!(texts(&utf16), ["hi"]);
    let latin = import_plain_text(b"caf\xe9\x1f", "x").expect("windows-1252");
    assert_eq!(texts(&latin), ["caf\u{e9}"]);
    assert_eq!(latin.dropped.len(), 2, "{:?}", latin.dropped);
    assert!(import_plain_text(b"a\0b", "x").is_err());
    assert!(import_plain_text(&vec![b'a'; MAX_PARAGRAPH_BYTES + 1], "x").is_err());
}
