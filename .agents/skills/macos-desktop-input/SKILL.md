---
name: macos-desktop-input
description: Use when native computer-use controls are unavailable and a task needs visible mouse, keyboard, menu-bar, or window-screenshot interaction with a macOS desktop app.
---

# macOS Desktop Input

Use this skill when a native computer-use connector is unavailable and visible, user-authorized macOS UI interaction is needed. The included Swift helper (`scripts/macos_input.swift`) uses CoreGraphics (`CGEvent`), `CGWindowListCopyWindowInfo`, `screencapture -l <wid>`, and `osascript` (`System Events`) to inspect and drive a live macOS window, exiting cleanly after each command.

## Quickstart

Compile the helper once into `.work/` (never commit binaries):

```sh
mkdir -p .work/macos-input
swiftc .agents/skills/macos-desktop-input/scripts/macos_input.swift -o .work/macos-input/macos_input
```

Or run directly with `swift .agents/skills/macos-desktop-input/scripts/macos_input.swift <cmd> ...`.

## Commands

- `probe`: Checks screen bounds and Accessibility (`AXIsProcessTrusted`) status without sending input.
- `windows <pid>`: Lists on-screen windows (`wid`, `x`, `y`, `w`, `h`, `title`) owned by `<pid>`.
- `capture <wid> <out.png>`: Captures a crisp window-only screenshot via `screencapture -x -o -l <wid> <out.png>`.
- `menu-probe <pid>`: Queries `System Events` for the process's macOS `NSMenu` bar items and enabled states.
- `rss <pid>`: Reports resident set size in KiB via `ps -o rss= -p <pid>`.
- `click <x> <y> --pid <pid>`: Moves to absolute screen coordinates `(x, y)` and clicks left mouse button (verifies `<pid>` has a live window first).
- `drag <x0> <y0> <x1> <y1> --pid <pid>`: Smoothly drags from `(x0, y0)` to `(x1, y1)`.
- `key <key> --pid <pid>`: Sends a single key press (`a`–`z`, `esc`, `return`, `tab`, `space`, `delete`, `left`, `right`, `up`, `down`).
- `combo <mods+key> --pid <pid>`: Sends a modifier combo (e.g. `cmd+k`, `cmd+a`, `cmd+q`, `cmd+shift+i`).
- `type <text> --pid <pid>`: Types lowercase ASCII text.

## Safety & Verification Rules

- Always verify `--pid <pid>` owns a visible window before posting `CGEvent`s.
- Fail closed if Accessibility (`AXIsProcessTrusted`) or Screen Recording permissions are missing; never bypass OS permission prompts.
- Always inspect captured screenshots with `read_file`; a headless render is not live-window evidence.
- Clean up any launched app processes when done.
