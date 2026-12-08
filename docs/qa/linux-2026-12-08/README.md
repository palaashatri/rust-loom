# Linux hostile review — 2026-12-08

Scope: all eight applications (Sheets, Writer, Present, Photo, Motion, Video, Studio, Encode), at `main` `43b1cdc` on branch `claude/compassionate-feynman-887rkg`. The owner asked for a hostile review with functional and UI verification and stress inputs. Findings are filed as GitHub issues; this record keeps the method, the exact reproductions and the evidence. No product code, acceptance status, baseline or workflow gate changed. The table of findings is the issue list below. It is not a readiness ledger, and [current.md](../../workflow/current.md) still owns status.

## Environment and method

- Ubuntu 24.04 container (x86_64, 4 vCPU, 15 GiB RAM, no swap), Rust 1.97.0, debug builds of every app workspace (`cargo build --workspace --all-targets`). Studio needed `libasound2-dev`, and every GUI needed `libxkbcommon-x11-0`, before it would build or start. These are environment packages, not product defects.
- GUI: `Xvfb :99` at 1600×1000×24 with no window manager. Input came from `xdotool` and screenshots from ImageMagick `import`. Without a window manager, X keyboard focus must be set with `xdotool windowfocus` before typing; keystrokes lost before that were harness artifacts and are not reported. Window-close requests were sent as `WM_DELETE_WINDOW` (python-xlib).
- Formula engine: a scratch (uncommitted) `examples/hostile.rs` harness against `loom-sheets-core`, one formula per process under a 2–4 GB `RLIMIT_AS` cap, with wall time and peak RSS recorded.
- Interop: an "ordinary documents" corpus, produced by [`gen_corpus.py`](gen_corpus.py) (python-docx 1.2.0, openpyxl 3.1.5, xlsxwriter 3.2.9, python-pptx 1.0.2, Pillow), plus LibreOffice 24.2 headless round trips (`soffice --convert-to docx/odt/pptx/xlsx`). DOCX and PPTX went through `loom-writer-cli import-docx` and `loom-present-cli import-pptx`; XLSX through `loom_sheets_core::import_xlsx_sheets`, then export and re-import.
- Regression baseline on this host: the existing core/CLI suites pass (see Gate results). Every defect below passes those suites.

## Reproductions

### Sheets formula engine (harness, release build)

| Input | Result |
|---|---|
| `=SUM(B1:ZZ100000)` on an empty sheet | abort: `memory allocation of 5368709120 bytes failed` after 16.6 s, 2.6 GB RSS |
| `=SUM(B1:XFD1048576)` | abort after 114 s at about 6.9 GB RSS (12 GB cap) |
| `=SUM(B1:B1048576)` | 0.19 s and 53 MB for one formula |
| `=((((…1…))))` with 10,000 parentheses | `fatal runtime error: stack overflow` (8 MiB main-thread stack) |
| 100,000 unary minus signs; 20,000 nested `IF(1,` | stack overflow |
| 100,000-cell dependency chain | 0.23 s, correct (iterative evaluator) |
| `=SUM(A:A)`, `=SUM(1:1)`, `=SUMPRODUCT({1,2},{3,4})`, `=SUM(1,,2)` | `#PARSE!` |
| `SUBTOTAL ROW COLUMN OFFSET INDIRECT FACT GCD LCM COMBIN SUMSQ EVEN ODD ISODD ISEVEN T TYPE FIXED DOLLAR NUMBERVALUE ADDRESS FORMULATEXT ISFORMULA` | `#NAME?` |
| `=NOW()-NOW()` | `-7.27595761418343E-12` (NOW is not snapshotted per recalculation) |
| CSV/typed `Nan`, `inf`, `Infinity`, `1e400` | `Number(NaN)` / `Number(inf)`; CSV export writes `NaN`/`inf` |
| XLSX shared-string `Nan`, `inf`, `Infinity` | imported as numbers; export then re-import gives `#NUM!` (3 of 3 cells changed) |

Roughly 80 other edge formulas (error propagation, `ROUND` halves, `MOD` of negatives, the 1900 leap-year serial, `0^0`, unterminated strings, bad error literals) matched Excel or failed safely.

### Sheets GUI

- Typing `Nan`, then `Infinity`, displays `NaN`/`inf` right-aligned. `12%`, `$5`, `2026-01-02` and `1/2` stay left-aligned text ([screenshot](sheets-text-read-as-numbers.png)).
- `=SUM(B1:XFD1048576)` typed into A12: the UI stays responsive ("Calculating…"), RSS climbs to about 3 GB, and after about 4 minutes the process aborts (`memory allocation of 4831838224 bytes failed`). Relaunch shows "Restored unsaved changes" with every formula as raw text ([screenshot](sheets-recovery-raw-formulas.png)), then aborts again about 180 s later. This repeats on every launch until `~/.local/state/loom/org.loom.sheets.sheets-recovery-v1` is deleted.
- Opening `wholecol.xlsx` (LibreOffice-saved, with cached values) shows the loss dialog ([screenshot](sheets-xlsx-loss-dialog.png)), then `#PARSE!`/`#NAME?` in every affected cell ([screenshot](sheets-xlsx-parse-errors.png)). The status message is truncated at "Use Sa…".
- The CLI cannot read the app's native `.loomtable` (it treats it as CSV: `stream did not contain valid UTF-8`). It writes `.loomsheet`, which the app imports as a legacy file. `create <file> <name>` writes demo budget data.

### Writer DOCX import (CLI and GUI)

| Ordinary document | Result |
|---|---|
| python-docx header "Company Confidential" (`<w:pStyle w:val="Header"/>`) | `error: header/footer contains unsupported WordprocessingML` |
| `w:evenAndOddHeaders` | `error: even-page headers and footers are not supported` |
| 400 hyperlinks (`document.xml.rels` > 32 KiB) | `error: document relationships exceed the 32768-byte import limit` |
| portrait section followed by a landscape section | `error: DOCX sections with different page geometry are not supported` |
| LibreOffice-saved DOCX with a 3×3 table (`basic`, `merged_table`) | `error: paragraph spacing and indents in DOCX table cells are not supported` |
| Loom's own export with a table, saved once by LibreOffice | same error: the document cannot be reopened in Loom |
| merged cells (`gridSpan` / `vMerge`) | imports silently as separate empty cells, though Writer's own export writes merges |
| any LibreOffice-saved DOCX | spurious "Complex-script (Arabic/Hebrew) run formatting" warning on English-only text |
| basic, image, styles, unicode, long (2,000 paragraphs), 10 hyperlinks | import correctly; Markdown/PDF output checked |

`loom-writer path/to/file.docx` (the Linux `.desktop` entry runs `Exec=loom-writer %F`) and `--open` both exit with status 1 and no window when the DOCX is rejected or corrupt. Sheets stays open in the same situation. The caret blinks and sits at the insertion point on Linux at this commit ([screenshot](writer-caret.png)).

### Present PPTX import (CLI and GUI)

- Placeholders without their own `<a:off>` get `placeholder_box()` defaults. In a 4:3 deck those defaults are then multiplied by the EMU-to-4:3 scale. Result: the python-pptx title is imported at x=80, w=1173 on a 1000-unit-wide slide (PowerPoint: x=50, w=900), and titles render off-centre ([screenshot](present-pptx-placeholders.png)). A 16:9 deck gets the 880-unit 4:3 default box.
- Speaker notes ("Speaker notes here") import as `speaker_notes: ""`. A level-1 bullet loses its level, and bullets render with no bullet glyphs, vertically centred. No warning mentions either loss.
- A native column chart produces "Embedded OLE objects are not supported", because the chart's embedded workbook is mistaken for OLE. The chart itself imports correctly.
- After an import the status bar reads "Saved" although no `.loomdeck` exists. `Ctrl+S` correctly asks for a new location and does not overwrite the `.pptx` (md5 unchanged).
- Linux selection chrome on an imported text box: frame on the object, 8 handles, stem-connected rotation knob ([screenshot](present-selection-linux.png)). Issue #94 did not reproduce in this case.
- There is no File → Quit item, and `Ctrl+Q` does nothing on Linux. A window close with an edit pending shows the Save/Discard/Cancel guard as expected.
- Without `xdg-desktop-portal`, `Ctrl+S` shows no dialog and reports "Save cancelled" ([screenshot](present-save-cancelled.png)). `loom-desktop` uses `rfd` 0.17 with default features.

### Creative applications (live screenshots)

[Photo](photo-compare.png) · [Motion](motion-no-menu.png) · [Video](video-timeline-zoom.png) · [Studio](studio-arrangement.png) · [Encode](encode-window.png). Photo: `--open image.png` exits with "truncated archive" (only `.loomphoto` is accepted at launch), and `create … -5 10` silently makes a 1920×10 canvas. The CLI pixel-count limits held (100,000×100,000 rejected). The remaining UI findings are in the creative-apps issue.

## Gate results

Recorded only as observed. Debug build of every workspace: Sheets, Writer, Present, Photo, Motion, Video and Encode built; Studio built after installing `libasound2-dev`. Core/CLI test suites on this host (`cargo test` on the core and CLI packages): Sheets 567 passed (2 ignored), Writer 623 passed (3 ignored), Present 157 passed (2 ignored), 0 failed. The repository audits passed. The full app suites, Clippy and the frame benchmarks were not run in this pass.

## Issues filed

| Issue | App | Finding |
|---|---|---|
| [#97](https://github.com/palaashatri/rust-loom/issues/97) | Sheets | Large-range formula exhausts memory and aborts; crash recovery replays it every launch |
| [#98](https://github.com/palaashatri/rust-loom/issues/98) | Sheets | `Nan`/`inf`/`Infinity` text become IEEE numbers; XLSX round trip gives `#NUM!` |
| [#99](https://github.com/palaashatri/rust-loom/issues/99) | Sheets | Deeply nested formulas overflow the stack (no parser nesting limit) |
| [#100](https://github.com/palaashatri/rust-loom/issues/100) | Sheets | Whole-column ranges, array constants, empty arguments and common functions unsupported; `NOW()` not snapshotted |
| [#101](https://github.com/palaashatri/rust-loom/issues/101) | Sheets | Typed percentages, currency, dates and fractions stay text |
| [#102](https://github.com/palaashatri/rust-loom/issues/102) | Sheets CLI | Cannot read `.loomtable`; writes legacy `.loomsheet`; `create` writes demo data |
| [#103](https://github.com/palaashatri/rust-loom/issues/103) | Writer | Ordinary Word/LibreOffice DOCX files are rejected |
| [#104](https://github.com/palaashatri/rust-loom/issues/104) | Writer | Merged table cells silently split on import |
| [#105](https://github.com/palaashatri/rust-loom/issues/105) | Writer | False complex-script warning on every LibreOffice-saved DOCX |
| [#106](https://github.com/palaashatri/rust-loom/issues/106) | Writer, Photo | Exit with no window when the launch file cannot be opened |
| [#107](https://github.com/palaashatri/rust-loom/issues/107) | Present | PPTX placeholder geometry wrong (layouts not read; 4:3 double scaling) |
| [#108](https://github.com/palaashatri/rust-loom/issues/108) | Present | Speaker notes and bullet levels dropped silently; false OLE warning for charts |
| [#109](https://github.com/palaashatri/rust-loom/issues/109) | Present | "Saved" after import; no Quit on Linux |
| [#110](https://github.com/palaashatri/rust-loom/issues/110) | Linux | Open/Save silently do nothing without xdg-desktop-portal |
| [#111](https://github.com/palaashatri/rust-loom/issues/111) | Office apps | Menu, inspector and status-bar polish |
| [#112](https://github.com/palaashatri/rust-loom/issues/112) | Creative apps | Live UI findings in Photo, Motion, Video, Studio, Encode |

Observations on existing issues, not filed as new issues: the [#93](https://github.com/palaashatri/rust-loom/issues/93) caret repro is fixed on Linux at this commit, and [#94](https://github.com/palaashatri/rust-loom/issues/94) did not reproduce for an imported Present text box on Linux.
