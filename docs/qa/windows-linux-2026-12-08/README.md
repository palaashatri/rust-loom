# Windows and Linux sign-off re-runs (Sheets, Writer, Present) — 2026-12-08

Scope: cross-platform final-tree verification for `office-v1` tracked by
[issue #54](https://github.com/palaashatri/rust-loom/issues/54). Agent-run
evidence on Windows 11 and Linux (Ubuntu 26.04 under WSL2/WSLg). No
application's product status changed: Sheets, Writer and Present remain
`ACCEPTANCE_BLOCKED` / `IN_PROGRESS`.

## Environment

| | Windows | Linux |
|---|---|---|
| Host | Windows 11, x86_64 | WSL2 Ubuntu 26.04.1 LTS (kernel 6.18.58.1-microsoft-standard-WSL2) |
| Toolchain | rustc 1.100.1 / cargo 1.100.1 | rustc 1.100.1 / cargo 1.100.1 |
| Display | native | WSLg (`DISPLAY=:0`, `WAYLAND_DISPLAY=wayland-0`) |
| Notes | 28 logical CPUs, 32 GiB RAM | 28 logical CPUs, 15 GiB RAM |

WSL had no `pkg-config` or C development headers and `sudo` required a
password, so the build dependencies (`pkgconf`, fontconfig, freetype,
xkbcommon, Wayland/X11, GL/EGL headers and the `libxkbcommon-x11` runtime)
were extracted from the Ubuntu apt archives into a user-local sysroot. This
changes where the headers live, not the build output.

## Gate results

All suites were run from the repository root on `main` at `45d9c3a9`.

| Check | Windows | Linux |
|---|---|---|
| `loom-sheets` `cargo test --workspace` | **1245 passed, 0 failed, 2 ignored** (22 binaries; app 676, core 372) | **1250 passed, 0 failed, 2 ignored** (22 binaries; app 681, core 372) |
| `loom-writer` `cargo test --workspace` | **1395 passed, 0 failed, 5 ignored** (11 binaries; app 767, core 615) | **1395 passed, 0 failed, 5 ignored** (11 binaries; app 767, core 615) |
| `loom-present` `cargo test --workspace` | **533 passed, 0 failed, 2 ignored** (13 binaries) | **532 passed, 0 failed, 2 ignored** (13 binaries) |
| `cargo fmt --all --check` (all three workspaces) | PASS | PASS |
| `cargo clippy --workspace --all-targets --locked -- -D warnings` (all three workspaces) | PASS | PASS |
| 4 repository audits | PASS | PASS |
| Python `unittest` suite | 2 failures / 2 errors — harness-only (backslash paths, cp1252 default decoding); see below | 61 tests OK |
| Packaging `pytest` suite | 32 passed | 32 passed |

The Windows Python failures are in `test_audit_governance.py` assertions that
hard-code `/` separators and default-encoding `read_text()`; the governance
audit itself passes on Windows. They are not product regressions.

## Frame benches and RSS (PERF-01)

`LOOM_FRAME_BENCH=enforce`, `--release --locked -- --test-threads=1`, run with
no other build running. The Writer bench is very sensitive to concurrent load
(a contaminated run measured 100p p95 52.90 ms); contaminated runs were
discarded and every number below comes from a quiet or conservative run.

| App | Windows | Linux |
|---|---|---|
| Sheets | **PASS 2/2.** 300k cells scroll callback p95 **2.44 ms**, software render p95 **11.55 ms**; 16 images scroll p95 **5.58 ms**, render p95 **9.46 ms** | **PASS 2/2.** 300k cells scroll callback p95 **2.27 ms**, software render p95 **10.37 ms**; 16 images scroll p95 **6.11 ms**, render p95 **9.07 ms** |
| Writer | **FAIL 5/7.** 100p keystroke p95 **18.48 ms > 16.7 ms**; 400p p95 **39.55 ms > 33 ms**. Passing: 20p p95 9.66 ms, 100x20 table p95 15.21 ms, and the stage profiles | **FAIL 5/7.** 100p keystroke p95 **18.13 ms > 16.7 ms**; 400p p95 **42.08 ms > 33 ms**. Passing: 20p p95 8.65 ms, 100x20 table p95 14.17 ms, and the stage profiles |
| Present | **PASS 5/5.** 300 slides editor render p95 **5.05 ms**, transition p95 **5.28 ms**, 0/30 render panics | **PASS 5/5.** 300 slides editor render p95 **5.39 ms**, transition p95 **4.29 ms**, 0/30 render panics |

Budgets: 16.7 ms keystroke/callback and 33 ms for the 400-page keystroke, 45 ms
render. The Writer keystroke failures reproduce on both platforms on the final
tree, while the 2026-12-01 macOS record reports 7/7. The renderer here is the
software renderer (long-document render is skipped over its pixel limit), and
the hardware differs from that Mac; this is a measured platform result, not an
acceptance claim.

Peak/live RSS (whole app):

| App | Windows | Linux |
|---|---|---|
| Sheets (live release GUI, 1280x800, 10 s) | **148.7 MB** working set (175.7 MB private) | **245.1 MB** VmRSS |
| Writer (bench peak, 20p / 100p / 400p) | 110 / 110 / **359 MB** | 115 / 114 / **371 MB** |
| Present (bench peak, 20 / 100 / 300 slides) | 55 / 45 / **95 MB** | 64 / 54 / **100 MB** |

`PERF-01` stays `NEEDS_REVIEW`: the Writer keystroke budgets fail, and native
GPU scroll/edit/reprojection plus a reviewed RSS limit remain open.

## Live GUI and journey evidence

| App | Windows window | WSLg Wayland window | WSLg X11 window | Journey (Windows) | Journey (Linux) |
|---|---|---|---|---|---|
| Sheets | alive after 8 s | alive to 12 s timeout | alive to 12 s timeout | PASS | PASS |
| Writer | alive after 8 s | alive to 12 s timeout | alive to 12 s timeout | PASS | PASS |
| Present | alive after 8 s | alive to 12 s timeout | alive to 12 s timeout | PASS | PASS |

`alive to timeout` means the process kept running with a window until the
harness killed it; a crash or failed window creation would have exited
earlier. Sheets and Writer headless smoke runs and Present `--smoke`
(window creation) exited 0 on both platforms.

Cross-platform determinism: the following artifacts are byte-identical
(same SHA-256) between Windows and Linux:

- Sheets `smoke-light.png`, journey `01-start.png`, `sheets.json`
- Writer `writer-journey-0-initial.png`, `writer-journey-1-open.png`
- Present `light.png`, `present-manipulation-initial.png`, `-save.png`, `-reopen.png`

Writer's save/reopen captures differ across platforms because the UI shows
the platform-specific document path; the journey still passes on both.

## Evidence layout

```
windows/<app>/...   copies of the Windows outputs
linux/<app>/...     copies of the WSL Linux outputs
logs/               Clippy and frame-bench logs for both platforms
```

Each app folder contains its `journey/` captures plus the smoke or light
screenshot. These are the artifacts referenced from issue #54. Build
directories were deleted after collection; the PNG/JSON artifacts here are
the retained proof.

## Not done

- Gate 9 spoken screen-reader output (owner-deferred).
- Native GPU scroll/edit/reprojection and a reviewed whole-app RSS limit
  (`PERF-01` stays `NEEDS_REVIEW`; the Writer keystroke budgets also fail).
- Gate 2 human visual sign-off.
- Real full-volume disk-full recovery (`REC-02`).
- Independent acceptance review.
