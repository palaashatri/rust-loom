# Loom

| Application | Light theme | Dark theme |
|---|---|---|
| Loom Sheets | ![Loom Sheets, light theme](docs/screenshots/loom-sheets-light.png) | ![Loom Sheets, dark theme](docs/screenshots/loom-sheets-dark.png) |
| Loom Writer | ![Loom Writer, light theme](docs/screenshots/loom-writer-light.png) | ![Loom Writer, dark theme](docs/screenshots/loom-writer-dark.png) |
| Loom Present | ![Loom Present, light theme](docs/screenshots/loom-present-light.png) | ![Loom Present, dark theme](docs/screenshots/loom-present-dark.png) |

## Build / Run / Install

Each application and shared subsystem is an independent Cargo workspace. The umbrella scripts live under `loom-bootstrap/scripts/`:

```bash
./loom-bootstrap/scripts/build-all.sh    # build every workspace (release)
./loom-bootstrap/scripts/test-all.sh     # cargo test --workspace in every workspace
./loom-bootstrap/scripts/run-apps.sh     # launch each built app with --smoke
```

A single workspace can also be built from its own directory, for example:

```bash
cd loom-writer
cargo build --workspace --release
cargo test --workspace
```

## License

Apache-2.0. See [LICENSE](LICENSE).
