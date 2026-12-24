<p align="center">
  <img src="resources/assets/icon.png" alt="GlazeWM icon" width="96" height="96">
</p>

<h1 align="center">GlazeWM (fork)</h1>

<p align="center">
  <strong>i3-style tiling window manager for Windows with animations and native borders.</strong><br>
  Windows (primary) · macOS (inherited) · GPL-3.0 · Fork of <a href="https://github.com/glzr-io/glazewm">glzr-io/glazewm</a>
</p>

<p align="center">
  <a href="https://github.com/zgndia/glazewm/releases/latest">
    <img src="https://img.shields.io/github/v/release/zgndia/glazewm?label=Install%20Latest&amp;style=for-the-badge&amp;color=5c8dff&amp;logo=windows" alt="Install latest GlazeWM release">
  </a>
  <a href="#scoop">
    <img src="https://img.shields.io/badge/Scoop-glzr%2Fglazewm-2b3446?style=for-the-badge" alt="Install via Scoop">
  </a>
</p>

---

This unofficial fork builds on upstream [GlazeWM](https://github.com/glzr-io/glazewm) and incorporates [PR #1480](https://github.com/glzr-io/glazewm/pull/1480) (accordion layout and opt-in animation foundations by Alberto Delgado / [`@turutupa`](https://github.com/turutupa)), then adds `zgndia`'s original features: a vblank-paced `DwmFlush` and DWM-proxy animation engine, native Direct2D + DirectComposition window borders (rendering pipeline adapted from MIT-licensed [tacky-borders](https://github.com/luke-you/tacky-borders)), synchronous dwindle tiling, dynamic and special scratchpad workspaces, flashing-window urgency tracking, move-only grab-and-move, split YAML configs, and Windows crash recovery and stability fixes. It is configured in YAML, controlled by keyboard shortcuts or local WebSocket IPC, and ships as prebuilt Windows installers, portable ZIPs, and a Scoop bucket (or can be built from source with nightly Rust).

![Tiled browser and two stacked terminals managed by GlazeWM with gaps and a focused window border](resources/assets/screenshot.jpg)

<details>
<summary><strong>Watch GlazeWM in action</strong></summary>

![GlazeWM animated window tiling, dwindle splits, and workspace slide transitions](resources/assets/demo.webp)

</details>

[Changes from upstream](#changes-from-glzr-ioglazewm) · [Features](#features) · [Install](#install) · [Use](#use) · [Platform support](#platform-support) · [What to expect](#what-to-expect) · [Files and network](#files-and-network) · [Contributing](#contributing) · [License & attribution](#license--attribution)

## Changes from glzr-io/glazewm

Modified by `zgndia` (December 2026) relative to upstream `glzr-io/glazewm` `main` ([`5709ad0a`](https://github.com/glzr-io/glazewm/commit/5709ad0a), 2026-04-08). Changes fall into two groups: original additions authored by `zgndia` and nine foundation commits incorporated from upstream [PR #1480](https://github.com/glzr-io/glazewm/pull/1480).

### Original additions by zgndia

- **Native Direct2D/DirectComposition borders (`borders:`):** integrated border manager, `PascalCase` + `snake_case` YAML config, live reload (`wm-reload-config`), clean exit teardown (`wm-exit`), O(1) DWM proxy coordination before falling back to external `tacky-borders`, and 14 default window exclusions — with the rendering pipeline, gradient animations (`ReverseSpiral`, `Fade`), and effects (`Glow`, `Shadow`) adapted from MIT-licensed [luke-you/tacky-borders](https://github.com/luke-you/tacky-borders) (`Copyright (c) 2024 luke-you`; see [`THIRD_PARTY_LICENSES.md`](THIRD_PARTY_LICENSES.md)).
- **Vblank-paced animation driver & pooled DWM thumbnail proxies:** replaces [PR #1480](https://github.com/glzr-io/glazewm/pull/1480)'s per-window `8 ms` timers with a single elevated-priority `DwmFlush` thread synchronized to each monitor's refresh rate (plus optional `animations.refresh_rate` override), pooled mapped-and-cloaked DWM thumbnail proxies (`DwmProxyPool`, up to 8 recycled overlays) with batched `BeginDeferWindowPos` updates and `HDWP` leak fixes, two-phase opaque workspace slide transitions (deferred focus drop until phase 2, Acrylic-aware direct `SWP_NOSIZE` slides vs proxy slides for non-Acrylic windows, smart suppression on `place_in_corner`, display changes, empty/minimized sources, empty/fullscreen targets, and leaving fullscreen), and the `ease_in_quad` easing curve.
- **Synchronous dwindle tiling (`window_behavior.dwindle`):** alternates split direction synchronously before inserting each new tiling window (`horizontal` when `width >= height`, `vertical` otherwise) with an initial placement glide animation.
- **Dynamic & special workspaces:** adds `general.dynamic_workspaces` to create numbered workspaces on demand and prune empty ones, paired with `--next-empty-workspace` on `focus` and `move`. Adds a summonable scratchpad under `special_workspace:` toggled with `focus --special-workspace` and `move --special-workspace`.
- **Flashing-window urgency tracking (`HSHELL_FLASH`):** listens for Windows `HSHELL_FLASH` notifications, clears taskbar flashes so auto-hidden taskbars do not stay stuck open, exposes `WindowDto.isUrgent`, emits `window_urgency_changed`, clears urgency across all windows in a workspace when focusing that workspace, and adds `focus --urgent-window` and `set-urgency`.
- **Move-only grab-and-move (`general.grab_and_move`):** adds a `WH_MOUSE_LL` hook (`lwin`, `win`, or `alt`) that leaves right-click, middle-click, and scroll events untouched, allows immediate re-grab after release (canceling any active move animation and ordering start/finish events FIFO on the mover thread), skips higher-privilege windows, supports `Escape` cancel, and masks modifier release at key-up so dragging does not open the Start menu or Alt menu bar.
- **Split YAML configs (`include:`), unknown-key warnings, log privacy & Zebar fork wiring:** adds top-level `include:` YAML merging with duplicate-key errors naming both files, unknown-key warnings via `serde_ignored` (allowing `include`, `window_layouts`, and `window_layouts.*`), `WindowDto` title redaction (`"<redacted>"`) in `Debug` output, and points `resources/wix/bundle-theme.wxl` and `resources/scripts/package.ps1` to [zgndia/zebar](https://github.com/zgndia/zebar).
- **Crash-safe cloak journal, Windows stability & redraw performance:** journals WM-cloaked `{ hwnd, pid }` entries in `cloaked_windows.json` and recovers surviving matches on startup before `populate()`; disables Windows process ghosting (`DisableProcessWindowsGhosting`) at startup, initializes `ITaskbarList2` safely, tracks pending focus requests (`1 s` expiry) to ignore stale OS focus echoes, hardens z-order/owned/embedded window handling, fixes borderless fullscreen gaps and square corners without mutating untouched windows, clears exit transparency only when applied by GlazeWM, deduplicates fullscreen taskbar confirmation, indexes focus order once per redraw pass, hoists `has_tacky_borders()` with stack-formatted UTF-16 matching, skips redundant `SWP_FRAMECHANGED`/border/corner writes, and short-circuits animated move events before querying DWM frame bounds.

### Incorporated from upstream [PR #1480](https://github.com/glzr-io/glazewm/pull/1480) (Alberto Delgado / [`@turutupa`](https://github.com/turutupa))

Nine GPL-3.0 commits ([`f89ad991`](https://github.com/zgndia/glazewm/commit/f89ad991) through [`4ebcd740`](https://github.com/zgndia/glazewm/commit/4ebcd740), December 2026) incorporated from [glzr-io/glazewm#1480](https://github.com/glzr-io/glazewm/pull/1480):

- **Accordion tiling layout:** `accordion` mode with peeking edges (`gaps.accordion_padding`, default `30px`), `workspaces[].tiling_layout`, `set-tiling-layout`, `toggle-tiling-layout`, `tiling_layout_changed` IPC event, DTO `tilingLayout`, and focus-order window restacking to prevent accordion flicker.
- **Opt-in animation config & foundation:** `animations:` config section (`window_move`, `fullscreen`, `accordion_focus`, `workspace_switch`, `window_focus`), five initial easing curves (`linear`, `ease_out_quad`, `ease_out_cubic`, `ease_in_out_cubic`, `ease_out_back`), and clearing pending DPI adjustment marks once applied.
- **WM lifecycle, IPC & installer defaults:** uncloaking windows on `wm-exit` and on a short-lived thread in `glazewm-watcher` to avoid COM exit deadlocks, upgrading `mio` (`1.0.4` → `1.2.3`) so child processes do not inherit the IPC socket (`WSA_FLAG_NO_HANDLE_INHERIT`), `GLAZEWM_IPC_PORT` override, opt-in Zebar installer default (`resources/wix/bundle.wxs` and conditional first-run config), and fixing `child_focus_order` repeating its first child.

## Features

| Feature | What you can do | Origin |
| --- | --- | --- |
| **Native window borders** | Render Direct2D + DirectComposition gradient borders with `ReverseSpiral`, `Fade`, `Glow`, `Shadow`, `Auto` corner radius, and per-window rules (`borders:`). | `zgndia`; renderer adapted from [`tacky-borders`](https://github.com/luke-you/tacky-borders) (MIT) |
| **Window animations** | Toggle `window_move`, `fullscreen`, `accordion_focus`, `workspace_switch`, and `window_focus` (`fade`, `glow`, or both) independently with vblank pacing and 6 easing curves. | [PR #1480](https://github.com/glzr-io/glazewm/pull/1480) (`@turutupa`) + `DwmFlush`/proxy engine (`zgndia`) |
| **Accordion & dwindle** | Stack windows in `accordion` mode with peeking siblings, or enable `window_behavior.dwindle` for synchronous aspect-ratio splitting. | Accordion: [PR #1480](https://github.com/glzr-io/glazewm/pull/1480) (`@turutupa`); Dwindle: `zgndia` |
| **Dynamic & special workspaces** | Create numbered workspaces on demand with `--next-empty-workspace`, and toggle a dedicated scratchpad with `--special-workspace`. | `zgndia` |
| **Urgency tracking** | Capture Windows `HSHELL_FLASH` alerts, jump straight to the flashing window via `focus --urgent-window`, or script states via `set-urgency`. | `zgndia` |
| **Grab-and-move** | Hold a modifier (`lwin`, `win`, or `alt`) and left-drag any shown tiling or floating window to move and re-tile it on drop (`Escape` cancels). | `zgndia` |
| **Split YAML configs** | Break configuration across multiple files with top-level `include:` and get startup warnings for unrecognized keys. | `zgndia` |
| **Crash-safe cloaking** | Recover windows stranded by a crash using `cloaked_windows.json` and the co-located `glazewm-watcher.exe` watchdog. | Watcher uncloak: [PR #1480](https://github.com/glzr-io/glazewm/pull/1480) (`@turutupa`); Journal recovery: `zgndia` |

<details>
<summary><b>Inherited features from glzr-io/glazewm</b></summary>

- Binary-tree tiling, floating, minimized, maximized, and fullscreen window states driven by keyboard shortcuts and binding modes.
- Multi-monitor workspace management with optional `bind_to_monitor`, `keep_alive`, and `display_name` metadata.
- Configurable `gaps` (`inner_gap`, `outer_gap`, `single_window_outer_gap`, `scale_with_dpi`).
- Window rules matching `window_process`, `window_class`, and `window_title` with `equals`, `includes`, `regex`, `not_equals`, and `not_regex`.
- Windows 11 colored borders, corner style overrides, title-bar hiding, and window opacity effects.
- Local WebSocket IPC server with CLI (`query`, `command`, `sub`, `unsub`) and optional [Zebar](https://github.com/zgndia/zebar) status-bar integration.
- Focus-follows-cursor, cursor jumping, system tray controls, and pause toggle (`wm-toggle-pause`).

</details>

## Install

### Windows installer or portable ZIP

Download the latest unsigned Windows release from [zgndia/glazewm Releases](https://github.com/zgndia/glazewm/releases/latest):

- **Universal installer (`glazewm-v*.exe`):** installs GlazeWM with optional [`zgndia/zebar`](https://github.com/zgndia/zebar).
- **Standalone MSI (`standalone-glazewm-v*-{x64,arm64}.msi`):** installs GlazeWM only.
- **Portable ZIP (`glazewm-v*-portable-{x64,arm64}.zip`):** extract anywhere, keeping `glazewm-watcher.exe` in the same folder as `glazewm.exe`.
- Verify downloads against the attached `SHA256SUMS.txt`. Because builds are currently unsigned, Windows SmartScreen may show a prompt on first run.

Existing `%USERPROFILE%\.glzr\glazewm\config.yaml` files work as-is. Before upgrading or switching between this fork and upstream, exit any running instance cleanly:

```powershell
glazewm command wm-exit
```

### Scoop

```powershell
scoop bucket add glzr https://github.com/zgndia/scoop-glzr
scoop install glzr/glazewm
```

To upgrade later, exit GlazeWM (`glazewm command wm-exit`) and run `scoop update glzr/glazewm`.

### Build from source

[`rust-toolchain.toml`](rust-toolchain.toml) pins the **nightly** Rust toolchain (required for `#![feature(iterator_try_collect)]`).

1. Clone the fork and build the three Windows binaries:

   ```powershell
   git clone https://github.com/zgndia/glazewm.git
   Set-Location glazewm

   cargo +nightly build --release -p wm -p wm-watcher -p wm-cli --bin glazewm --bin glazewm-watcher --bin glazewm-cli
   ```

   *(Omit `--features ui_access` unless you are signing the binary for UIAccess.)*

2. Copy all three executables into an install directory of your choice (`<install-dir>`), keeping `glazewm-watcher.exe` in the **same directory** as `glazewm.exe` (resolved relative to `glazewm.exe`):

   - `target\release\glazewm.exe`
   - `target\release\glazewm-watcher.exe`
   - `target\release\glazewm-cli.exe`

3. Launch `<install-dir>\glazewm.exe`. To upgrade a running instance, exit cleanly before replacing the binaries:

   ```powershell
   <install-dir>\glazewm-cli.exe command wm-exit
   # Replace binaries in <install-dir>, then relaunch:
   Start-Process -FilePath "<install-dir>\glazewm.exe"
   ```

> [!NOTE]
> Want upstream `glzr-io/glazewm` instead? Prebuilt binaries and package managers (`winget install GlazeWM`, `choco install glazewm`, `scoop bucket add extras; scoop install extras/glazewm`, and [upstream Releases](https://github.com/glzr-io/glazewm/releases)) install **upstream**, not this fork.

## Use

On first launch, GlazeWM writes a starter config from [`resources/assets/sample-config.yaml`](resources/assets/sample-config.yaml) to `%USERPROFILE%\.glzr\glazewm\config.yaml` (omitting Zebar lines if Zebar is not installed). Override the path with `--config` / `-c`:

```powershell
.\glazewm.exe start --config="C:\path\to\config.yaml"
```

or with the `GLAZEWM_CONFIG_PATH` environment variable:

```powershell
setx GLAZEWM_CONFIG_PATH "C:\path\to\config.yaml"
```

### Default keybindings

The cheatsheet below covers the default `sample-config.yaml` bindings and tags fork-only commands with `FORK`:

![GlazeWM commands and default keybindings cheatsheet](resources/assets/cheatsheet.png)

- Layout defaults added in this fork: <kbd>Alt</kbd>+<kbd>,</kbd> (`alt+oem_comma`) switches to `accordion` (toggling horizontal/vertical on repeat) and <kbd>Alt</kbd>+<kbd>/</kbd> (`alt+oem_question`) switches back to `tiles`.
- Pause toggle: <kbd>Alt</kbd>+<kbd>Shift</kbd>+<kbd>P</kbd> (`wm-toggle-pause`) suspends tiling, grab-and-move, and keybindings until pressed again.
- The cheatsheet labels `general.grab_and_move` as <kbd>Alt</kbd>+Drag; the code default for `modifier` is `lwin`, so set `modifier: "alt"` if you want <kbd>Alt</kbd>+Drag.

<details>
<summary><b>Fork configuration reference</b></summary>

Only keys added or changed by this fork are listed below. See [`resources/assets/sample-config.yaml`](resources/assets/sample-config.yaml) for the full default file.

```yaml
# Split config files (top-level only; relative to the main config directory).
include:
  - "keybindings.yaml"
  - "animations.yaml"

general:
  # Create numbered workspaces on demand and remove dynamic ones once empty.
  dynamic_workspaces: false

  # Move-only left-drag anywhere on a shown tiling or floating window.
  # Escape cancels and restores the original position.
  grab_and_move:
    enabled: false
    # Code default: 'lwin'. Allowed: 'lwin', 'win', 'alt'.
    modifier: "alt"

gaps:
  # How far hidden siblings peek out in an accordion layout.
  accordion_padding: "30px"

workspaces:
  - name: "1"
    # Optional initial layout: 'tiles' (default) or 'accordion'.
    # Applies only when the workspace is created.
    tiling_layout: "tiles"

# Summonable scratchpad workspace. `name` must be non-empty and unique.
special_workspace:
  name: "special"
  display_name: null
  tiling_layout: null # defaults to 'tiles'

window_behavior:
  # Alternate tiling direction synchronously before each new tiling window
  # ('horizontal' when width >= height, 'vertical' when height > width).
  dwindle: false

# Native Direct2D + DirectComposition borders (Windows-only, enabled by default).
# Values accept PascalCase or snake_case (e.g. 'ReverseSpiral' / 'reverse_spiral').
borders:
  enabled: true
  border_width: 2
  border_offset: -1
  border_radius: "Auto" # 'Auto', 'Square', 'Round', 'RoundSmall', or px number
  border_z_order: "AboveWindow" # 'AboveWindow' or 'BelowWindow'
  follow_native_border: true
  initialize_delay: 80
  unminimize_delay: 80
  active_color:
    colors: ["#8dbcff", "#6a95e8"]
    direction: "45deg"
  inactive_color:
    colors: ["#3a4258", "#2a3042"]
    direction:
      start: [0.0, 1.0]
      end: [1.0, 0.0]
  animations:
    enabled: true
    fps: 60
    active:
      - type: "ReverseSpiral"
        duration: 4000
        easing: "Linear"
      - type: "Fade"
        duration: 220
        easing: "EaseInOutQuad"
    inactive:
      - type: "Fade"
        duration: 220
        easing: "EaseInOutQuad"
  effects:
    enabled: true
    active:
      - type: "Glow"
        blur: 4.0
        spread: 0.0
        opacity: 0.35
      - type: "Shadow"
        blur: 2.0
        spread: 0.0
        opacity: 0.2
        translation: { x: 0, y: 2 }
    inactive: []
  window_rules: [] # Defaults exclude shell windows, zebar, glazewm, PowerToys, etc.

# Windows-only; all animations default to enabled: false.
# Easing values: 'linear', 'ease_in_quad', 'ease_out_quad',
# 'ease_out_cubic', 'ease_in_out_cubic', 'ease_out_back'.
animations:
  # Optional target Hz (values <= 0 are rejected; null matches monitor Hz).
  refresh_rate: null

  window_move:
    enabled: false
    duration_ms: 150
    easing: "ease_out_cubic"

  fullscreen:
    enabled: false
    duration_ms: 150
    easing: "ease_out_cubic"

  accordion_focus:
    enabled: false
    style: "fade" # 'fade' or 'slide'
    duration_ms: 150
    easing: "ease_out_quad"
    fade_from: "60%"

  workspace_switch:
    enabled: false
    duration_ms: 150
    easing: "ease_out_cubic"
    accordion_stagger_ms: 200

  window_focus:
    enabled: false
    effects: ["fade"] # 'fade', 'glow' (Windows 11), or ['fade', 'glow']
    duration_ms: 150
    easing: "ease_out_quad"
    fade_from: "60%"
    glow_color: "#ffffff"
```

- **Environment variable `GLAZEWM_IPC_PORT`:** overrides the default local TCP port (`6123`) for both the WM and CLI. Empty, non-numeric, `0`, negative, or `> 65535` values log a warning and fall back to `6123`.
- **Unknown keys:** ignored keys log a warning listing dotted paths. `include`, `window_layouts`, and `window_layouts.*` are allowed without warnings.

</details>

<details>
<summary><b>CLI &amp; IPC additions vs upstream</b></summary>

Top-level CLI subcommands (`glazewm.exe` or `glazewm-cli.exe`): `start` (`-c`/`--config`, `-v`/`--verbose`, `-q`/`--quiet`), `query` (`q`), `command` (`c`, optional `--id <UUID>`), `sub` (`-e`/`--events`), and `unsub` (`--id`).

| Command / Flag | Behavior |
| --- | --- |
| `set-tiling-layout <LAYOUTS>...` | Applies the first layout/direction not matching current state: `tiles`, `accordion`, `horizontal`, `vertical`, `h_tiles`, `v_tiles`, `h_accordion`, `v_accordion`. |
| `toggle-tiling-layout` | Toggles the focused container's parent between `tiles` and `accordion`. |
| `focus --next-empty-workspace` | Focuses an empty non-special workspace on the current monitor, else the next inactive configured workspace, else an empty non-special workspace on another monitor, else creates the next dynamic numeric workspace if enabled. |
| `move --next-empty-workspace` | Moves the subject window using the same target resolution. |
| `focus --special-workspace` | Summons the special scratchpad to the focused monitor, or returns to the previous workspace if already focused. |
| `move --special-workspace` | Moves the subject window into the special workspace, or back out to the previous workspace without changing focus. |
| `focus --urgent-window` | Focuses the most recently urgent window, switching to its workspace if hidden. |
| `set-urgency [--urgent <true\|false>]` | Marks the subject window urgent (default `true`) or clears urgency (`false`). Skips focused windows and debounces repeat broadcasts for `3 s`. |

- **New subscribable IPC events (`sub --events`):** `tiling_layout_changed` (`{ directionContainer, newTilingLayout }`) and `window_urgency_changed` (`{ updatedWindow, workspaceName }`).
- **New DTO fields (`camelCase`):** `WindowDto.isUrgent`, `WorkspaceDto.tilingLayout`, `WorkspaceDto.isSpecial`, and `SplitContainerDto.tilingLayout`.
- `update-workspace-config` preserves `tiling_layout` and returns an error when targeted at the special workspace.

</details>

## Platform support

| Capability | Windows 11 | Windows 10 | macOS |
| :--- | :---: | :---: | :---: |
| Core tiling, workspaces, IPC, rules | ✓ | ✓ | ~ [^1] |
| Animations & `DwmFlush` driver | ✓ | ✓ | ✗ |
| Native Direct2D/DComp borders (`borders:`) | ✓ | ✓ | ✗ |
| `window_focus` `glow` & `window_effects` `border` / `corner_style` | ✓ | ✗ [^2] | ✗ |
| `grab_and_move` (`WH_MOUSE_LL`) | ✓ | ✓ | ✗ |
| `HSHELL_FLASH` urgency tracking | ✓ | ✓ | ✗ |
| `hide_method: cloak` & `glazewm-watcher` | ✓ | ✓ | ✗ [^1] |
| Split configs (`include:`), accordion, dwindle, special & dynamic workspaces | ✓ | ✓ | ~ [^1] |

[^1]: macOS support is inherited from upstream `glzr-io/glazewm` and forces `hide_method: place_in_corner`. Fork changes are developed and verified on Windows.
[^2]: DWM border color and rounded-corner APIs used by `border`, `corner_style`, and the `glow` focus effect require Windows 11.

## What to expect

**All animations are off by default.** Upgrading to this fork keeps instant window moves, resizes, and workspace switches until you explicitly set `enabled: true` under `animations:` and reload the config (`wm-reload-config`).

**Workspace slides skip cases that look broken or stall rendering.** Transitions are suppressed when `hide_method` is `place_in_corner`, during display settings changes, when leaving an empty or minimized-only workspace, when entering an empty or fullscreen workspace, and when leaving fullscreen. Non-Acrylic windows use pooled DWM thumbnail proxies; Acrylic windows slide directly with `SWP_NOSIZE` to avoid UI-thread stalls.

**Cloaked windows are tracked for crash recovery.** On normal exit (`wm-exit`) or if `glazewm.exe` terminates while `glazewm-watcher.exe` is alive, windows are uncloaked automatically. If both processes are killed together, the next launch reads `cloaked_windows.json` and uncloaks only windows that are still alive, still owned by the recorded PID, and still cloaked.

### Limits

- **Unsigned Windows prebuilts / nightly source builds:** prebuilt releases target Windows (`x64`/`arm64`, unsigned with `SHA256SUMS.txt` and `ui_access` disabled); building from source requires `cargo +nightly`.
- **Co-located watcher binary:** `glazewm-watcher.exe` must remain in the same folder as `glazewm.exe`, or crash recovery falls back to startup journal recovery only.
- **Move-only `grab_and_move`:** dragging never resizes windows and skips higher-privilege (admin/UIAccess) windows that a standard-privilege WM process cannot move.
- **Flat `include:` structure:** included files cannot contain nested `include:` keys, self-includes, or duplicate entries, and duplicate non-mapping keys across files abort config loading.
- **`special_workspace.name` constraints:** cannot be empty, cannot collide with an entry in `workspaces`, and cannot be modified via `update-workspace-config`.
- **Translations:** `README_zh.md` still mirrors upstream `glzr-io/glazewm` and has not been updated for this fork.

## Files and network

| What | Where |
| --- | --- |
| User config | `%USERPROFILE%\.glzr\glazewm\config.yaml` (override via `--config` or `GLAZEWM_CONFIG_PATH`) |
| Error log | `%USERPROFILE%\.glzr\glazewm\errors.log` (run `glazewm.exe start --verbose` for debug logs) |
| Cloak crash-recovery journal | `%USERPROFILE%\.glzr\glazewm\cloaked_windows.json` |

GlazeWM connects to:

- **`127.0.0.1:6123` (loopback only):** local WebSocket IPC server used by `glazewm-cli.exe` and status bars such as Zebar (port overridable via `GLAZEWM_IPC_PORT`).

No outbound internet requests, update checks, or telemetry calls are made by the codebase.

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md) for the codebase overview, container-tree diagram, and crate layout. Fork changes land directly on `main` (with `upstream` tracking `glzr-io/glazewm`).

- Pre-commit hook: [`.githooks/pre-commit`](.githooks/pre-commit) runs `cargo fmt --check` on staged Rust files.
- CI lint checks ([`.github/workflows/lint-check.yaml`](.github/workflows/lint-check.yaml)):

  ```powershell
  cargo fmt --check
  cargo clippy --all-targets --all-features -- -D warnings
  ```

- Workspace tests:

  ```powershell
  cargo test --workspace --lib --bins --tests
  ```

## License & Attribution

- **Upstream attribution:** Derivative work based on [glzr-io/glazewm](https://github.com/glzr-io/glazewm) (Glzr Software Pte. Ltd., Lars Berger, and upstream GlazeWM contributors; base commit [`5709ad0a`](https://github.com/glzr-io/glazewm/commit/5709ad0a), 2026-04-08; upstream community at [discord.gg/ud6z3qjRvM](https://discord.gg/ud6z3qjRvM)). This is an unofficial fork maintained at [zgndia/glazewm](https://github.com/zgndia/glazewm) and is not affiliated with or endorsed by Glzr Software Pte. Ltd.
- **Community PR attribution:** Incorporates nine commits from [glzr-io/glazewm#1480](https://github.com/glzr-io/glazewm/pull/1480) by Alberto Delgado ([`@turutupa`](https://github.com/turutupa), December 2026, GPL-3.0).
- **Third-party adapted code:** Native border rendering pipeline adapted from MIT-licensed [luke-you/tacky-borders](https://github.com/luke-you/tacky-borders) (`Copyright (c) 2024 luke-you`). Full copyright and MIT permission notice are preserved in [`THIRD_PARTY_LICENSES.md`](THIRD_PARTY_LICENSES.md).
- **Companion fork:** Optional status bar paired with [zgndia/zebar](https://github.com/zgndia/zebar) (fork of [glzr-io/zebar](https://github.com/glzr-io/zebar)).
- **GPL-3.0 compliance & modification notice:** Modified by `zgndia` (December 2026). The unmodified GNU General Public License v3.0 text is preserved in [`LICENSE.md`](LICENSE.md). The entire fork — including all original additions, incorporated GPL-3.0 commits, and adapted MIT-licensed border code — is licensed as a whole under the [GNU General Public License v3.0](LICENSE.md). Any redistribution of source or compiled binaries must retain [`LICENSE.md`](LICENSE.md) and [`THIRD_PARTY_LICENSES.md`](THIRD_PARTY_LICENSES.md) and provide corresponding source code under GPL-3.0.

<div align="center">
<br>

**GlazeWM (fork)** · *vblank-paced animations, native Direct2D borders, and daily-driver refinements on Windows*

</div>
