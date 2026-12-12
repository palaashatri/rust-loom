# Linux hostile review — 2026-12-12

Scope: all eight applications at `main` `b4a9263`, 94 commits after the [Dec 08 review](../linux-2026-12-08/README.md). The owner asked for a second hostile audit after those commits landed. This record keeps the method, exact reproductions and evidence. Findings are filed as GitHub issues (listed below). No product code, acceptance status, baseline or workflow gate changed. [current.md](../../workflow/current.md) still owns status.

## Environment and method

- Ubuntu 24.04 container (x86_64, 4 vCPU, 15 GiB RAM, no swap), Rust 1.97.0. Release builds of every app workspace (`cargo build --release --workspace`, shared target directory); all eight built.
- GUI: `Xvfb :99` at 1600×1000×24, no window manager, `xdotool` input, ImageMagick screenshots, an isolated `HOME`. No xdg-desktop-portal is installed.
- Formula engine: a scratch (uncommitted) example against `loom-sheets-core` that calls `workbook::evaluate_workbook` on a 2 MiB thread (the default stack of the app's `loom-sheets-workbook` worker), one spec per process, under an `RLIMIT_AS` cap. Results were cross-checked through `loom-sheets-cli eval` and LibreOffice 24.2 headless (`--convert-to csv`).
- Interop corpus: [`gen2.py`](gen2.py) (tracked changes as Word writes them, content controls, fields, nested tables, hostile attributes, entity expansion, a 1.2 MB DOCX that inflates to 400 MB), LibreOffice round trips of the tracked-change files, and [`equiv.py`](equiv.py), which rewrites a package into XML-equivalent forms (other namespace prefixes, single-quoted attributes, attribute line breaks, comments, numeric character references; every rewritten part re-parses with lxml). [`psd_gen.py`](psd_gen.py) writes the PSD cases.
- Regression check: every reproduction in the Dec 08 record was rerun.

## Dec 08 issues rechecked

| Issue | Result at `b4a9263` |
|---|---|
| [#97](https://github.com/palaashatri/rust-loom/issues/97) large range | `=SUM(B1:XFD1048576)` evaluates instantly; crash recovery now quarantines a workbook whose calculation crashed |
| [#98](https://github.com/palaashatri/rust-loom/issues/98) `Nan`/`inf` | stay text; XLSX round trip unchanged |
| [#99](https://github.com/palaashatri/rust-loom/issues/99) nesting | 10,000 parentheses, 100,000 unary minus and 20,000 `IF` give `#PARSE!` instead of aborting; 64 nested `IF` evaluate |
| [#100](https://github.com/palaashatri/rust-loom/issues/100) functions | `A:A`, `1:1`, array constants, empty arguments and the listed functions work |
| [#101](https://github.com/palaashatri/rust-loom/issues/101) typed input | `12%`, `$5`, dates and `1/2` become numbers (see the input notes below) |
| [#102](https://github.com/palaashatri/rust-loom/issues/102) CLI | `create` writes an empty `.loomtable` that `eval` reads |
| [#103](https://github.com/palaashatri/rust-loom/issues/103)–[#105](https://github.com/palaashatri/rust-loom/issues/105) Writer | every Dec 08 DOCX opens, with honest warnings; merged cells round-trip; no false complex-script warning |
| [#106](https://github.com/palaashatri/rust-loom/issues/106) launch | Writer and Photo open a window; Photo opens a PNG. Writer gives no visible reason when the launch file is rejected |
| [#107](https://github.com/palaashatri/rust-loom/issues/107)–[#109](https://github.com/palaashatri/rust-loom/issues/109) Present | title geometry `0.05/0.90`; notes and bullet levels kept; "Imported, not saved"; `Ctrl+Q` quits and guards edits |
| [#110](https://github.com/palaashatri/rust-loom/issues/110) portal | Open/Save explain that no dialog backend exists; "Save and close" keeps the deck open |
| [#111](https://github.com/palaashatri/rust-loom/issues/111)/[#112](https://github.com/palaashatri/rust-loom/issues/112) polish | menus exist in every app and Motion names the layer; residual items are in the UI issue |

## New reproductions

### Sheets formula engine

Rows marked † were checked in LibreOffice 24.2 headless from the same XLSX. LibreOffice 24.2 has no `LET` or `SEQUENCE`; those rows state Excel's documented behaviour.

| Input | Loom | Expected |
|---|---|---|
| `A1 =INDIRECT("A2")+1`, `A2 =A3+1`, `A3 1` † | A1 = 1 | 3 |
| `B1 =INDIRECT("B2")`, `B2 =INDIRECT("B3")`, `B3 7` † | B1 = 0 | 7 |
| 3-, 50-, 10,000- and 100,000-step chains `An =INDIRECT("An+1")+1` ending in `1` | every head = 1 (3-step: A1 1, A2 1, A3 2) | chain length + 1 |
| `=INDIRECT("A1")` in A1; A1 and B1 pointing at each other | 0; 0 and 1, no circular error | circular reference |
| `D1 =ROW(D1)`, `E1 =ROWS($E$1:E1)`, `F1 =COLUMN(F1)` † | `#REF!` from XLSX (`#CIRC!` when built in memory) | 1, 1, 6 |
| `=日本!A1` (unquoted non-ASCII sheet name) † | `#PARSE!` (quoted `='日本'!A1` works) | 9 |
| `=COUNTIF(K1:K3,K1)` with K1:K3 empty † | 3 | 0 |
| `=LET(tax_rate,0.2,100*tax_rate)`, `=LET(_x,2,_x*3)`, `=LET(x.y,2,x.y)` | `#PARSE!` (`LET(taxrate,…)` works) | 20, 6, 2 |
| `=ROWS(SEQUENCE(10001))`, `=ROWS(1/0)`, `=ROWS(SEQUENCE(-5))` | 1, 1, 1 (`SEQUENCE` errors above 10,000 rows; `ROWS` turns any error into 1) | 10001, `#DIV/0!`, `#VALUE!` |
| `A1 =REPT("a",32767)`, `A2 =A1&A1` … 39 rows (also via `CONCATENATE`, `TEXTJOIN`, `SUBSTITUTE`) | abort: `memory allocation of 1073709056 bytes failed` at 3–3.6 GB; `=REPT("a",32767)&"b"` has length 32,768 | `#VALUE!` past 32,767 characters |
| `=SUM(B1:B200000*TRANSPOSE(B1:B200000))`; `=SUM(SEQUENCE(10000)*TRANSPOSE(SEQUENCE(10000)))` | abort: `memory allocation of 1600000000000 bytes failed`; `… 2684354560 bytes failed` | a bounded error |
| 10,000 × `=COUNTIF(B$1:B$10000,Bn)` | 52.3 s (5,000 rows 13.0 s; 2,000 rows 2.1 s) | — |
| `=SUMPRODUCT((B1:B3000>TRANSPOSE(B1:B3000))*1)` | 6.0 s, 691 MB | — |
| 1,048,576-row numeric XLSX (`loom-sheets-cli eval`) | 1.96 GB peak RSS, 7.9 s | — |

### Sheets GUI

- [`sheets-indirect-results.png`](sheets-indirect-results.png): the app shows the same values as the CLI (A1 1, B1 0, `#REF!` in D1:F1, `#PARSE!` in L1).
- Typing `=REPT("a",32767)` then `=C7&C7` … down to C30 drove the process to 13 GB RSS in about 2.5 minutes; the kernel OOM killer ended it. The relaunch quarantined the workbook ("Previous session crashed while calculating restored changes — auto-calculation paused"), but C24:C30, typed while "Calculating…" was running, were not restored ([`sheets-recovery-lost-edits.png`](sheets-recovery-lost-edits.png)).
- Typed input ([`sheets-typed-date.png`](sheets-typed-date.png)): `2026-01-02` shows `####` in a default-width column and the formula bar shows the serial `46024`; `1,234` and `(5)` stay left-aligned text; `TRUE` turns the cell into a checkbox.

### Writer DOCX import

| Document | Result |
|---|---|
| tracked paragraph formatting (`w:pPrChange` with `w:id`, `w:author`, `w:date`) | `error: tracked DOCX paragraph property w:pPrChange has an unsupported attribute`; the same file without `w:date` opens |
| tracked style change, tracked move (`w:moveFrom`/`w:moveTo`), tracked inserted table row (`w:trPr/w:ins`) | rejected (`w:moveFromRangeStart is not supported`, `block-level DOCX revision wrapper w:ins is not supported`) |
| tracked numbering (`w:numPr/w:ins`) | rejected: `paragraph-mark revision w:ins is outside w:pPr/w:rPr` |
| the eight tracked-change files after a LibreOffice round trip | 5 of 8 rejected (move, paragraph format, run format: `rPrChange is missing its previous w:rPr`, style change, table row) |
| VML text box (`w:pict/v:shape/v:textbox/w:txbxContent`) | `error: invalid DOCX paragraph XML: expected 'w:txbxContent' tag, not 'w:body'` |
| 100,000 nested `w:hyperlink`; 5,000 nested tables | `fatal runtime error: stack overflow, aborting` (CLI and GUI launch) |
| `w:gridSpan w:val="2147483647"` (36 KB file) | CLI aborts at 2.3 GB under a 4 GB address-space cap; the GUI launch, uncapped, is OOM-killed |
| 1.2 MB DOCX whose `document.xml` inflates to 400 MB | still running after 120 s at 2.9 GB RSS |
| entity expansion (`<!DOCTYPE` with nested entities) | rejected (`XML with DTD detected`) |
| SDT/TOC, `PAGE`/`NUMPAGES` fields, bookmarks/`REF`, tab leaders, soft hyphens, cyclic `basedOn` styles, 200 nested tables, 300,000 runs, 3,000×60 table | import |

When the launch file is rejected, Writer opens an empty "Untitled" window; the reason only goes to stderr ([`writer-rejected-launch.png`](writer-rejected-launch.png)).

### OOXML serialization equivalence

The same package, rewritten with other namespace prefixes (`w:`→`wml:`, `p:`→`pml:`, `a:`→`dml:`, `r:`→`rel:`):

- DOCX: `error: DOCX is missing its w:document root` (`document_root_tag` searches for the literal `<w:document`).
- XLSX: `error: xlsx workbook has no worksheets`.
- PPTX: imports "successfully" as six empty slides with no warning.

With text written as numeric character references (`&#49;&#54;&#58;&#57;`), PPTX slide titles keep the raw references (`Slide 1: &#49;&#54;&#58;&#57;`, also `&#x2019;` in a hand-edited title); body text decodes. Single-quoted attributes, attribute line breaks and comments (including a comment containing `<p:sp>`) import identically in all three formats.

### Present

- A 30°-rotated rounded rectangle (python-pptx `rotation = 30`, model `rotation_deg: 30`): the canvas draws the rotated selection outline but not the shape fill, and the text stays upright; the thumbnail draws the fill unrotated ([`present-rotated-shape.png`](present-rotated-shape.png)).
- The title-slide subtitle placeholder renders left-aligned (the layout centres it).
- The "Save failed: file dialog unavailable…" status is truncated at "…could not be sho…" ([`present-save-failed-status.png`](present-save-failed-status.png)).
- 20,000 nested group shapes, huge coordinates and a layout→layout relationship cycle import without crashing.

### Shared storage (`loom-storage::atomic_write`)

`loom-writer-cli export-md doc.loomdoc link.md`, where `link.md` is a symlink to `real/report.md`: `link.md` becomes a regular file and `real/report.md` is unchanged. A `chmod 600` destination becomes `644` after the write. A hard-linked destination is split (new inode, link count 1). Run as root, writing to `/dev/stdout` or `/dev/null` replaced the device entries with regular files (restored in this container). Every app's save path uses this function.

### Photo

A 10×10 PSD layer with a 20,000×20,000 user mask (6.3 MB PackBits file) decodes (`psd ok`, 772 MB RSS). The layer and document sizes are checked against the 100,000,000-pixel limit; mask rectangles are not.

[`photo-open-png.png`](photo-open-png.png): Photo opens a PNG at launch; the "Compare Ori…" button is clipped and a PNG without a `pHYs` chunk reports 144 DPI.

### Creative applications

- Video ([`video-timeline-labels.png`](video-timeline-labels.png)): the shared `ToolbarButton` shows `label` instead of `text`, so the solo buttons read "Solo track" and the zoom buttons read "Zoom out timeline"/"Zoom in timeline"; the track names are cut to "Vi…"/"Au…".
- Default window sizes still differ (Motion/Video 1280×800, Studio 920×800, Encode 900×800). Encode's inspector tabs still wrap onto three rows ([`encode-inspector-tabs.png`](encode-inspector-tabs.png)). Studio's arrangement header still truncates ("10 sec…", "No region sel…"). Motion, Studio and Encode have no Help menu.

## Gate results

Recorded only as observed. Release build of every workspace passed. Core and CLI test suites (`cargo test --release -p loom-<app>-core -p loom-<app>-cli`): Sheets 604, Writer 644, Present 178, Photo 106, Motion 61, Video 46, Studio 46, Encode 52 passed; 0 failed. Every defect above passes those suites. The repository audits passed. The full app suites, Clippy and the frame benchmarks were not run in this pass.

## Issues filed

| Issue | App | Finding |
|---|---|---|
| [#127](https://github.com/palaashatri/rust-loom/issues/127) | Sheets | Same-sheet `INDIRECT` to a formula cell returns 0 or a stale value; `INDIRECT` cycles undetected |
| [#128](https://github.com/palaashatri/rust-loom/issues/128) | Sheets | Text growth and array broadcasting bypass memory limits; one formula aborts or OOM-kills the app |
| [#129](https://github.com/palaashatri/rust-loom/issues/129) | Sheets | Edits typed while calculating are lost when the calculation crashes |
| [#130](https://github.com/palaashatri/rust-loom/issues/130) | Sheets | `ROW`/`ROWS`/`COLUMN` on the own cell, non-ASCII sheet names, `LET` names, `SEQUENCE` size, `ROWS` of an error, `COUNTIF` empty criterion |
| [#131](https://github.com/palaashatri/rust-loom/issues/131) | Sheets | `COUNTIF` column is quadratic; 1M-row XLSX needs 2 GB |
| [#132](https://github.com/palaashatri/rust-loom/issues/132) | Sheets | Typed date shows `####` and a serial in the formula bar; `1,234`/`(5)` stay text; `TRUE` becomes a checkbox |
| [#133](https://github.com/palaashatri/rust-loom/issues/133) | Writer | Tracked changes from Word or LibreOffice make the document fail to open |
| [#134](https://github.com/palaashatri/rust-loom/issues/134) | Writer | Crafted DOCX: stack overflow, unbounded `gridSpan`, 400 MB inflated part |
| [#135](https://github.com/palaashatri/rust-loom/issues/135) | Writer | Rejected launch file opens an empty window with no reason |
| [#136](https://github.com/palaashatri/rust-loom/issues/136) | Writer, Sheets, Present | Import depends on literal namespace prefixes; PPTX titles keep character references; VML text box rejects DOCX |
| [#137](https://github.com/palaashatri/rust-loom/issues/137) | Present | Rotated shapes lose their fill on the Linux canvas; subtitle centring; truncated status |
| [#138](https://github.com/palaashatri/rust-loom/issues/138) | All apps | Save replaces symlinks, resets permissions, splits hard links |
| [#139](https://github.com/palaashatri/rust-loom/issues/139) | Photo | PSD masks bypass the 100-megapixel limit |
| [#140](https://github.com/palaashatri/rust-loom/issues/140) | Creative apps | Video buttons show accessibility labels; residual #112 layout items |
