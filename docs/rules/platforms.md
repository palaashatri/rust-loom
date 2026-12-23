# Loom platform and future integration policy

## 15 and 17. Future targets (inactive)

SLOPOS interoperability (§15, `LOOM-SLOPOS-01`–`04`) and the Raspberry Pi Zero 2 W reference (§17, `LOOM-EDGE-01`–`04`) are recorded in [future platform goals](../archive/platforms-future.md). They change no current gate.

## 18. 2027 readiness baseline — platforms, accessibility, supply chain and regulation

**Owner-directed review, 2026-10-25. The facts are dated and must be re-checked before each release.** This section does not unlock any application, change the serial workflow, or alter an acceptance threshold. Its work items are recorded as GOV-05 to GOV-08 in the current-truth debt list, and they follow the normal one-card discipline.

### Platform targets

- **macOS x86-64 is retired.** macOS 26 Tahoe is the last macOS release for Intel Macs; macOS 27 runs only on Apple silicon ([MacRumors](https://macrumors.com/2026/06/03/macos-27-wont-run-on-these-macs/)). GitHub will retire its last Intel macOS runner (`macos-15-intel`) in fall 2027 ([GitHub changelog](https://github.blog/changelog/2025-07-11-upcoming-changes-to-macos-hosted-runners-macos-latest-migration-and-xcode-support-policy-updates/)). The owner removed macOS x86-64 from CI and release builds on 2026-12-22 (GOV-07); do not add Intel-only work or restore the matrix without a new owner decision. Historical Intel evidence remains in dated records.
- **Planned ARM targets (`NOT_STARTED`):** Windows arm64 and Linux aarch64. Linux aarch64 is also the Raspberry Pi edge route in [§17](../archive/platforms-future.md). Each needs its own build, renderer, font, dialog and clipboard evidence before it is listed as supported. Cross-compiling is not support.
- **Per-platform graphics API:** target Direct3D on Windows, Metal on macOS, and Vulkan on Linux where the target GPU, driver and Slint renderer support a stable accelerated path. Keep OpenGL and software rendering as explicit, verified compatibility or headless fallbacks. Do not keep one OpenGL renderer across all operating systems solely for build convenience. Treat these APIs as starting targets, not proof of performance: compare release builds on representative hardware with identical real UI workloads, and choose the fastest stable backend that meets responsiveness, startup, memory, rendering-correctness and reliability requirements. Record the actual runtime backend/API; verify selection and fallback on every claimed platform. This policy does not authorize a renderer change outside the active workflow scope or establish support/acceptance by itself.
- **Toolchain hygiene:** Loom builds on "Rust stable" without a `rust-toolchain.toml` pin, on edition 2021, and its manifests declare Slint minimums of both 1.7 and 1.17.1 (`loom-present-app` still says `1.7`). Pin the toolchain for releases, align the declared Slint minimums, and migrate to edition 2024 as its own reviewed change (GOV-07).

### Accessibility reference

EN 301 549 V4.1.1 (adopted August 2026) applies WCAG 2.2 Level A and AA to software, and the European Accessibility Act has applied since 28 June 2025. EN 301 549 is also the usual public-procurement benchmark. Loom adopts **WCAG 2.2 AA as applied by EN 301 549 clause 11** as its accessibility design and test benchmark. This is not a conformance claim. The criteria that most affect Loom:

- **2.5.8 Target Size (Minimum):** 24×24 px, unless spacing or an equivalent control applies. `contracts/desktop-ui.toml` already sets `minimum-pointer-target = 28`, but `resize-hit-target = 6`, `trim-handle-hit-target = 12` and `object-handle-hit-target = 20` are smaller. Each needs a recorded exception (spacing, or an equivalent keyboard/typed control) or a larger target (GOV-06).
- **2.5.7 Dragging Movements:** every drag (object move/resize, trim, column resize, slide reorder) needs a single-pointer or keyboard alternative. UI-18 (typed transform values) and UI-37 (pointer-free anchored objects) are part of this.
- **2.4.11 Focus Not Obscured:** popovers, toasts and sticky headers must not fully cover the focused control.
- **3.3.7 Redundant Entry** and **3.2.6 Consistent Help:** dialogs do not ask for the same value twice, and Help stays in one place in every app.
- Slint provides platform accessibility through AccessKit. Screen-reader journeys are still verified per platform; a build that enables AccessKit is not evidence.

### Supply chain, releases and the EU Cyber Resilience Act

Loom is intended to be "safe to sell commercially" (§11). A commercial product with digital elements placed on the EU market falls under the CRA. Reporting of actively exploited vulnerabilities and severe incidents has applied since **11 September 2026**, and most other obligations apply from **11 December 2027** ([Ireland NCSC](https://ncsc.gov.ie/cra/)). Current releases are unsigned portable builds, which is acceptable for a development preview but not for a commercial release. Before any commercial release (GOV-08):

- Ship an SPDX or CycloneDX SBOM per artifact, and run a dependency advisory/license audit (for example `cargo deny`) in CI. This complements `assets.toml` for non-code assets.
- Sign the release artifacts: Windows Authenticode, macOS Developer ID signing with notarization, and signed Linux packages. Use a signed update channel if auto-update is added.
- Declare a support period and define the 24-hour/72-hour CRA reporting path. Vulnerability reports already go through GitHub private vulnerability reporting, which is enabled for this repository (Security tab → Report a vulnerability).
- Any future AI-assisted feature stays local-first (§1) and records each model's provenance and license. The owner reviews current EU AI Act transparency duties before shipping generated-content features. This is not legal advice.
