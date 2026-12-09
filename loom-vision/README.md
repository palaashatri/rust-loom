# Loom Vision

Local-first computer-vision framework for the [Loom](https://github.com/loom) creative suite.

Loom Vision is a *provider framework*: applications ask for a capability
(QR detection, OCR, segmentation, ...) and receive results from whatever
provider is registered for it. Everything runs locally — no network access,
no telemetry, no remote inference, no mandatory model downloads.

## Status

`FUNCTIONAL_WITH_LIMITATIONS` (0.1.0). Deterministic CPU reference providers
ship today: QR decoding (`rqrr`), image statistics, Otsu segmentation,
connected-component document layout, an 8x8 luminance embedding, audio
analysis, and classical image-to-image operations (bilateral denoising,
debanding, Reinhard color matching, percentile auto-enhance, and Lanczos-3
upscaling). Model-pack handling (manifest parsing, checksum/path/size
validation, safe install) is complete. ONNX/Candle/GPU backends are
`NOT_STARTED` (see
[ROADMAP.md](../AGENTS.md#source-loom-vision-roadmap-md) and [TASKS.md](../AGENTS.md#source-loom-vision-tasks-md)).

### Capability status (issue #75)

Implemented as honest **classical CPU reference** providers (no model files,
no neural inference; image results are returned as
`ProviderOutput::TransformedImage`):

| Capability | Provider | Notes |
|---|---|---|
| `Denoising` | `DenoisingProvider` | Bilateral filter; edge-preserving, alpha preserved |
| `Debanding` | `DebandingProvider` | Local-average smoothing of shallow-gradient bands; sharp edges preserved |
| `ColorMatching` | `ColorMatchingProvider` | Reinhard per-channel mean/std transfer from a constructor-supplied reference image/statistics |
| `AutoEnhance` | `AutoEnhanceProvider` | Percentile black/white stretch + mild contrast/saturation; not semantic enhancement, straightening, or auto-crop |
| `SuperResolution` | `ClassicalUpscaleProvider` | Lanczos-3 resampling fallback only — **not** learned super-resolution (no Real-ESRGAN/CoreML/ONNX) |

`NOT_STARTED` (model-required; no provider registered — classical filters
are not passed off under these names): `Matting`, `Inpainting`,
`ObjectDetection`, `Pose`, `Ocr`, `Tracking`, `OpticalFlow`,
`ImageGeneration` (plus the pre-existing `SpeechRecognition`/`Barcode`).

## Repository layout

```
loom-vision/
  crates/loom-vision-core/   # the framework: providers, registry, model packs
  crates/loom-vision-cli/    # the `loom-vision` binary
  docs/adrs/                 # architecture decision records
```

## Quickstart

```sh
cargo build --workspace            # build everything
cargo test --workspace             # run all tests
cargo clippy --all-targets -- -D warnings   # lint gate

# Regenerate the QR fixture and exercise the CLI
cargo run --example gen_fixture -- "Hello, Loom!" crates/loom-vision-cli/fixtures/hello.png
cargo run --bin loom-vision -- qr crates/loom-vision-cli/fixtures/hello.png
cargo run --bin loom-vision -- stats crates/loom-vision-cli/fixtures/hello.png
cargo run --bin loom-vision -- bench crates/loom-vision-cli/fixtures/hello.png
```

## Using the library

```rust
use loom_vision_core::reference::QrCodeProvider;
use loom_vision_core::provider::{CapabilityProvider, ProviderInput, RunContext};

let provider = QrCodeProvider::new();
let input = ProviderInput::Image {
    width: 232, height: 232, channels: 1,
    data: gray_pixels, format: "gray".to_string(),
};
let mut ctx = RunContext::new();
let output = provider.run(&input, &mut ctx)?;   // ProviderOutput::QrDecoded { text }
```

See [ARCHITECTURE.md](../AGENTS.md#source-loom-vision-architecture-md) for the provider model and
[IMPLEMENTATION_GUIDE.md](../AGENTS.md#source-loom-vision-implementation-guide-md) to add a new provider.

## Documentation index

- [ARCHITECTURE.md](../AGENTS.md#source-loom-vision-architecture-md) — provider model, registry, model-pack lifecycle
- [BUILDING.md](../AGENTS.md#source-loom-vision-building-md) — build instructions and MSRV
- [TESTING.md](../AGENTS.md#source-loom-vision-testing-md) — test layout and gates
- [SECURITY.md](../AGENTS.md#source-loom-vision-security-md) — checksums, traversal guards, archive limits
- [PERFORMANCE.md](../AGENTS.md#source-loom-vision-performance-md) — benchmarking with `loom-vision bench`
- [ROADMAP.md](../AGENTS.md#source-loom-vision-roadmap-md) — honest status of every planned capability
- [TASKS.md](../AGENTS.md#source-loom-vision-tasks-md) — task ledger
- [LICENSE_POLICY.md](../AGENTS.md#source-loom-vision-license-policy-md) / [DEPENDENCIES.md](../AGENTS.md#source-loom-vision-dependencies-md)
- [ADR-0001](../AGENTS.md#source-loom-vision-docs-adrs-adr-0001-qr-reference-provider-md) — architecture decision records

## License

MIT OR Apache-2.0. See [LICENSE_POLICY.md](../AGENTS.md#source-loom-vision-license-policy-md).
