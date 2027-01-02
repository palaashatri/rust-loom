# Loom Sheets

Loom Sheets is a local-first spreadsheet application. It edits multi-sheet workbooks with formulas and charts on your own computer. Nothing is uploaded and no account is needed. Native workbooks are open `.loomtable` packages; it also imports and exports CSV and XLSX.

**Platforms verified:** macOS (`aarch64-apple-darwin`, verified 2026-11-24); Linux (`aarch64-unknown-linux-gnu` X11/Xvfb) and Windows (`x86_64-pc-windows-msvc` running live on Windows 11 ARM64) reflect earlier baseline verifications per [docs/workflow/current.md](../docs/workflow/current.md).

**Status: `ACCEPTANCE_BLOCKED` (within `office-v1`; suite gate stays `ACCEPTANCE_BLOCKED` pending Gate 2 human visual sign-off).** The live gate and application quality table live in [docs/workflow/current.md](../docs/workflow/current.md), and the 2026-11-24 verification ledger lives in [docs/audits/uiux-2026-10-27.md](../docs/audits/uiux-2026-10-27.md#pr-28-audit-remediation--macos-visualfunctional-parity-audit--2026-11-24). This README lists what has evidence behind it and its disclosed boundaries.

Evidence tags used below:

- **[tests]** covered by an automated test that passes. On 2026-11-24, `cargo test --manifest-path loom-sheets/Cargo.toml --workspace --locked` passed across 21 suites (`1,214 passed; 0 failed; 2 ignored`) and `loom-core` passed across 38 suites (`500 passed; 0 failed; 1 ignored`).

## Visual feature tour

| Feature | Preview |
|---|---|
| **Start Hub & Recents** | ![Loom Sheets Start Hub](docs/screenshots/start-hub.png) |
| **Template Chooser** (11 templates across 5 categories) | ![Loom Sheets Template Chooser](docs/screenshots/template-chooser.png) |
| **Interactive Welcome Guide** | ![Loom Sheets Welcome Guide](docs/screenshots/welcome-guide.png) |
| **Multi-Sheet Grid, Formulas & Status Summary** | ![Loom Sheets Grid and Formulas](docs/screenshots/grid-formulas.png) |
| **Cell Formatting & Inspector** (48-color palette, borders, currency/decimals) | ![Loom Sheets Cell Formatting](docs/screenshots/cell-formatting.png) |
| **Charts & Worksheet Objects** | ![Loom Sheets Charts and Objects](docs/screenshots/charts-and-objects.png) |
| **Organize & Table Inspector** | ![Loom Sheets Tables and Organize](docs/screenshots/tables-and-organize.png) |
| **Conditional Formatting** | ![Loom Sheets Conditional Formatting](docs/screenshots/conditional-formatting.png) |
| **Pivot Summary Builder** | ![Loom Sheets Pivot Builder](docs/screenshots/pivot-builder.png) |
| **Find & Replace / Data Tools** | ![Loom Sheets Data Tools](docs/screenshots/data-tools.png) |
| **Command Palette (`Cmd+K`)** | ![Loom Sheets Command Palette](docs/screenshots/command-palette.png) |
| **Print Preview & Page Setup** | ![Loom Sheets Print Preview](docs/screenshots/print-preview.png) |
| **High-Contrast Appearance** | ![Loom Sheets High Contrast](docs/screenshots/theme-high-contrast.png) |
- **[live-W]** exercised by hand in a real Windows 11 window.
- **[live-L]** exercised by hand in a real Linux window (WSLg, Ubuntu). Linux checks are older builds unless stated.

## What works

### Files
- Native `.loomtable` Open, Save, Save As; all tabs, styles, alignment, freeze panes, charts, shapes and embedded images are stored in the package. Legacy single-sheet files still open. [tests] [live-W]
- Open also takes `.csv`, `.tsv`, `.xlsx`, `.xlsm` and Excel 97 `.xls` (imports become unsaved; Save then asks for a native name). An `.xls` import lists what it cannot carry over before replacing anything. Command line: `loom-sheets path/to/file`. [tests]
- CSV import and export, formulas preserved, delimiter detection on import. [tests]
- XLSX export: sheet names, formulas, cached values, cell styles, column widths, freeze panes, arrays, one chart per sheet, shapes and embedded images. A set of exported workbooks opened in real Microsoft Excel 16 with cells, styles, widths, freeze panes, arrays, one chart and one shape matching. [tests] [live-W] A LibreOffice Calc 24.2.7.2 round trip (XLSX to ODS to XLSX to Loom) recovered four sheets, formulas, a styled cell, a chart and a shape label (Linux, 2026-09). [live-L]
- XLSX import: sheets, formulas, cached values, cell styles, charts, shapes and images, read by a streaming reader checked against Excel-authored fixtures in `crates/loom-sheets-core/tests/fixtures/`. [tests]
- Before an XLSX import replaces the open workbook, a warning names what Loom knows it will lose or approximate: defined names, links to other workbooks, conditional formatting, data validation, merged cells (imported as separate cells), hidden sheets/rows/columns (imported visible), multi-cell array formulas (only the first cell keeps the formula), time/fraction/non-dollar currency number formats, font families, theme-defined text colours, exact fills and border styles, partial-text formatting, comments and hyperlinks, Excel tables and filters, text that looks like a number or formula, formulas Loom calculates differently, the 1904 date system, PivotTables (cached cells only), unsupported or extra chart types, plots and series, additional charts on a sheet, absolute-anchored objects and missing drawing parts. Cancel leaves the workbook and recovery data untouched. This covers the file picker and the `--open` start-up path. [tests] The list is the known set, not a promise of full Excel round-tripping.
- Templates: eleven seeded templates in five categories (Basic, Personal Finance, Personal, Business, Education) with a real Recents list; each creates the workbook it shows. [tests] [live-W]
- Closing with unsaved changes asks Save and close / Discard / Cancel; Discard clears recovery so the next start shows no draft. [tests] [live-W]

### Grid, selection and editing
- Growing sheet (up to 1,048,576 rows by 16,384 columns), pinned headers, text overflowing into empty neighbours, numbers shrunk (fewer decimals, scientific, `####`) rather than cut off. [tests] [live-W]
- Mouse: click, drag a range, Shift-click, click a column or row header, the select-all corner, drag a header edge to resize (one undo step), double-click an edge to autofit, double-click a cell to edit, name box (`D50`, `B2:C3`), wheel scrolling, auto-scroll when dragging past the edge. [tests] Native Windows checks cover basic selection/editing; autofit and drag auto-scroll need their own native checks.
- Keyboard: arrows, Shift+arrows, Tab / Shift+Tab, Enter, Page Up/Down, Home, Ctrl+Home/End, Ctrl+Arrow data-edge jumps (with Shift to extend), Ctrl+A. Typing starts an edit. After a run of Tab-then-Enter the cursor returns to the column where the run began. [tests] Ctrl+Arrow has an earlier live Windows check and current workspace tests; the complete keyboard matrix remains open.
- Formula bar with an in-cell mirror; Enter commits and moves down, Tab commits and moves right, Escape cancels. Quick SUM/AVG/COUNT formulas and the status-bar SUM/AVG/COUNT for a selection. [tests] [live-W]
- Copy, cut and paste through the real system clipboard (tab-separated text, plus an HTML table and Loom's own table format). A paste inside Sheets, or from a Writer/Present/web table, brings the cell formats (bold, italic, underline, text colour, fill, alignment, wrap) with the values as one undo step; plain text from another program leaves the target's formatting alone. [tests] Formulas keep their references shifted when pasted inside Sheets; text from other programs pastes as cells; one copied cell fills a selection. Fill down. [tests] [live-W]
- Undo and redo for every edit, including formatting, sorting, row/column changes, sheet operations, objects and gestures. [tests] [live-W]
- Sort ascending/descending, add/delete rows and columns, freeze header row, unfreeze panes. Sort carries a formula with its row when the formula refers only to its own row (a Total column of `=B2*C2`); it stops above the first row whose formula refers to other rows (a total or running sum) and says so. [tests] [live-W for the earlier stop-above-formulas rule]
- Sheet tabs under the toolbar: add, switch, rename (references in formulas follow the new name), delete. [tests]
- Zoom 50% to 300%. [tests]

### Formulas
- Functions include math, statistics (including `SUMIFS`, `COUNTIFS`, `AVERAGEIFS`, `RANK.EQ`, `STDEV.S`), text, logic (`IF`, `IFERROR`, `IFS`, `SWITCH`, `XOR`, `IFNA`, `IS*`), lookup (`VLOOKUP`, `HLOOKUP`, `INDEX`, `MATCH`, `XLOOKUP`), dates, finance (`PMT`, `FV`, `PV`, `NPV`, `NPER`, `RATE`, `IRR`) and dynamic arrays (`FILTER`, `SORT`, `UNIQUE`, `SEQUENCE`, `TRANSPOSE`). Operators `+ - * / ^ & %` and comparisons use Excel precedence; cross-sheet and absolute references work. A formula that is only a range (`=A1:A3`) spills as in Excel 365, shows `#SPILL!` rather than overwrite anything, and on XLSX import an ordinary single-row or single-column range keeps Excel's implicit-intersection meaning. Over 250,000 cells, a range on the same sheet written this way is `#NUM!`, and one on another sheet spills only as far as its used cells. Known circular references return `#REF!` and identify the formula cell in the status bar. Formula-engine parity, including conditional/circular dependency edge cases, remains open. [tests] [live-W]
- A differential test compares 2,072 formulas against results produced by real Microsoft Excel 16 (`tests/fixtures/excel_corpus.json`). There are zero unexplained mismatches and 38 allow-listed differences, listed in `tests/excel_differential.rs` (locale-dependent text parsing, fraction formats, omitted arguments, whole-column references such as `A:C`, the space intersection operator, a few rare lookup modes). [tests]

### Formatting, charts and objects
- Bold, italic, underline, left/centre/right alignment, font size, text colour (seven colours or Automatic, from the Format inspector), wrap text (a switch in the Format inspector; turning it on grows the rows the wrapped text needs unless you sized the row by hand, as one undo step), borders, fill colour (cycle), number formats General / Number / Currency / Percent with a decimals stepper, row height and column width. Text colour and wrap are saved in the workbook, exported to and imported from XLSX, and a copied range carries its text colour into Writer and Present tables. [tests] [live-W] Inspector tabs: Organize (table name, row/column counts) and Format (cell). [tests]
- Charts tied to a cell range: Line, Bar and Pie, redrawn after edits and Undo, with the range, series and unit shown. Chart data can be read point by point from the keyboard. [tests] [live-W]
- Anchored shapes (seven fills with readable labels in all themes) and images; objects can be moved and resized with the pointer or the keyboard. Image bytes are stored inside the workbook, so a workbook still opens with its pictures after the source file is deleted. [tests]
- Formula-backed pivot summaries (Sum, Count, Average, Min, Max) from the Table menu / palette. [tests]

### Recovery and responsiveness
- Formula calculation, Open, Save and CSV/XLSX export run on background workers; each commit shows "Calculating..." and results are applied only if they are still the newest for that tab. [tests]
- Crash recovery: a journal of cell edits after a complete checkpoint, replayed at the next start. Checkpoints are written at 16 MiB of journal, 2,000 records or five minutes. If recovery cannot keep up, cell edits pause (title and status say “recovery paused”) and commands that mutate the current workbook are refused. New/Open still use their unsaved-work replacement decision. Save, Save As, export and close remain available; Save refuses a pending formula-bar draft while recovery is paused. Retry Recovery (command palette) retries with a complete checkpoint. A second instance on the same recovery store is told so. Fault-injection tests (failed append, checkpoint, pointer replace, journal rewrite) each followed by a restart return the last acknowledged workbook. [tests]
- Measured on an Intel i5-12400F, test profile at opt-level 3 (not `--release`, not a GPU frame): journal append p95 4.4 / 7.5 / 7.5 ms for the 1st, 10th and 100th unsaved edit in a 100-cell workbook; for one million unique cells, evaluation 214 ms, first recovery package 470 ms, one edit to the journal 2.7 ms, scroll projection p95 0.07 ms. Row-segmented COW sort on 10,000 rows executes in 0.83 ms (< 16.7 ms frame budget), and Select-All bounds accessibility node exposure to the visible viewport. Scroll callback p95 1.9 ms and a full software-renderer frame p95 21.7 ms at 300,000 cells (Windows). [tests] [live-W]

### Keyboard and accessibility
- Every menu, toolbar item, dialog (Save Changes, XLSX warning, template chooser, command palette) and the cell/formula/save workflow is operable from the keyboard with focus trapped in dialogs and restored on close; 13 keyboard-flow tests send real key events and read the accessibility tree. [tests]
- Accessibility tree: every interactive control has a name; the live Windows UI Automation dump showed 0 unnamed interactive controls. This is tree verification only; spoken screen-reader output has not been verified. [tests] [live-W]
- Native-window Alt+menu delivery is tested via the keyboard event path and regression journeys; system-menu `Alt+Space` resize recovery is verified natively on Windows 11 (2026-11-14).

### Appearance
- Appearance: View > Appearance: System, Light, Dark and High Contrast (also in the toolbar View menu and the command palette) switches the whole window live, including dialogs and popups, and is remembered per user in `settings.toml` under the platform config directory (`LOOM_CONFIG_DIR` overrides it). System follows the operating system's light/dark preference and falls back to light. `--theme system|light|dark|high-contrast` overrides the saved choice for that run without changing it. Document artwork (page, cells, slides) is not recoloured. [tests]
- Text scale 1.0 to 2.0 (`--text-scale`) and a real device scale factor 1.0 to 4.0 (`--scale-factor`); tests render every reachable surface at text scale 1.0/1.5/2.0 and scale factors 1.25/1.5/2.0 and check controls stay inside the window. Right-to-left (`--rtl`) mirrors the window chrome. [tests]
- Renders at 1024x720, 1280x800, 1440x900 and 1920x1200 in all three themes were inspected without clipping (renderer evidence, not human sign-off).

## Keyboard shortcuts

On macOS, `Cmd` replaces `Ctrl` (`Alt` corresponds to `Option`). Menus and the command palette display the active platform modifier labels.

| Keys | Action |
|---|---|
| Alt+F / Alt+E / Alt+V / Alt+T / Alt+H, or F10 | Open the File / Edit / View / Table / Help menu (F10 opens the first); arrows walk, Enter runs, Escape closes |
| Ctrl+Shift+/ / Cmd+Shift+/ | Open or close the interactive Welcome Guide (`Help > Welcome Guide` and `View` toolbar menu) |
| Ctrl+K / Ctrl+Shift+P / F1 | Toggle Command Palette |
| Ctrl+N / Ctrl+Shift+N / Ctrl+O | New / New from template / Open |
| Ctrl+S / Ctrl+Shift+S | Save / Save As |
| Ctrl+E / Ctrl+Shift+E | Export CSV / Export XLSX |
| Ctrl+Z / Ctrl+Shift+Z or Ctrl+Y | Undo / Redo |
| Ctrl+X / Ctrl+C / Ctrl+V / Ctrl+A | Cut / Copy / Paste / Select all |
| Ctrl+D | Fill down |
| Ctrl+B / Ctrl+I / Ctrl+U | Bold / Italic / Underline |
| Ctrl+Shift+L / M / R | Align left / center / right |
| Ctrl+Shift+. / Ctrl+Shift+, | Increase / decrease font size |
| Ctrl+Alt+0 / 1 / 4 / 5 | General / Number / Currency / Percent format |
| Ctrl+Alt+. / Ctrl+Alt+, | Increase / decrease decimal places |
| Ctrl+Alt+B / Ctrl+Alt+G | Toggle borders / cycle fill color |
| Ctrl+Alt+N / Ctrl+Alt+X (or Ctrl+Shift+Backspace) | Add sheet / Delete active sheet (also via the sheet-bar `-` button and Table menu) |
| Ctrl+Alt+R / Ctrl+Alt+W (or Ctrl+Alt+Down / Up) | Add row / Delete row |
| Ctrl+Alt+K / Ctrl+Alt+L (or Ctrl+Alt+Right / Left) | Add column / Delete column |
| Ctrl+Alt+S / Ctrl+Alt+D | Sort ascending / Sort descending |
| Ctrl+Alt+F / Ctrl+Alt+U | Freeze header row / Unfreeze panes |
| Ctrl+Alt+C / J / M / T / Y | Insert Chart / Shape / Image; Cycle chart kind / Copy chart |
| Ctrl+Alt+P / 2 / 3 / 8 / 9 | Pivot summary: Sum / Count / Average / Min / Max |
| Ctrl+Alt+I | Toggle Inspector |
| Ctrl+= or Ctrl++ / Ctrl+- / Ctrl+0 | Zoom in / out / actual size |
| Ctrl+Alt+6 / 7 / Ctrl+Shift+D / H | Appearance: System / Light / Dark / High Contrast |
| Ctrl+Alt+[ / ] | Window frame: System / Loom |
| Ctrl+Alt+Z | Retry recovery (when recovery is paused) |
| Arrows, Shift+Arrows | Move / extend selection |
| Ctrl+Arrow, Ctrl+Shift+Arrow | Jump to data edge / extend to it |
| Page Up / Page Down, Home, Ctrl+Home, Ctrl+End | Move a screen, to column A, to A1, to the last used cell (Shift extends) |
| Enter (grid) / typing | Start editing in the formula bar |
| Enter / Tab / Shift+Tab / Escape (formula bar) | Commit and move down / right / left; cancel |
| Delete or Backspace | Clear the selected cells |
| F6 | Move between the grid, worksheet objects, chart data (if shown) and the toolbar |
| Shift+F6 | Move grid, toolbar, inspector, grid |
| Objects (after F6): Tab / Shift+Tab, M, R, arrows, Enter, Escape | Browse / move / resize / preview / commit / cancel or return |
| Chart data: Left / Right, Home / End, Escape or F6 | Inspect points; return to the grid |

Menu mnemonics are the first letter of each menu not already used; Sheets has File, Edit, View, Table and Help. F2 is not an edit key.

## Known limitations

- Cross-platform GUI verification on 2026-11-14 re-checked native Windows (`x86_64-pc-windows-msvc` live on Windows 11 ARM64 VM without `SLINT_BACKEND`: `Alt+Space -> S` resize followed immediately by typing `"888\n"` and `"f"` kept grid input responsive with zero leaked menu popups and `unnamed_visible=0` UIA nodes), Linux (`aarch64-unknown-linux-gnu` Ubuntu 24.04 + X11/Xvfb + AT-SPI `unnamed=0` + LibreOffice Calc `24.2.7.2`), and macOS (`aarch64-apple-darwin`).
- Bare-metal hardware-GPU, Wayland, Linux `x86_64` host UI, and live fractional-DPI frame timing remain unmeasured outside software-render/Xvfb/VM runs.
- No pivot tables (only the formula-backed summaries above); PivotTables in an XLSX import arrive as cached cells.
- XLSX export writes one chart series per chart at a fixed anchor. Import warns about, and drops or approximates, everything in the warning list above (for example merged cells, comments, fonts and text colours, extra chart series). Only one set of exported files was checked in Excel 16; import was checked on Excel-authored fixtures, not a wide corpus.
- Formulas outside the Excel corpus, fraction formats, omitted arguments, whole-column references and the space intersection operator are not supported or differ (see the 38 allow-listed differences).
- The UI offers charts of kind Line, Bar and Pie only. The Text menu's check marks are visual indicators only.
- At 2.0x text scale the chart's selected-value summary needs a window taller than 724 px. The two chart tests that check it now render at 900x760 (the shared button grew at 2.0x, and at 724 px the summary no longer fit). A 1024x720 window at 2.0x was not checked and may not show the summary.
- Recovery (REC-02) is closed on Windows and Linux with these disclosed limits: a real full-volume disk-full is untested (only injected write errors); New and Open keep their own unsaved-work decision rather than the pause guard; Save while recovery is paused refuses a pending formula-bar draft; recovery locking is only verified on Windows and Linux.
- PERF-01 release budgets are verified on `--release` (`frame_bench`, 1M sparse scroll/cell commit, 1M `PERF_UI`, 1M + 10k `PERF_FORMULAS_1M`, and 1M `PERF_EXPORT` CSV/XLSX — see [docs/audits/uiux-2026-10-27.md](../docs/audits/uiux-2026-10-27.md#sheets-completion--gate-114-verification--2026-11-14)).
- Accessibility is tree-verified only (Windows UIA `unnamed_visible=0` and Linux AT-SPI `unnamed=0`); spoken screen-reader TTS output (Gate 9) is owner-deferred, and fractional-scale live windows and Wayland are unverified.
- Document content is left-to-right: `--rtl` mirrors the chrome, not column order.
- On Linux, native file dialogs need `zenity` or an `xdg-desktop-portal`. Linux visual/journey/interop QA (`aarch64-unknown-linux-gnu` container + X11/Xvfb + LibreOffice Calc `24.2.7.2`) ran on 2026-11-14.
- No wider interoperability matrix beyond the Excel 16 export check, the LibreOffice Calc round trip (`17 passed, 0 failed`, `interop_fixtures` `2/2`), and the Excel-authored import fixtures.
- Builds are unsigned preview binaries (Windows SmartScreen warns on first run).

## Install and run

Download the portable archive from the GitHub `nightly` release (`https://github.com/palaashatri/rust-loom/releases/tag/nightly`): `loom-nightly-<commit>-windows-x86_64.zip` or `loom-nightly-<commit>-linux-x86_64.tar.gz`. It holds all Loom apps; run `loom-sheets.exe` (Windows) or `./loom-sheets` (Linux). Nothing needs installing.

- Windows: unsigned, so choose "More info" then "Run anyway" on the SmartScreen warning.
- Linux: needs a desktop session (X11 or Wayland), OpenGL and fontconfig; Open and Save dialogs need `zenity` or an xdg portal. `chmod +x loom-*` if the execute bit was lost.

## Development

```sh
cd loom-sheets
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo run -p loom-sheets-app
# open a file
cargo run -p loom-sheets-app -- path/to/book.loomtable
# headless render (light, dark, high-contrast; text and device scale; RTL)
cargo run -p loom-sheets-app -- --screenshot out.png --size 1280x800 --theme dark
cargo run -p loom-sheets-app -- --screenshot out.png --scale-factor 2 --rtl
```

Windows builds need a 32 MiB main-thread stack for the Slint build script; `loom-sheets/.cargo/config.toml` sets it, so run cargo from inside `loom-sheets`. `docs/` holds dated screenshots (renderer and native-window captures) that are evidence for the specific states named in the ledger, not a current acceptance record.
