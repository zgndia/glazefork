<p align="center">
  <img src="resources/assets/icon.png" alt="GlazeFork logo" width="96" height="96">
</p>

<h1 align="center">GlazeFork</h1>

<p align="center">
  <strong>i3-style tiling window manager for Windows with animations and native borders.</strong><br>
  Windows (primary) · macOS (inherited) · GPL-3.0 · Fork of <a href="https://github.com/glzr-io/glazewm">glzr-io/glazewm</a>
</p>

<p align="center">
  <a href="https://github.com/zgndia/glazefork/releases/latest">
    <img src="https://img.shields.io/github/v/release/zgndia/glazefork?label=Install%20Latest&amp;style=for-the-badge&amp;color=5c8dff&amp;logo=windows" alt="Install latest GlazeFork release">
  </a>
  <a href="#scoop">
    <img src="https://img.shields.io/badge/Scoop-glazefork%2Fglazefork-0d244f?style=for-the-badge" alt="Install via Scoop">
  </a>
</p>

GlazeFork (formerly `zgndia/glazewm`) builds on upstream [GlazeWM](https://github.com/glzr-io/glazewm) and incorporates [PR #1480](https://github.com/glzr-io/glazewm/pull/1480) (accordion layout and opt-in animation foundations by Alberto Delgado / [`@turutupa`](https://github.com/turutupa)). It adds a vblank-paced `DwmFlush` and DWM-proxy animation engine, native Direct2D + DirectComposition window borders (pipeline adapted from MIT-licensed [tacky-borders](https://github.com/luke-you/tacky-borders)), synchronous dwindle tiling, dynamic and scratchpad workspaces, flashing-window urgency tracking, move-only grab-and-move, split YAML configs, and Windows crash recovery.

![Tiled browser and two stacked terminals managed by GlazeFork with gaps and a focused window border](resources/assets/screenshot.jpg)

<details>
<summary><strong>Watch GlazeFork in action</strong></summary>

![GlazeFork animated window tiling, dwindle splits, and workspace slide transitions](resources/assets/demo.webp)

</details>

[Changes](#changes-from-glzr-ioglazewm) · [Features](#features) · [Install](#install) · [Use](#use) · [What to expect](#what-to-expect) · [Files and network](#files-and-network) · [Credits & Legal](#credits--legal)

## Changes from glzr-io/glazewm

Rebranded and maintained by `zgndia` relative to upstream `glzr-io/glazewm` `main` ([commit `5709ad0a`](https://github.com/glzr-io/glazewm/commit/5709ad0a), 2026-04-08). Changes fall into two groups: original additions by `zgndia` and nine foundation commits from upstream [PR #1480](https://github.com/glzr-io/glazewm/pull/1480).

### Original additions by zgndia

- **Rebrand & blue icon set:** renames binaries (`glazefork.exe`, `glazefork-cli.exe`, `glazefork-watcher.exe`), installers (`PFiles\GlazeFork`), tray tooltip, window classes (`GlazeFork_*`), and repository to **GlazeFork** (`zgndia/glazefork`) with dark/light blue icons across executables, installers, and tray. Keeps automatic fallback to `~/.glzr/glazewm/config.yaml`, `GLAZEWM_CONFIG_PATH`, `GLAZEWM_IPC_PORT`, and IPC port `6123`.
- **Native Direct2D/DirectComposition borders (`borders:`):** integrated border manager, `PascalCase` + `snake_case` YAML config, live reload (`wm-reload-config`), clean exit teardown (`wm-exit`), O(1) DWM proxy coordination before external `tacky-borders`, and default exclusions for both `zefork` and `zebar` — rendering pipeline adapted from MIT-licensed [luke-you/tacky-borders](https://github.com/luke-you/tacky-borders) (see [`THIRD_PARTY_LICENSES.md`](THIRD_PARTY_LICENSES.md)).
- **Vblank-paced animation driver & pooled DWM thumbnail proxies:** single elevated-priority `DwmFlush` thread synchronized to monitor refresh rate (with optional `animations.refresh_rate` override), pooled DWM thumbnail proxies (`DwmProxyPool`, up to 8 recycled overlays) with batched `BeginDeferWindowPos`, two-phase opaque workspace slide transitions, and the `ease_in_quad` easing curve.
- **Synchronous dwindle tiling (`window_behavior.dwindle`):** alternates split direction synchronously before inserting each new tiling window (`horizontal` when `width >= height`, `vertical` otherwise) with an initial placement glide.
- **Dynamic & special workspaces:** adds `general.dynamic_workspaces` to create numbered workspaces on demand and prune empty ones, paired with `--next-empty-workspace` on `focus` and `move`. Adds a summonable scratchpad under `special_workspace:` toggled with `focus --special-workspace` and `move --special-workspace`.
- **Flashing-window urgency tracking (`HSHELL_FLASH`):** clears taskbar flashes so auto-hidden taskbars do not stay stuck open, exposes `WindowDto.isUrgent`, emits `window_urgency_changed`, clears urgency across a workspace on focus, and adds `focus --urgent-window` and `set-urgency`.
- **Move-only grab-and-move (`general.grab_and_move`):** `WH_MOUSE_LL` hook (`lwin`, `win`, or `alt`) leaving right/middle clicks and scroll untouched, immediate re-grab after release, `Escape` cancel, and modifier key-up masking so dragging does not open Start or Alt menus.
- **Split YAML configs (`include:`), unknown-key warnings & log privacy:** top-level `include:` YAML merging with duplicate-key errors naming both files, unknown-key warnings via `serde_ignored`, `WindowDto` title redaction in `Debug` output, and installer wiring to [ZeFork](https://github.com/zgndia/zefork).
- **Crash-safe cloak journal & Windows stability fixes:** journals WM-cloaked `{ hwnd, pid }` entries in `cloaked_windows.json` and recovers surviving matches on startup; fixes Windows `EventLoop::drop` stale `WM_QUIT` posting, disables process ghosting, tracks pending focus requests, hardens borderless fullscreen taskbar handling, and skips redundant DWM/border writes.
- **CI, security & release automation:** adds Windows `cargo test` (`208` workspace tests) and strict clippy checks, weekly Dependabot updates, `cargo-audit` security scanning, upstream drift tracking, pinned action SHAs, `SHA256SUMS.txt`, and build provenance attestations.

### Incorporated from upstream PR #1480 (`@turutupa`)

Nine GPL-3.0 commits ([`f89ad991`](https://github.com/zgndia/glazefork/commit/f89ad991) through [`4ebcd740`](https://github.com/zgndia/glazefork/commit/4ebcd740), December 2026) from [glzr-io/glazewm#1480](https://github.com/glzr-io/glazewm/pull/1480):

- **Accordion tiling layout:** `accordion` mode (`gaps.accordion_padding`, default `30px`), `workspaces[].tiling_layout`, `set-tiling-layout`, `toggle-tiling-layout`, `tiling_layout_changed` IPC event, DTO `tilingLayout`, and focus-order restacking.
- **Opt-in animation config & foundation:** `animations:` section (`window_move`, `fullscreen`, `accordion_focus`, `workspace_switch`, `window_focus`), five initial easing curves, and DPI adjustment tracking.
- **WM lifecycle, IPC & installer defaults:** uncloaking windows on `wm-exit` and in `glazefork-watcher`, upgrading `mio` so child processes do not inherit the IPC socket, IPC port env override, opt-in status bar installer default, and fixing `child_focus_order`.

## Features

| Feature | What you can do | Origin |
| --- | --- | --- |
| **Native window borders** | Render Direct2D + DirectComposition gradient borders with `ReverseSpiral`, `Fade`, `Glow`, `Shadow`, `Auto` corner radius, and per-window rules (`borders:`). | `zgndia`; renderer adapted from [`tacky-borders`](https://github.com/luke-you/tacky-borders) (MIT) |
| **Window animations** | Toggle `window_move`, `fullscreen`, `accordion_focus`, `workspace_switch`, and `window_focus` independently with vblank pacing and 6 easing curves. | [PR #1480](https://github.com/glzr-io/glazewm/pull/1480) (`@turutupa`) + `DwmFlush`/proxy engine (`zgndia`) |
| **Accordion & dwindle** | Stack windows in `accordion` mode with peeking siblings, or enable `window_behavior.dwindle` for synchronous aspect-ratio splitting. | Accordion: [PR #1480](https://github.com/glzr-io/glazewm/pull/1480); Dwindle: `zgndia` |
| **Dynamic & special workspaces** | Create numbered workspaces on demand with `--next-empty-workspace`, and toggle a scratchpad with `--special-workspace`. | `zgndia` |
| **Urgency tracking** | Capture `HSHELL_FLASH` alerts, jump straight to the flashing window via `focus --urgent-window`, or script states via `set-urgency`. | `zgndia` |
| **Grab-and-move** | Hold a modifier (`lwin`, `win`, or `alt`) and left-drag any shown window to move and re-tile on drop (`Escape` cancels). | `zgndia` |
| **Split YAML configs** | Break configuration across files with top-level `include:` and get startup warnings for unrecognized keys. | `zgndia` |
| **Crash-safe cloaking** | Recover stranded windows via `cloaked_windows.json` and the co-located `glazefork-watcher.exe` watchdog. | Watcher uncloak: [PR #1480](https://github.com/glzr-io/glazewm/pull/1480); Journal: `zgndia` |

<details>
<summary><b>Inherited features from glzr-io/glazewm</b></summary>

- Binary-tree tiling, floating, minimized, maximized, and fullscreen window states driven by keyboard shortcuts and binding modes.
- Multi-monitor workspace management with optional `bind_to_monitor`, `keep_alive`, and `display_name` metadata.
- Configurable `gaps` (`inner_gap`, `outer_gap`, `single_window_outer_gap`, `scale_with_dpi`).
- Window rules matching `window_process`, `window_class`, and `window_title` with `equals`, `includes`, `regex`, `not_equals`, and `not_regex`.
- Windows 11 colored borders, corner style overrides, title-bar hiding, and window opacity effects.
- Local WebSocket IPC server with CLI (`query`, `command`, `sub`, `unsub`) and optional [ZeFork](https://github.com/zgndia/zefork) integration.
- Focus-follows-cursor, cursor jumping, system tray controls, and pause toggle (`wm-toggle-pause`).

</details>

## Install

### Windows installers & portable ZIPs

Download the latest unsigned Windows release from [GlazeFork Releases](https://github.com/zgndia/glazefork/releases/latest):

| Package | x64 | ARM64 | Notes |
| :--- | :---: | :---: | :--- |
| Universal installer (`.exe`) | `glazefork-v*.exe` | `glazefork-v*.exe` | Includes optional [ZeFork](https://github.com/zgndia/zefork) |
| Standalone MSI | `standalone-glazefork-v*-x64.msi` | `standalone-glazefork-v*-arm64.msi` | GlazeFork only |
| Portable ZIP | `glazefork-v*-portable-x64.zip` | `glazefork-v*-portable-arm64.zip` | Keep `glazefork-watcher.exe` beside `glazefork.exe` |

Verify downloads against `SHA256SUMS.txt` or GitHub build provenance attestations (`gh attestation verify <file> --repo zgndia/glazefork`). Because builds are currently unsigned, Windows SmartScreen may show a prompt on first launch.

### Scoop

```powershell
scoop bucket add glazefork https://github.com/zgndia/scoop-glazefork
scoop install glazefork/glazefork
```

Before upgrading or switching instances, exit any running instance cleanly:

```powershell
glazefork command wm-exit
scoop update glazefork/glazefork
```

### Build from source

<details>
<summary><b>Build instructions (Rust nightly)</b></summary>

[`rust-toolchain.toml`](rust-toolchain.toml) pins **nightly** Rust (required for `#![feature(iterator_try_collect)]`). Omit `--features ui_access` unless signing binaries for UIAccess.

```powershell
git clone https://github.com/zgndia/glazefork.git
Set-Location glazefork

cargo +nightly build --release -p wm -p wm-watcher -p wm-cli --bin glazefork --bin glazefork-watcher --bin glazefork-cli
```

Copy `glazefork.exe`, `glazefork-watcher.exe`, and `glazefork-cli.exe` into the same directory and launch `glazefork.exe`.

</details>

> [!NOTE]
> Looking for upstream `glzr-io/glazewm` instead? Official installers and `winget` / `extras/glazewm` install upstream, not GlazeFork.

## Use

On first launch, GlazeFork writes a starter config from [`resources/assets/sample-config.yaml`](resources/assets/sample-config.yaml) to `%USERPROFILE%\.glazefork\config.yaml` (omitting ZeFork lines if neither ZeFork nor Zebar is installed). Override the config path with `--config` / `-c`:

```powershell
glazefork.exe start --config="C:\path\to\config.yaml"
```

Or set the `GLAZEFORK_CONFIG_PATH` environment variable (legacy `GLAZEWM_CONFIG_PATH` is also checked).

### Default keybindings

`Alt` is the default modifier. Key fork-specific commands:

- `Alt+H/J/K/L`: focus left/down/up/right; `Alt+Shift+H/J/K/L`: move window
- `Alt+1..9`: focus workspace; `Alt+Shift+1..9`: move window to workspace
- `Alt+Shift+R` / `Alt+Shift+E`: reload config / exit GlazeFork (`wm-exit`)
- See [`resources/assets/sample-config.yaml`](resources/assets/sample-config.yaml) for the full binding map and opt-in `animations:`, `borders:`, `dwindle:`, `dynamic_workspaces:`, `special_workspace:`, and `grab_and_move:` options.

## What to expect

**Drop-in legacy config support.** GlazeFork checks `~/.glazefork/config.yaml` first. If it does not exist and `~/.glzr/glazewm/config.yaml` does, GlazeFork loads the legacy file directly without moving or modifying it.

**Unsigned binaries and UIAccess.** Release builds are unsigned, so `ui_access` is disabled by default; `grab_and_move` and window management skip elevated (admin) windows unless you sign and build with `--features ui_access`.

**Co-located watchdog required.** Keep `glazefork-watcher.exe` in the same folder as `glazefork.exe` so windows are uncloaked if the WM exits unexpectedly.

### Limits

- Windows is the primary supported platform; macOS support is inherited and not actively tested in fork releases.
- Prebuilt GitHub Release assets cover Windows (`x64` and `arm64`, unsigned) only.
- `grab_and_move` cannot drag higher-privilege windows when running unelevated.

## Files and network

| What | Where |
| --- | --- |
| User config | `%USERPROFILE%\.glazefork\config.yaml` (fallback: `%USERPROFILE%\.glzr\glazewm\config.yaml`) |
| Error log | `<data_dir>\errors.log` |
| Cloak recovery journal | `<data_dir>\cloaked_windows.json` |
| Config env override | `GLAZEFORK_CONFIG_PATH` (fallback: `GLAZEWM_CONFIG_PATH`) |
| IPC port env override | `GLAZEFORK_IPC_PORT` (fallback: `GLAZEWM_IPC_PORT`, default `6123`) |

GlazeFork binds only a **local WebSocket IPC server** (`127.0.0.1:6123` by default) for CLI commands and status bars like [ZeFork](https://github.com/zgndia/zefork). It sends no telemetry and makes no outbound network requests.

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md) for dev workflow, compatibility rules, and crate architecture. Report security vulnerabilities privately via [SECURITY.md](SECURITY.md).

## Credits & Legal

- Upstream [`glzr-io/glazewm`](https://github.com/glzr-io/glazewm) (GPL-3.0) by Lars Berger and contributors.
- Foundation commits from [glzr-io/glazewm#1480](https://github.com/glzr-io/glazewm/pull/1480) (GPL-3.0) by Alberto Delgado (`@turutupa`).
- Direct2D/DirectComposition border renderer adapted from MIT-licensed [`luke-you/tacky-borders`](https://github.com/luke-you/tacky-borders) (`Copyright (c) 2024 luke-you`; see [`THIRD_PARTY_LICENSES.md`](THIRD_PARTY_LICENSES.md)).

Not affiliated with or endorsed by Glzr Software Pte. Ltd. Licensed under the [GNU General Public License v3.0](LICENSE.md).

<div align="center">
<br>

**GlazeFork** · *Maintained by zgndia · Companion to [ZeFork](https://github.com/zgndia/zefork)*

</div>
