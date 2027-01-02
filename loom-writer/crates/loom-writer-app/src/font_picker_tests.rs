//! The font family control: what the list holds and in what order, how a
//! choice reaches the document, and how the page and the list follow the
//! installed fonts.

use super::*;
use crate::actions_tests::{test_state, text_document};
use crate::document_formatting::{set_selection_font_family, DocumentSelection};
use crate::{FontPicker, FontPickerLine, GuiState, WriterApp, WriterReviewState};
use loom_writer_core::fonts::{FamilyResolution, FamilyStanding};
use loom_writer_core::test_fonts;
use loom_writer_core::TextSelection;
use slint::Model;
use std::rc::Rc;

fn names(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| (*value).to_owned()).collect()
}

/// Resolution against a pretend machine that has exactly `installed`.
fn resolver(installed: &'static [&'static str]) -> impl Fn(&str) -> FamilyResolution {
    move |name: &str| {
        let present = name.trim().is_empty()
            || name.eq_ignore_ascii_case("inter")
            || installed
                .iter()
                .any(|known| known.eq_ignore_ascii_case(name));
        FamilyResolution {
            requested: name.to_owned(),
            drawn: if present && !name.trim().is_empty() {
                name.to_owned()
            } else {
                "Inter".to_owned()
            },
            standing: if present {
                FamilyStanding::Installed
            } else {
                FamilyStanding::NotInstalled
            },
        }
    }
}

const INSTALLED: [&str; 5] = ["Arial", "Courier", "Garamond", "Georgia", "Inter"];

fn all_installed() -> Vec<String> {
    names(&INSTALLED)
}

#[test]
fn recent_fonts_come_first_then_the_documents_then_everything_installed() {
    let resolve = resolver(&["Arial", "Courier", "Georgia", "Inter"]);
    let rows = build_rows(
        &Inputs {
            recents: &names(&["Georgia", "Courier"]),
            document: &names(&["Garamond", "Georgia"]),
            installed: &all_installed(),
            query: "",
        },
        &resolve,
    );
    let shape: Vec<(Section, &str, &str)> = rows
        .iter()
        .map(|row| (row.section, row.value.as_str(), row.tag))
        .collect();
    assert_eq!(
        shape,
        [
            (Section::Recent, "Georgia", TAG_IN_USE),
            (Section::Recent, "Courier", ""),
            (Section::InDocument, "", TAG_IN_USE),
            (Section::InDocument, "Garamond", TAG_MISSING),
            // Garamond is not installed here, but it is still in the list of all
            // fonts only if it is installed: the catalogue lists what exists.
            (Section::AllFonts, "Arial", ""),
            (Section::AllFonts, "Inter", ""),
        ]
    );
    // The family a document asks for keeps its own name in the row, and the
    // preview is the stand-in that will really be drawn.
    let missing = rows.iter().find(|row| row.value == "Garamond").unwrap();
    assert_eq!(missing.label, "Garamond");
    assert_eq!(missing.preview, "Inter");
    let default = rows.iter().find(|row| row.value.is_empty()).unwrap();
    assert_eq!(default.label, "Default (Inter)");
}

#[test]
fn typing_filters_and_offers_an_unknown_name() {
    let resolve = resolver(&["Arial", "Courier", "Georgia", "Inter"]);
    let installed = all_installed();
    let inputs = |query| Inputs {
        recents: &[],
        document: &[],
        installed: &installed,
        query,
    };
    let values = |rows: &[Row]| rows.iter().map(|row| row.value.clone()).collect::<Vec<_>>();
    // Case does not matter, and names that start with the text come first.
    let rows = build_rows(&inputs("GA"), &resolve);
    assert_eq!(values(&rows)[0], "Garamond");
    assert!(
        rows.iter().all(|row| row.section != Section::Typed)
            || rows.last().unwrap().label == "Use \"GA\""
    );
    // A name that is not installed can still be used: the document keeps it.
    let rows = build_rows(&inputs("Palatino"), &resolve);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].section, Section::Typed);
    assert_eq!(rows[0].value, "Palatino");
    assert_eq!(rows[0].label, "Use \"Palatino\"");
    assert_eq!(rows[0].tag, TAG_MISSING);
    // An exact (case-insensitive) match is the font itself, not a typed name.
    let rows = build_rows(&inputs("georgia"), &resolve);
    assert_eq!(values(&rows), ["Georgia"]);
}

#[test]
fn layout_publishes_all_rows_with_section_headings() {
    let resolve = resolver(&INSTALLED);
    let installed: Vec<String> = (0..40).map(|n| format!("Family {n:02}")).collect();
    let rows = build_rows(
        &Inputs {
            recents: &[],
            document: &[],
            installed: &installed,
            query: "",
        },
        &resolve,
    );
    let lines = layout(&rows);
    // Headings: "In this document", "All fonts".
    let headings = lines
        .iter()
        .filter(|l| matches!(l, Line::Heading(_)))
        .count();
    assert_eq!(headings, 2);
    assert_eq!(lines.len(), rows.len() + 2);
    assert!(
        lines.len() > 40,
        "all installed rows are published without truncation"
    );
    let first_all = rows
        .iter()
        .position(|r| r.section == Section::AllFonts)
        .unwrap();
    let heading_at = lines
        .iter()
        .position(|l| matches!(l, Line::Heading("All fonts")))
        .unwrap();
    assert!(matches!(lines[heading_at + 1], Line::Item(i) if i == first_all));
}

#[test]
fn hidden_dot_system_fonts_are_filtered_and_more_than_nine_installed_fonts_are_published() {
    let _fonts = test_fonts::install(&[
        (".ADT Slab Numeric", 100),
        (".Al Bayan PUA", 100),
        (".SF NS Text", 100),
        ("Alpha Sans", 100),
        ("Beta Serif", 100),
        ("Gamma Mono", 100),
        ("Delta Display", 100),
        ("Epsilon Sans", 100),
        ("Zeta Serif", 100),
        ("Eta Sans", 100),
        ("Theta Mono", 100),
        ("Iota Sans", 100),
        ("Kappa Serif", 100),
        ("Lambda Sans", 100),
        ("Mu Display", 100),
    ]);
    let (app, _state) = session("Hello world");
    let picker = app.global::<FontPicker>();
    picker.invoke_open_requested();

    let published = lines(&app);
    let font_labels: Vec<String> = published
        .iter()
        .filter(|line| !line.heading)
        .map(|line| line.label.to_string())
        .collect();
    assert!(
        font_labels.len() > 12,
        "all installed fonts are published without 9-row truncation; got {}",
        font_labels.len()
    );
    assert!(
        !font_labels.iter().any(|label| label.starts_with('.')),
        "hidden dot-prefixed system fonts must not appear in All fonts: {font_labels:?}"
    );
    assert!(font_labels.contains(&"Alpha Sans".to_string()));
    assert!(font_labels.contains(&"Mu Display".to_string()));
    assert_eq!(picker.get_match_count() as usize, font_labels.len());

    // Moving down updates selected_line so the Flickable keeps the selection visible.
    let initial_line = picker.get_selected_line();
    picker.invoke_move(10);
    assert!(
        picker.get_selected_line() > initial_line,
        "selected-line advances when moving down"
    );
}

#[test]
fn only_printable_keys_open_the_list_filtered() {
    assert!(is_printable("g"));
    assert!(is_printable("7"));
    assert!(is_printable("\u{e9}"));
    assert!(!is_printable(" "));
    assert!(
        !is_printable("\u{f700}"),
        "arrow keys are private-use characters"
    );
    assert!(!is_printable("\u{8}"));
    assert!(!is_printable("ab"));
    assert!(!is_printable(""));
}

// --- the window -------------------------------------------------------------

fn session(text: &str) -> (WriterApp, Rc<GuiState>) {
    crate::typing_style::clear();
    let dialogs = Rc::new(loom_desktop::ScriptedFileDialogs::new([], [None]));
    let (app, state) = test_state(text_document(text), dialogs);
    crate::wire_writer_shared_callbacks(&app, &state, None);
    crate::apply_state(&app, &state);
    (app, state)
}

fn lines(app: &WriterApp) -> Vec<FontPickerLine> {
    app.global::<FontPicker>().get_lines().iter().collect()
}

fn index_of(app: &WriterApp, label: &str) -> i32 {
    lines(app)
        .iter()
        .find(|line| !line.heading && line.label == label)
        .unwrap_or_else(|| {
            panic!(
                "{label:?} is not in {:?}",
                lines(app)
                    .iter()
                    .map(|l| l.label.to_string())
                    .collect::<Vec<_>>()
            )
        })
        .index
}

fn family_runs(state: &GuiState) -> Vec<(usize, usize, String)> {
    state.current.borrow().blocks[0]
        .runs
        .iter()
        .map(|run| (run.start, run.end, run.style.font_family.clone()))
        .collect()
}

fn rightmost_painted_glyph_x(app: &WriterApp) -> f32 {
    let mut rightmost: Option<f32> = None;
    for row in app.get_render_blocks().iter() {
        for tile in row.glyph_tiles.iter() {
            let Some(pixels) = tile.source.to_rgba8() else {
                continue;
            };
            let pixel_width = pixels.width() as usize;
            if pixel_width == 0 {
                continue;
            }
            for (index, pixel) in pixels.as_bytes().as_chunks::<4>().0.iter().enumerate() {
                if pixel[3] == 0 {
                    continue;
                }
                let x = tile.x + (index % pixel_width) as f32 * tile.width / pixel_width as f32;
                rightmost = Some(rightmost.map_or(x, |previous| previous.max(x)));
            }
        }
    }
    rightmost.expect("the rendered line has painted glyphs")
}

#[test]
fn choosing_a_family_for_a_selection_is_one_undoable_edit() {
    let _fonts = test_fonts::install(&[("Wider", 200)]);
    let (app, state) = session("Hello world");
    app.invoke_selection_changed(0, 5);
    let picker = app.global::<FontPicker>();

    picker.invoke_open_requested();
    assert!(picker.get_open());
    assert_eq!(picker.get_current().as_str(), "Inter");
    // Everything installed is listed, the bundled Inter among it.
    picker.invoke_query_edited("wid".into());
    let index = index_of(&app, "Wider");
    picker.invoke_choose(index);

    assert!(!picker.get_open(), "choosing closes the list");
    assert_eq!(
        family_runs(&state),
        [(0, 5, "Wider".to_owned()), (5, 11, String::new())]
    );
    assert_eq!(picker.get_current().as_str(), "Wider");
    let undo_steps = state.history.borrow().undo_len();
    assert_eq!(undo_steps, 1, "the whole selection is one history entry");

    app.invoke_undo();
    assert!(
        family_runs(&state)
            .iter()
            .all(|(_, _, family)| family.is_empty()),
        "one undo puts the family back"
    );
    assert_eq!(picker.get_current().as_str(), "Inter");
}

#[test]
fn a_selection_with_two_families_reads_mixed() {
    let _fonts = test_fonts::install(&[("Wider", 200)]);
    let (app, state) = session("Hello world");
    {
        let mut document = state.current.borrow().clone();
        set_selection_font_family(&mut document, DocumentSelection::range(6, 11), "Wider");
        *state.current.borrow_mut() = document;
    }
    app.invoke_selection_changed(0, 11);
    crate::apply_state(&app, &state);
    let picker = app.global::<FontPicker>();
    assert_eq!(picker.get_current().as_str(), "Mixed");
    app.invoke_selection_changed(6, 11);
    crate::apply_state(&app, &state);
    assert_eq!(picker.get_current().as_str(), "Wider");
    assert_eq!(picker.get_current_note().as_str(), "");
}

#[test]
fn a_family_chosen_at_a_caret_is_taken_by_the_text_typed_next() {
    let _fonts = test_fonts::install(&[("Wider", 200)]);
    let (app, state) = session("Hello");
    app.invoke_selection_changed(5, 5);
    let picker = app.global::<FontPicker>();
    picker.invoke_open_requested();
    picker.invoke_query_edited("Wider".into());
    picker.invoke_choose(index_of(&app, "Wider"));
    assert!(
        family_runs(&state).is_empty(),
        "no text changed, so no history entry"
    );
    assert_eq!(state.history.borrow().undo_len(), 0);
    assert_eq!(app.get_status_right().as_str(), "Wider for new text");
    assert_eq!(
        picker.get_current().as_str(),
        "Wider",
        "the field shows what typing will use"
    );

    app.invoke_document_edited("HelloX".into(), 6, 6);
    assert_eq!(
        family_runs(&state),
        [(0, 5, String::new()), (5, 6, "Wider".to_owned())],
        "only the typed character takes the family"
    );
}

#[test]
fn a_font_the_document_names_but_this_machine_lacks_is_marked_not_installed() {
    let _fonts = test_fonts::install(&[]);
    let (app, state) = session("Hello world");
    {
        let mut document = state.current.borrow().clone();
        set_selection_font_family(
            &mut document,
            DocumentSelection::range(0, 5),
            "Zzyzx Display",
        );
        document.set_selection(TextSelection::range(0, 5));
        *state.current.borrow_mut() = document;
    }
    crate::apply_state(&app, &state);
    let picker = app.global::<FontPicker>();
    assert_eq!(picker.get_current().as_str(), "Zzyzx Display");
    assert_eq!(picker.get_current_note().as_str(), "Not installed");

    picker.invoke_open_requested();
    let all = lines(&app);
    let row = all
        .iter()
        .find(|line| line.label == "Zzyzx Display")
        .expect("the document's font is listed");
    assert_eq!(row.tag.as_str(), "Not installed");
    assert!(
        all.iter()
            .any(|line| line.heading && line.label == "In this document"),
        "under its own heading"
    );
    // The highlight starts on the font in use.
    assert_eq!(picker.get_selected(), row.index);
}

#[test]
fn the_keyboard_opens_filters_moves_and_chooses() {
    let _fonts = test_fonts::install(&[("Wider", 200), ("Wideish", 120)]);
    let (app, state) = session("Hello world");
    app.invoke_selection_changed(0, 5);
    let picker = app.global::<FontPicker>();

    // A letter typed on the closed field opens the list filtered by it.
    picker.invoke_type_ahead("w".into());
    assert!(picker.get_open());
    assert_eq!(picker.get_query().as_str(), "w");
    let shown: Vec<String> = lines(&app)
        .iter()
        .filter(|line| !line.heading)
        .map(|line| line.label.to_string())
        .collect();
    assert!(
        shown.iter().all(|label| label.to_lowercase().contains('w')),
        "{shown:?}"
    );
    assert_eq!(picker.get_selected(), 0, "the first match is highlighted");

    // Down moves to the next match; it stops at the end instead of wrapping.
    picker.invoke_move(1);
    assert_eq!(picker.get_selected(), 1);
    picker.invoke_move(100);
    assert_eq!(picker.get_selected(), picker.get_match_count() - 1);
    picker.invoke_move(-100);
    assert_eq!(picker.get_selected(), 0);

    // Enter chooses the highlighted font.
    let chosen = lines(&app)
        .iter()
        .find(|line| !line.heading && line.index == picker.get_selected())
        .map(|line| line.label.to_string())
        .unwrap();
    picker.invoke_choose(picker.get_selected());
    assert_eq!(family_runs(&state)[0].2, chosen);

    // Escape closes without changing anything.
    picker.invoke_open_requested();
    picker.invoke_close_requested();
    assert!(!picker.get_open());
    assert_eq!(family_runs(&state)[0].2, chosen);
}

#[test]
fn the_page_re_measures_when_the_scan_delivers_the_installed_fonts() {
    let fonts = test_fonts::install(&[]);
    let (app, state) = session("Hello world");
    crate::font_picker::attach_for_test(&app, &state);
    {
        let mut document = state.current.borrow().clone();
        set_selection_font_family(&mut document, DocumentSelection::range(0, 11), "Wider");
        *state.current.borrow_mut() = document;
    }
    crate::apply_state(&app, &state);
    let advance = || {
        let document = state.current.borrow();
        loom_writer_core::text_advance("Hello world", 0, &document.blocks[0].runs, 11.0)
    };
    let narrow = advance();
    let narrow_ink_right = rightmost_painted_glyph_x(&app);
    assert_eq!(
        app.global::<FontPicker>().get_current_note().as_str(),
        "Not installed"
    );

    // The scan finishes: the page is reprojected with the now-installed face.
    fonts.add(&[("Wider", 200)]);
    crate::font_picker::catalogue_ready(loom_writer_core::fonts::font_catalog());
    assert!(
        advance() > narrow * 1.5,
        "the line is measured in Wider now"
    );
    assert!(
        rightmost_painted_glyph_x(&app) > narrow_ink_right + 5.0,
        "the rasterized line's painted extent follows the wider measurement"
    );
    assert_eq!(app.global::<FontPicker>().get_current_note().as_str(), "");
}

#[test]
fn a_line_with_two_families_is_drawn_as_rows_placed_by_the_measurement() {
    let _fonts = test_fonts::install(&[("Wider", 200)]);
    let (app, state) = session("Hello wide world");
    {
        let mut document = state.current.borrow().clone();
        set_selection_font_family(&mut document, DocumentSelection::range(6, 10), "Wider");
        *state.current.borrow_mut() = document;
    }
    crate::apply_state(&app, &state);

    // The live page rasterizes one shaped line. Its family-separated fallback
    // projection keeps the measured rows and offsets when glyph rasterization
    // is not available.
    let rasterized_rows: Vec<_> = app.get_render_blocks().iter().collect();
    assert_eq!(rasterized_rows.len(), 1, "the shaped line is one page row");
    assert!(
        rasterized_rows[0].glyph_tiles.row_count() > 0,
        "the live page paints its shaped glyph tiles"
    );

    let document = state.current.borrow();
    let projection =
        crate::projection::project(&document, loom_writer_core::PageViewport::default(), None);
    let rows = projection.rows;
    let families: Vec<String> = rows.iter().map(|row| row.font_family.to_string()).collect();
    assert_eq!(
        families,
        ["", "Wider", ""],
        "the text fallback keeps the three measured family stretches"
    );

    let runs = &document.blocks[0].runs;
    let before = loom_writer_core::text_advance("Hello ", 0, runs, 11.0);
    let through = loom_writer_core::text_advance("Hello wide", 0, runs, 11.0);
    assert_eq!(
        rows[2].segments.row_data(0).map(|s| s.text.to_string()),
        Some(" world".to_string())
    );
    assert!(
        (rows[1].x - before).abs() < 0.05,
        "{} against {before}",
        rows[1].x
    );
    assert!(
        (rows[2].x - through).abs() < 0.05,
        "{} against {through}",
        rows[2].x
    );
    assert!(rows[1].x > rows[0].x && rows[2].x > rows[1].x);
}

#[test]
fn a_pdf_export_status_does_not_claim_unverified_font_substitution() {
    let directory =
        std::env::temp_dir().join(format!("loom-writer-pdf-note-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    let path = directory.join("note.pdf");
    let dialogs = Rc::new(loom_desktop::ScriptedFileDialogs::new(
        [],
        [Some(path.clone())],
    ));
    let mut document = text_document("Set in Georgia and Garamond");
    set_selection_font_family(&mut document, DocumentSelection::range(7, 14), "Georgia");
    set_selection_font_family(&mut document, DocumentSelection::range(19, 27), "Garamond");
    let (app, state) = test_state(document, dialogs);
    crate::wire_writer_shared_callbacks(&app, &state, None);
    crate::apply_state(&app, &state);
    app.invoke_export_pdf();
    let review = app.global::<WriterReviewState>();
    assert!(
        review.get_pdf_export_open(),
        "PDF export offers the Final and Review views before writing"
    );
    review.invoke_export_pdf_view(0);
    let status = app.get_status_left().to_string();
    assert!(path.is_file(), "the PDF was written: {status}");
    assert_eq!(status, format!("Exported {} (Final view)", path.display()));

    // A document in the document font gets no note.
    assert_eq!(
        crate::pdf_export_message(&path, &text_document("plain")),
        format!("Exported {}", path.display())
    );
    let _ = std::fs::remove_dir_all(&directory);
}

/// The list tells assistive technology which font the selection is set in.
#[test]
fn the_open_list_marks_the_current_font_as_checked() {
    use i_slint_backend_testing::{AccessibleRole, ElementHandle};
    let _fonts = test_fonts::install(&[("Wider", 200)]);
    let (app, _state) = session("Hello world");
    app.invoke_selection_changed(0, 5);
    app.set_show_inspector(true);
    app.set_inspector_quiet_open(true);
    let _ =
        loom_test_support::capture::snapshot_component(&app, 1280.0, 800.0, 1.0).expect("render");
    let picker = app.global::<FontPicker>();
    picker.invoke_open_requested();
    picker.invoke_choose(index_of(&app, "Wider"));
    picker.invoke_open_requested();
    loom_test_support::capture::advance_time(std::time::Duration::from_secs(1));
    let _ =
        loom_test_support::capture::snapshot_component(&app, 1280.0, 800.0, 1.0).expect("render");

    // Row labels carry the list's tag, such as "Wider, in use".
    let checked: Vec<String> = ElementHandle::find_by_element_type_name(&app, "Rectangle")
        // Segmented controls elsewhere in the window are checked too.
        .filter(|row| row.accessible_role() == Some(AccessibleRole::ListItem))
        .filter(|row| row.accessible_checked() == Some(true))
        .filter_map(|row| row.accessible_label())
        .map(|label| label.split(',').next().unwrap_or_default().to_owned())
        .collect();
    assert_eq!(checked, ["Wider"]);
}
