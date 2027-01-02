# Loom Writer

Loom Writer is a local-first word processor. Documents are open, inspectable `.loomdoc` packages on your own computer; nothing is uploaded and no account is needed. It exports PDF, Word `.docx` and Markdown.

**Platforms verified (2026-11-24):** macOS (`aarch64-apple-darwin`), Windows (`x86_64-pc-windows-msvc`), and Linux (`x86_64-unknown-linux-gnu`).

**Status: `ACCEPTANCE_BLOCKED` (within `office-v1`; suite gate stays `ACCEPTANCE_BLOCKED` pending Gate 2 human visual sign-off).** The live gate and application quality table live in [docs/workflow/current.md](../docs/workflow/current.md), and the 2026-11-24 verification ledger lives in [docs/audits/uiux-2026-10-27.md](../docs/audits/uiux-2026-10-27.md#pr-28-audit-remediation--macos-visualfunctional-parity-audit--2026-11-24).

Evidence tags used below:

- **[tests]** covered by automated tests. On 2026-11-24, `cargo test --manifest-path loom-writer/Cargo.toml --workspace --locked` passed across 11 suites (`1,368 passed; 0 failed; 5 ignored`).

## Visual feature tour

| Feature | Preview |
|---|---|
| **Start Hub & Recents** | ![Loom Writer Start Hub](docs/screenshots/start-hub.png) |
| **Template Chooser** (Blank, Executive Report, Business Letter, CV, Newsletter) | ![Loom Writer Template Chooser](docs/screenshots/template-chooser.png) |
| **Interactive Welcome Guide** | ![Loom Writer Welcome Guide](docs/screenshots/welcome-guide.png) |
| **Typography, Font Picker & Format Inspector** | ![Loom Writer Typography and Font Picker](docs/screenshots/typography-and-font-picker.png) |
| **Bulleted & Numbered Lists** (disc/circle/square/dash & `1.`/`a.`/`A.`/`i.`/`I.`) | ![Loom Writer Lists and Styles](docs/screenshots/lists-and-styles.png) |
| **Tables & Table Inspector** | ![Loom Writer Tables and Inspector](docs/screenshots/tables-and-inspector.png) |
| **Outline Navigator & Page Setup** | ![Loom Writer Outline and Page Setup](docs/screenshots/outline-and-page-setup.png) |
| **Headers, Footers & Footnotes** | ![Loom Writer Headers Footers Footnotes](docs/screenshots/headers-footers-footnotes.png) |
| **Comments & Tracked Changes** | ![Loom Writer Comments and Track Changes](docs/screenshots/comments-and-track-changes.png) |
| **Find & Replace** | ![Loom Writer Find and Replace](docs/screenshots/find-and-replace.png) |
| **Word Count & Reading Time** | ![Loom Writer Word Count](docs/screenshots/word-count.png) |
| **Command Palette (`Cmd+K`)** | ![Loom Writer Command Palette](docs/screenshots/command-palette.png) |
| **Print Preview** | ![Loom Writer Print Preview](docs/screenshots/print-preview.png) |
| **High-Contrast Appearance** | ![Loom Writer High Contrast](docs/screenshots/theme-high-contrast.png) |
- **[live-W]** exercised by hand in a real Windows 11 window.
- **[live-L]** exercised by hand in a real Linux window (WSLg, Ubuntu).

## What works

### Start, files and recovery
- First launch opens an empty "Untitled" document with the caret ready and a hint outside the document. The Quick Start sample exists only on request ("New from Quick Start sample" in the command palette). New opens a template chooser with five supported templates: Blank, Executive Report, Business Letter, Curriculum Vitae, and Newsletter. The former Blank Black card was removed because page background is not yet stored in Writer documents. [tests] [live-W] [live-L]
- Open also reads RTF, plain text (`.txt`) and Markdown (`.md`) as a new document; the source file is never written back, Save asks for a `.docx` or `.loomdoc`, and an import that would leave something out (pictures, headers, footnotes, comments and the like) lists it first. Each file is limited to 16 MiB. Legacy binary `.doc` is not supported. [tests: `text_import`, `text_open`]
- Native Open, Save and Save As for `.loomdoc`; the title bar follows the saved file name; an unsaved dot shows in the title. Cancelling a dialog changes nothing. [tests] [live-W]
- Closing, New or Open with unsaved changes asks Save / Discard / Cancel (the prompt says "before closing" when it is a close). [tests] [live-W]
- Crash recovery: the unsaved document is written as a draft 600 ms after the first unrecorded keystroke, off the typing path; Save, Open, formatting, undo and close write immediately. At the next launch the recovered draft reads as unsaved and closing asks. An intentional close (clean, saved or Discard) clears the draft; a crash leaves it. The 600 ms timer precedes serialization and writing; it is not a maximum durability delay. Deferred recovery serializes at most one draft at a time and drops an obsolete completion when a newer snapshot supersedes it. Replacement invalidation and retry behavior still need broader failure and race coverage. [tests] [live-W]
- Command line: `loom-writer path/to/file.loomdoc`. [tests]

### Editing
- Unicode text, caret and selection (including across pages), double-click selects a word and triple-click a paragraph, clipboard in both directions (multi-paragraph, accents, CJK), and Cut writes to the clipboard before deleting so a failed write leaves the document unchanged. Ctrl+arrow word movement, Page Up/Down (Shift extends), mouse-wheel scrolling, and the page follows the caret. Pasted tabs become spaces, Tab inserts four spaces. [tests] [live-W]
- Undo and redo for typing, formatting, tables, comments and replace; Ctrl+Z and Ctrl+Y work inside the page and use the document history. [tests] [live-W]
- Character formatting: bold, italic, underline, strikethrough on a selection or a caret. Paragraph styles Body and Heading 1 to 3; Left, Center and Right alignment; bulleted and numbered lists (numbering restarts after an interruption). [tests] [live-W]
- Justify is available in the formatting inspector, toolbar menu and command palette for left-to-right paragraphs. Automatically wrapped lines distribute word gaps across the text column; final lines, explicit breaks and single-word lines keep their natural spacing. The editor's text, caret, selection, pointer hits and PDF use the same gap calculation, and alignment participates in undo/redo and save/reopen. Paragraphs containing RTL text retain an unavailable notice until bidi justification is implemented. [tests] Native Windows checks on 2026-10-26 verified body clicks, Shift+End selection, inspector alignment changes and document-focused undo, plus native 150% dark and 200% high-contrast device scaling with normal text scale. A PDF exported through the native save dialog was rendered and visually checked with Poppler; broader font, platform and interoperability coverage remains open.
- Find and replace (Ctrl+F, Ctrl+H): every match near the view is highlighted and the current one selected, Next/Previous, F3 and Shift+F3 (also with the bar closed), a Match case toggle, Replace and Replace all (one undo step); the status reads "2 of 4", "No matches" or "N replaced". Typing replaces the pre-filled selection in the find field. [tests] [live-W]
- Pages: each page is drawn as its own sheet with a gap between pages. Zoom 50% to 200%. Page setup in the Document inspector: A4 or US Letter, Portrait or Landscape, Normal / Narrow / Wide margins. [tests for layout and page setup in core and DOCX]
- Comments: add on a selection (or on the whole paragraph from a caret), resolve, reopen, delete, jump to the commented text with a highlight on the page, persisted in the file. Anchors move with edits and are restored by undo and redo; deleting the commented text marks the thread "Text removed". A paste over a selection falls back to a text comparison to re-anchor. [tests] [live-W for adding a comment on a selection]
- Table: Insert > Table adds a table block at the caret; cells edit as text, with "+ Row Below" actions, multiple built-in styles (e.g. Dark 1), undo/redo support, and full PDF/DOCX export. [tests] [live-W]
- Structural Table commands follow table context; Undo and Redo availability update after same-table edits. Pointer selection and document replacement clear stale cell ranges, and explicit text selections take priority when copying. [tests] Native Windows checks cover row edit/undo/menu state and one full 3×3 copy/paste/save/reopen workflow; current range-highlighting and cell-hit limitations are described below.
- Charts: a chart pasted from Sheets (Insert > Chart from Clipboard) is an object on the page, kept out of the editable text, shown as a titled card with its type and series count (the page does not draw the bars), exported to Word as a real chart part and to PDF as drawn bars, lines or a pie; the Markdown export reads it as `[Chart: title]`. [tests] The chart data cannot be edited in Writer.
- Outline navigator (View menu): lists headings, a click moves the caret, follows edits. [tests]
- Pictures: Insert > Picture (toolbar Insert menu, Table menu, command palette) chooses a PNG or JPEG and places it as its own block at the caret, scaled down to the text width and never distorted. A picture is one character in the text: select and delete it, undo and redo it, and it is saved inside the document, so the saved file does not depend on the source file. It moves to the next page instead of being cut, is not counted as a word or a paragraph, and reads as `[Image: name]` in Markdown and HTML. [tests] Word `.docx` export writes a real inline picture (original bytes, size in points) and import reads one back; real Microsoft Word 16 opened a generated file with one inline picture of the expected 225 x 112.5 pt, and LibreOffice 26.2 on Linux placed it at 300 x 150 px. PDF export draws the picture. Make Picture Larger (+25%), Make Picture Smaller (-20%) and Reset Picture Size work on the picture at the caret from the command palette, each as one undo step, keeping the aspect ratio; the size is saved. [tests] Windows native picker, insert and undo were checked on 2026-10-18; a recheck of the current full workflow and a live Linux dialog check remain open.

### Export
- PDF: page text, headings, styled runs, run sizes and tables are exported. Tables fill the text column and take the fills, text colours and bold of their style, as the editor does; headings are bold in both. [tests: `the_table_spans_the_text_column_like_the_editor`, `cells_take_the_fill_and_text_colour_of_the_table_style`, `export_pdf_draws_a_larger_run_at_its_own_size`] Rendered side by side with the editor for one document with a heading, a 24 pt word and a table (2026-10-25): the same layout, colours and baseline. Table rules use the editor's light-theme table line, #6E6E73 [tests: `the_cell_rules_are_drawn_in_the_editors_line_colour`]; the editor picks each line's colour from its cell fill, and the PDF uses one colour for all rules. The table style's own cell borders are drawn in both the editor and the PDF, for example Medium 1's navy rule under the header; dashed and dotted styles are drawn solid, and a style border is drawn over the table line on its side [tests: `the_style_draws_the_header_bottom_border`, `the_style_border_reaches_the_table_cell_on_the_page`]. The editor's own table lines still come from the theme and the cell fill. PDF text is laid out with Inter measurements, so wrapping parity with other fonts is unverified.
- Markdown: headings, lists, tables, runs. [tests]
- Word `.docx`: Word heading styles with outline levels, real numbered and bulleted lists, typed tables, page size, orientation and margins, bold/italic/underline/strike runs, alignment, Word comments with resolved state, deterministic output. Run font family and size are written; explicit 12 pt text within a heading now retains its chosen size. Opaque run colours, automatic colour and super/subscript survive the covered export/import cases. Invalid or translucent run colours cause export to fail before a package is produced, because DOCX cannot preserve those colours through this exporter. [tests: `docx::inline_styles_tests`] Attribute tests cover exact names, comment decoys, XML quoting/whitespace, entity values and picture/chart relationship extraction; the importer still assumes standard namespace prefixes. A generated sample was opened in real Microsoft Word through COM on 2026-10-02; a re-check of the current app-produced file in Word is not recorded.
- A comment on deleted text or on a table is left out of the Word file and the status names how many were skipped. An empty document cannot be exported. [tests]

### Keyboard and accessibility
- Menus, toolbar menus, dialogs (Save Changes, template chooser, command palette, find bar) and a type/format/find/save workflow are operable from the keyboard, with focus trapped in dialogs and returned to the page on close; 13 keyboard-flow tests send real key events and read the accessibility tree. The page takes focus at launch, so typing works with no click. [tests]
- Alt+letter opens a menu even from the page, the find field or the comment box, without typing the letter; confirmed in a native Windows window and in WSLg. [live-W] [live-L]
- Accessibility tree: every interactive element has a name (test); the live Windows UI Automation dump showed 0 unnamed interactive controls. This is tree verification only; spoken screen-reader output has not been verified.

### Appearance and performance
- Appearance: View > Appearance: System, Light, Dark and High Contrast (also in the toolbar View menu and the command palette) switches the whole window live, including dialogs and popups, and is remembered per user in `settings.toml` under the platform config directory (`LOOM_CONFIG_DIR` overrides it). System follows the operating system's light/dark preference and falls back to light. `--theme system|light|dark|high-contrast` overrides the saved choice for that run without changing it. In High Contrast, table cells use the theme's paper fill and paper-ink border. [tests]
- Text scale 1.0 to 2.0 (`--text-scale`), real device scale factor 1.0 to 4.0 (`--scale-factor`) and mirrored right-to-left chrome (`--rtl`); tests render every reachable surface at text scale 1.0/1.5/2.0 and scale factors 1.25/1.5/2.0 and check controls stay inside the window. [tests] Renders at 1024x720, 1280x800, 1440x900 and 1920x1200 in all three themes were inspected without clipping (renderer evidence, not human sign-off). A `--rtl` render at 1280x800 and a `--scale-factor 1.5` render were viewed on Windows. [live-W]
- Measured on an Intel i5-12400F, test profile at opt-level 3 with the software renderer (not `--release`, not a GPU frame), 2026-10-07: keystroke p95 0.84 / 4.4 / 14.8 ms and scroll callback p95 0.54 / 0.60 / 1.9 ms at 20 / 100 / 400 pages; find update 0.5 / 2.1 / 8.3 ms. Budgets are 16.7 ms per keystroke or scroll. Open of a document (parse plus apply) took 32 ms at 20 pages, 331 ms at 100 pages and 1,291 ms at 400 pages, inside the 2 s budget (2026-10-07), and save and PDF export took under 90 ms at 400 pages (measured 2026-10-04). A 300-paragraph paste stayed responsive in a Windows release build. [live-W]

## Keyboard shortcuts

| Keys | Action |
|---|---|
| Alt+F / Alt+E / Alt+V / Alt+O, or F10 | Open the File / Edit / View / Format menu (Format takes O because File took F); F10 opens the first; arrows walk, Enter runs, Escape closes |
| Ctrl+K | Command palette |
| Ctrl+N / Ctrl+O | New / Open |
| Ctrl+S / Ctrl+Shift+S | Save / Save As |
| Ctrl+E | Export PDF |
| Ctrl+B / Ctrl+I / Ctrl+U | Bold / Italic / Underline |
| Ctrl+Z / Ctrl+Shift+Z | Undo / Redo (Ctrl+Y also redoes while the page has focus) |
| Ctrl+F / Ctrl+H | Find / Find and replace |
| F3 / Shift+F3 | Next / previous match (also with the bar closed) |
| Enter / Shift+Enter / Escape (find bar) | Next / previous / close and return to the page |
| Page Up / Page Down (Shift extends) | Move the caret one screen |
| Tab | Insert four spaces |
| F6 | From anywhere: focus the page. From the page: the inspector tab strip (the toolbar if no inspector is shown) |
| Shift+F6 | From the page: the first toolbar item |
| Ctrl+C / Ctrl+V | Copy / paste (checked live; select all and cut are the page text box's own and have no recorded check) |

## Known limitations

- Tables are stored as typed cells, not Markdown; Markdown is read only to migrate older documents. Tab and the arrow keys move between cells, and Enter or Shift+Enter inside a cell adds a line break (a soft break) to that cell; the cell's line is drawn on a new line, the caret and a click follow it, and every row of the table grows to the height of its tallest cell. Ctrl+Enter (a page break) is still refused in a cell. The PDF and the Word export draw the break as two lines, and Markdown and HTML write it as `<br>` [tests: `shift_enter_inside_a_table_cell_adds_a_soft_break_to_that_cell`, `enter_inside_a_table_cell_starts_a_new_line_in_that_cell_like_shift_enter`, `a_table_row_grows_for_a_cell_with_a_line_break`, `a_caret_after_a_cell_line_break_sits_on_the_second_line`, `a_press_on_the_second_line_of_a_cell_places_the_caret_on_that_line`, `a_soft_break_inside_a_table_cell_starts_a_new_line_in_the_pdf`, `a_soft_break_inside_a_table_cell_is_a_line_break_in_the_docx`, `a_cell_line_break_is_written_as_br_in_markdown_and_html`]; the break is not yet verified in a live window. A table pasted from Sheets keeps its bold text, cell alignment and column widths. [tests: `a_styled_sheets_table_pasted_into_writer_keeps_bold_alignment_and_widths`, which uses the in-process clipboard, not a live operating-system clipboard] The Word export converts them to real tables.
- Earlier native Windows QA reported that clicking C3 selected C2; the later ledger records that it did not reproduce at 1024x720 and 1080x850, and a fresh 1280x850 Windows light-theme check on 2026-10-26 correctly selected C3 from its centre, with the inspector open. Keyboard cell-range highlighting is covered by real window-key dispatch and renderer pixel comparisons across two sizes, three themes and two capture scales; a fresh Windows 1024x900 light-theme check on 2026-10-26 showed A1:B2 visibly highlighted after Shift+Right/Down, with C2 outside the range. Wider native theme/viewport coverage remains open. The compact inspector can mask the table's right border.
- Typing in a table cell undoes one word at a time, as it does in a paragraph; a caret move between keystrokes no longer splits a word into separate steps [tests: `typing_in_a_table_cell_undoes_one_word_at_a_time`]. An underline read from a Word file is drawn as a rule on the page [tests: `an_underline_read_from_a_docx_reaches_the_page_as_a_rule`]. Two buttons on screen no longer share a name: the toolbar's View and Format are announced as "View options" and "Format inspector" [tests: `no_two_buttons_on_screen_share_an_accessible_name`]. Left and Right move between toolbar items in reading order, and in right-to-left text the direction flips; Left from the More button goes back to Document [tests: `arrow_keys_move_between_toolbar_items_in_reading_order`, `arrow_keys_follow_the_visual_direction_in_right_to_left_text`, `left_from_the_more_button_returns_to_document`]. Other open QA findings include Ctrl+Home positioning (a guard test for Ctrl+End and Ctrl+Home passes; the case the owner saw is not yet known), caret/placeholder overlap, and long-document page rendering (the software renderer cannot draw past about 30 pages; the table and typing keystroke budgets pass in the `writer_frame_bench` runs on this tree). The app-local font picker still needs foundation review.
- Pictures cannot be moved or wrapped by text on the page (they sit on their own line; Center and Right alignment apply). Corner handles resize a selected picture and Escape cancels a drag; Alt+Shift+Right and Alt+Shift+Left grow and shrink it. Picture Description... (Table menu and command palette) edits its alternative text in a dialog that changes nothing until Save. [tests: 30 picture tests pass on the current tree, including drag, keyboard resize and alt-text cases] Only PNG and JPEG are read; a `.docx` picture that is floating or in an older format is not imported (floating ones are placed inline). A picture on the clipboard is pasted when the clipboard holds only that picture (tests: `picture_paste_tests`). Dragging a picture in from another application was not checked. Headers or footers, footnotes, spell check, track changes and columns are not there.
- Open reads `.loomdoc` and `.docx`. A document opened from Word saves as a new Loom file (the Word file is never overwritten); there is no Markdown import.
- Justification for paragraphs containing right-to-left text is not implemented; those paragraphs keep their existing bidi geometry and display an unavailable notice. Left-to-right justification is implemented as described above. Native typography and performance acceptance remain open.
- Page text is left-to-right only: there is no right-to-left shaping, caret movement or bidirectional selection. `--rtl` mirrors the window chrome.
- Font family picker in the inspector: searchable list of installed and bundled families with recents, a "Not installed" marker for document fonts missing on this machine, and "Mixed" for multi-font selections; the page draws and measures each run in its family. [tests; native Windows selection-state check on 2026-10-26 verified Georgia to Garamond, strikethrough to plain text and Mixed family; choosing a font from the picker itself remains unverified live] Font size, indent/outdent and line spacing controls exist. A run's size is drawn and measured in the editor and the PDF, and a line takes the height of its largest run; a size chosen with the toolbar is kept even when it equals the default 12 pt, and an unchosen run inherits its block's size. Colours and super/subscript are not drawn yet. A heading is bold throughout: a run inside a heading can add emphasis but cannot make its text regular, in the editor or the PDF. The indent and line-spacing controls have no dedicated regression test and were not exercised in the recorded live checks.
- PDF embeds the bundled Inter faces (regular, bold, italic, bold-italic). Non-Inter run families are substituted and named in the status line; that notice does not detect missing CJK glyphs. No CJK fallback is installed, so uncovered characters can become missing-glyph boxes. PDF uses kerned Inter measurements; full wrapping parity with other editor fonts is unverified.
- A comment added with only a caret anchors to the whole paragraph, table, picture or chart the caret is in, and the status line names which one. Select text first to anchor a comment to a phrase. A selection that runs into a later paragraph is anchored only in its first paragraph, and the status says the rest is not covered; a comment thread holds one block. [tests: `a_comment_with_a_bare_caret_says_it_covers_the_whole_paragraph`, `a_comment_on_selected_text_says_it_is_anchored_to_that_text`, `a_selection_across_paragraphs_says_only_its_first_paragraph_is_commented`, `a_comment_with_the_caret_in_a_table_names_the_table`] A paste over a selection re-anchors comments by text comparison.
- Performance: the editor text box holds the whole text, so the software renderer cannot draw documents past about 30 pages (a test-harness limit; a live Windows release-build window holding a 300-paragraph document stayed responsive). Two document clones per keystroke remain. Native GPU frame time, Linux and macOS numbers are not measured.
- Recovery starts after a 600 ms batching timer; serialization, writing, failure and completion ordering also affect durability. A maximum crash-loss interval is not verified.
- Accessibility is tree-verified only; spoken screen-reader output, the compact inspector drawer, Wayland and a native (non-WSLg) Linux desktop remain unverified. Native backend device scaling was checked at 150% and 200% on Windows with text scale 1.0; changing actual monitor DPI and moving between monitors with different scale settings remain unverified. Linux was driven interactively for launch, typing, Alt+F, Escape and F6, and the palette New Document flow on an earlier nightly.
- Builds are unsigned (Windows SmartScreen warns on first run).

## Install and run

Download the portable archive from the GitHub `nightly` release (`https://github.com/palaashatri/rust-loom/releases/tag/nightly`): `loom-nightly-<commit>-windows-x86_64.zip` or `loom-nightly-<commit>-linux-x86_64.tar.gz`. It holds all Loom apps; run `loom-writer.exe` (Windows) or `./loom-writer` (Linux). Nothing needs installing.

- Windows: unsigned, so choose "More info" then "Run anyway" on the SmartScreen warning.
- Linux: needs a desktop session (X11 or Wayland), OpenGL and fontconfig; the Open, Save and export dialogs need `zenity` or an xdg-desktop-portal. `chmod +x loom-*` if the execute bit was lost.

## Development

```sh
cd loom-writer
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo run -p loom-writer-app
# headless render (light, dark, high-contrast; text and device scale; RTL)
cargo run -p loom-writer-app -- --screenshot out.png --size 1280x800 --theme light
cargo run -p loom-writer-app -- --screenshot out.png --scale-factor 2 --rtl
```

Run cargo from inside `loom-writer` so its `.cargo/config.toml` applies (Windows needs a larger main-thread stack for the Slint build). Performance measurements require an optimized test profile, such as the opt-level 3 profile used by the recorded benchmarks; unoptimized test timings are not performance acceptance. Follow the repository's debug-only routine build and storage rules. `docs/` holds dated screenshots that are evidence for the states named in the ledger, not a current acceptance record.
