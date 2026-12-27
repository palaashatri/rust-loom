# Loom

Loom is an original, local-first creative software suite built with Rust and Slint. It ships three desktop applications - Writer, Sheets and Present - on shared workspaces for package formats, document and text engines, recovery, native desktop integration and UI components.

| Loom Sheets | Loom Writer | Loom Present |
|---|---|---|
| ![Loom Sheets](docs/screenshots/loom-sheets-light.png) | ![Loom Writer](docs/screenshots/loom-writer-light.png) | ![Loom Present](docs/screenshots/loom-present-light.png) |

## Features

- **Loom Writer** - document composition with structured inspectors, rich typography, image text wrapping, inline hyperlinks, Format Painter, tables, lists, headers and footers, footnotes, comments, tracked changes, an Outline Navigator, Print Preview, and DOCX/PDF/Markdown export.
- **Loom Sheets** - an analytical spreadsheet with multi-sheet workbooks, 2,000+ Excel-compatible formulas, smart series auto-fill, freeze panes and row/column hiding, formula auditing, conditional formatting, pivot tables, charts, and OOXML XLSX/CSV/PDF export.
- **Loom Present** - presentation design with a categorized theme chooser, slide navigator and full-window Slide Sorter, element effects, grouping/locking/flip, build animations, speaker notes, presenter view with annotations and jump-to-slide, and PPTX/PDF export.
- Light, Dark and High-Contrast themes with per-app accents.
- Local-first and offline-capable core workflows, with no mandatory account, telemetry, advertising or hidden uploads.
- Versioned, inspectable Loom project formats.

## Requirements

A Rust toolchain with Cargo. Each application and shared subsystem is an independent Cargo workspace.

## Build

The umbrella scripts live under `loom-bootstrap/scripts/`:

```bash
./loom-bootstrap/scripts/build-all.sh          # release build of every workspace
./loom-bootstrap/scripts/build-all.sh --debug  # debug build
./loom-bootstrap/scripts/test-all.sh           # cargo test --workspace in every workspace
```

A single workspace can also be built from its own directory:

```bash
cd loom-writer
cargo build --workspace --release
```

## Run

```bash
./loom-bootstrap/scripts/run-apps.sh   # launch each built app with --smoke
```

Each application is an independent workspace with its own README: [Loom Writer](loom-writer/README.md), [Loom Sheets](loom-sheets/README.md) and [Loom Present](loom-present/README.md).

## Security

Report vulnerabilities privately as described in [SECURITY.md](.github/SECURITY.md).

## License

Apache-2.0. See [LICENSE](LICENSE).
