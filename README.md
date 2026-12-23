<p align="center">
  <img src="resources/assets/icon.png" alt="GlazeWM icon" width="96" height="96">
</p>

<h1 align="center">GlazeWM (fork)</h1>

<p align="center">
  <strong>i3-style tiling window manager for Windows with animations and native borders.</strong><br>
  Windows (primary) · macOS (inherited) · GPL-3.0 · Fork of <a href="https://github.com/glzr-io/glazewm">glzr-io/glazewm</a>
</p>

---

This fork extends upstream [GlazeWM](https://github.com/glzr-io/glazewm) with a vblank-paced animation driver, native Direct2D + DirectComposition window borders (replacing standalone `tacky-borders`), accordion and dwindle tiling layouts, dynamic and special scratchpad workspaces, flashing-window urgency tracking, move-only grab-and-move, split YAML configs, and Windows stability fixes. It is configured in YAML, driven by keyboard shortcuts or local WebSocket IPC, and built from source with nightly Rust (no prebuilt fork releases are published yet).

![Tiled browser and two stacked terminals managed by GlazeWM with gaps and a focused window border](resources/assets/screenshot.jpg)

<details>
<summary><strong>Watch GlazeWM in action</strong></summary>

<br>

![GlazeWM animated window tiling, dwindle splits, and workspace slide transitions](resources/assets/demo.webp)

</details>

<p align="center">
  <a href="#changes-from-glzr-ioglazewm">Changes from upstream</a> ·
  <a href="#features">Features</a> ·
  <a href="#install">Install</a> ·
  <a href="#use">Use</a> ·
  <a href="#platform-support">Platform support</a> ·
  <a href="#what-to-expect">What to expect</a> ·
  <a href="#files-and-network">Files and network</a> ·
  <a href="#faq">FAQ</a> ·
  <a href="#troubleshooting">Troubleshooting</a>
</p>

## Changes from glzr-io/glazewm

All additions and fixes below live on `main` relative to upstream `glzr-io/glazewm` `main` (`5709ad0a`).

- **Native Direct2D/DirectComposition borders (`borders:`):** renders customizable animated gradient window border overlays directly inside GlazeWM (enabled by default with `ReverseSpiral`, focus `Fade`, `Glow`, `Shadow`, `Auto` corner radius, DPI scaling, and 14 default window exclusions — adapted from MIT-licensed `luke-you/tacky-borders`). Supports both `PascalCase` and `snake_case` YAML values, live-reloads on `wm-reload-config`, tears down cleanly on `wm-exit`, and coordinates with DWM proxy animations via O(1) lookup before falling back to external `tacky-borders`.
- **Opt-in animations & vblank-paced driver:** adds five independently toggled animations under `animations:` (`window_move`, `fullscreen`, `accordion_focus`, `workspace_switch`, and `window_focus`) plus `ease_in_quad`. Driven by a single higher-priority `DwmFlush` thread synchronized to each window's monitor refresh rate (with optional `animations.refresh_rate` capping) and pooled, mapped-and-cloaked DWM thumbnail proxy overlays (`DwmProxyPool`, up to 8 recycled overlays).
- **Acrylic-aware slides & smart suppression:** keeps GPU-composited proxy overlays for non-Acrylic windows while using direct `SWP_NOSIZE` slides for Acrylic windows (`DWMWA_SYSTEMBACKDROP_TYPE == 3`). Skips workspace slides on `hide_method: 'place_in_corner'`, display settings changes, empty/minimized-only sources, empty/fullscreen targets, and when leaving fullscreen.
- **Accordion & synchronous dwindle layouts:** adds an AeroSpace-style `accordion` layout with peeking edges controlled by `gaps.accordion_padding` (default `30px`), `workspaces[].tiling_layout`, `set-tiling-layout`, and `toggle-tiling-layout`. Adds `window_behavior.dwindle` to alternate split direction synchronously before inserting each new tiling window (`horizontal` when `width >= height`, `vertical` otherwise), with an initial placement glide animation.
- **Dynamic & special workspaces:** adds `general.dynamic_workspaces` to create numbered workspaces on demand and prune empty ones, paired with `--next-empty-workspace` on `focus` and `move`. Adds a summonable scratchpad under `special_workspace:` toggled with `focus --special-workspace` and `move --special-workspace`.
- **Urgency tracking & grab-and-move:** listens for Windows `HSHELL_FLASH` notifications, clears taskbar flashes so auto-hidden taskbars do not stay stuck open, exposes `WindowDto.isUrgent`, emits `window_urgency_changed`, clears urgency across all windows in a workspace when focusing that workspace, and adds `focus --urgent-window` and `set-urgency`. Adds move-only `general.grab_and_move` via a `WH_MOUSE_LL` hook that leaves right-click, middle-click, and scroll events untouched, allows immediate re-grab after release (canceling any active move animation and ordering start/finish events FIFO on the mover thread), skips higher-privilege windows, supports `Escape` cancel, and masks modifier release at key-up so dragging does not open the Start menu or Alt menu bar.
- **Split configs, IPC port, log privacy & paired Zebar fork:** adds top-level `include:` YAML merging with duplicate-key errors naming both files, unknown-key warnings via `serde_ignored` (allowing `include`, `window_layouts`, and `window_layouts.*`), `GLAZEWM_IPC_PORT` override for the WM and CLI, title redaction (`"<redacted>"`) in `WindowDto` `Debug` output, and unchecked-by-default Zebar install pointing at [zgndia/zebar](https://github.com/zgndia/zebar) in `resources/wix/bundle.wxs`, `resources/wix/bundle-theme.wxl`, and `resources/scripts/package.ps1`.
- **Windows stability & crash recovery:** journals WM-cloaked `{ hwnd, pid }` entries in `cloaked_windows.json` and restores surviving matches on startup before `populate()`; uncloaks cleanly on `wm-exit` and inside `glazewm-watcher` on a short-lived thread to avoid COM exit deadlocks; upgrades `mio` (`1.0.4` → `1.2.3`) so child processes do not inherit the IPC socket (`WSA_FLAG_NO_HANDLE_INHERIT`); calls `DisableProcessWindowsGhosting` at startup; omits `SWP_NOSENDCHANGING` in `DeferWindowPos` to prevent Windows 11 `HDWP` leaks; tracks pending focus requests (`1 s` expiry) to ignore stale OS focus echoes; clears transparency on exit only when GlazeWM applied it; and fixes borderless fullscreen gaps, corner mutations, taskbar confirmation deduplication, DPI flag clearing, accordion restacking flicker, and the `child_focus_order` iterator.
- **Redraw performance:** indexes focus order once per `redraw_containers` pass, hoists `has_tacky_borders()`, uses stack-formatted UTF-16 matching for `tacky-borders`, batches multi-overlay moves with `BeginDeferWindowPos`, skips redundant `SWP_FRAMECHANGED`/border/corner writes, and short-circuits animated move events before querying DWM frame bounds.

## Features

| Feature | What you can do |
| --- | --- |
| **Native window borders** | Render Direct2D + DirectComposition gradient borders with `ReverseSpiral`, `Fade`, `Glow`, `Shadow`, `Auto` corner radius, and per-window rules (`borders:`). |
| **Window animations** | Toggle `window_move`, `fullscreen`, `accordion_focus`, `workspace_switch`, and `window_focus` (`fade`, `glow`, or both) independently with vblank pacing and 6 easing curves. |
| **Accordion & dwindle** | Stack windows in `accordion` mode with peeking siblings, or enable `window_behavior.dwindle` for synchronous aspect-ratio splitting. |
| **Dynamic & special workspaces** | Create numbered workspaces on demand with `--next-empty-workspace`, and toggle a dedicated scratchpad with `--special-workspace`. |
| **Urgency tracking** | Capture Windows `HSHELL_FLASH` alerts, jump straight to the flashing window via `focus --urgent-window`, or script states via `set-urgency`. |
| **Grab-and-move** | Hold a modifier (`lwin`, `win`, or `alt`) and left-drag any shown tiling or floating window to move and re-tile it on drop (`Escape` cancels). |
| **Split YAML configs** | Break configuration across multiple files with top-level `include:` and get startup warnings for unrecognized keys. |
| **Crash-safe cloaking** | Recover windows stranded by a crash using `cloaked_windows.json` and the co-located `glazewm-watcher.exe` watchdog. |

<details>
<summary><b>Inherited features from glzr-io/glazewm</b></summary>

<br>

- Binary-tree tiling, floating, minimized, maximized, and fullscreen window states driven by keyboard shortcuts and binding modes.
- Multi-monitor workspace management with optional `bind_to_monitor`, `keep_alive`, and `display_name` metadata.
- Configurable `gaps` (`inner_gap`, `outer_gap`, `single_window_outer_gap`, `scale_with_dpi`).
- Window rules matching `window_process`, `window_class`, and `window_title` with `equals`, `includes`, `regex`, `not_equals`, and `not_regex`.
- Windows 11 colored borders, corner style overrides, title-bar hiding, and window opacity effects.
- Local WebSocket IPC server with CLI (`query`, `command`, `sub`, `unsub`) and optional [Zebar](https://github.com/zgndia/zebar) status-bar integration.
- Focus-follows-cursor, cursor jumping, system tray controls, and pause toggle (`wm-toggle-pause`).

</details>

## Install

This fork does not publish prebuilt installers under `zgndia/glazewm` yet. `rust-toolchain.toml` pins the **nightly** Rust toolchain (required for `#![feature(iterator_try_collect)]`).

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

> Want upstream `glzr-io/glazewm` instead? Prebuilt binaries and package managers (`winget install GlazeWM`, `choco install glazewm`, `scoop bucket add extras && scoop install extras/glazewm`, and [upstream Releases](https://github.com/glzr-io/glazewm/releases)) install **upstream**, not this fork.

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

- Layout defaults added in this fork: `alt+oem_comma` (`Alt + ,`) switches to `accordion` (toggling horizontal/vertical on repeat) and `alt+oem_question` (`Alt + /`) switches back to `tiles`.
- The cheatsheet shows `Alt + Drag` for `general.grab_and_move`; the code default for `modifier` is `lwin`, so set `modifier: "alt"` if you want `Alt + Drag`.

<details>
<summary><b>Fork configuration reference</b></summary>

<br>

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

<br>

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
| --- | :---: | :---: | :---: |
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

- **Nightly Rust build required:** no prebuilt releases are published on `zgndia/glazewm`; building requires `cargo +nightly`.
- **Co-located watcher binary:** `glazewm-watcher.exe` must remain in the same folder as `glazewm.exe`, or crash recovery falls back to startup journal recovery only.
- **Move-only `grab_and_move`:** dragging never resizes windows and skips higher-privilege (admin/UIAccess) windows that a standard-privilege WM process cannot move.
- **Flat `include:` structure:** included files cannot contain nested `include:` keys, self-includes, or duplicate entries, and duplicate non-mapping keys across files abort config loading.
- **`special_workspace.name` constraints:** cannot be empty, cannot collide with an entry in `workspaces`, and cannot be modified via `update-workspace-config`.
- **Translations:** `README_zh.md` still mirrors upstream `glzr-io/glazewm` and has not been updated for this fork.

## Files and network

| What | Where |
| --- | --- |
| User config | `%USERPROFILE%\.glzr\glazewm\config.yaml` (override via `--config` or `GLAZEWM_CONFIG_PATH`) |
| Error log | `%USERPROFILE%\.glzr\glazewm\errors.log` |
| Cloak crash-recovery journal | `%USERPROFILE%\.glzr\glazewm\cloaked_windows.json` |

GlazeWM connects to:

- **`127.0.0.1:6123` (loopback only):** local WebSocket IPC server used by `glazewm-cli.exe` and status bars such as Zebar (port overridable via `GLAZEWM_IPC_PORT`).

No outbound internet requests, update checks, or telemetry calls are made by the codebase.

## FAQ

<details>
<summary><b>How do I run GlazeWM on system startup?</b></summary>

<br>

Right-click the GlazeWM system tray icon and enable **Run on system startup**.

</details>

<details>
<summary><b>How do I get dwindle tiling or accordion layouts without external scripts?</b></summary>

<br>

Set `window_behavior.dwindle: true` for synchronous aspect-ratio splitting, and set `tiling_layout: "accordion"` on a workspace or bind `set-tiling-layout` / `toggle-tiling-layout` (`alt+oem_comma` and `alt+oem_question` in `sample-config.yaml`). External scripts using `window_layouts:` still work without unknown-key warnings.

</details>

<details>
<summary><b>What happens to hidden/cloaked windows if GlazeWM crashes?</b></summary>

<br>

If only `glazewm.exe` crashes, `glazewm-watcher.exe` uncloaks managed windows. If both processes are killed together, the next launch reads `%USERPROFILE%\.glzr\glazewm\cloaked_windows.json` and uncloaks any window whose HWND is still alive, matches the recorded PID, and is still cloaked.

</details>

<details>
<summary><b>How do I write a window rule for a specific app?</b></summary>

<br>

Inspect `window_process`, `window_class`, or `window_title` (for example with AutoHotkey Window Spy or WinLister) and add an entry under `window_rules:`:

```yaml
window_rules:
  - commands: ["set-floating"]
    match:
      - window_process: { equals: "Flow.Launcher" }
        window_title: { equals: "Settings" }
```

</details>

<details>
<summary><b>How do I temporarily pause GlazeWM keybindings?</b></summary>

<br>

Press `alt+shift+p` (`wm-toggle-pause` in `sample-config.yaml`) to suspend tiling, grab-and-move, and all other keybindings until pressed again.

</details>

## Troubleshooting

### GlazeWM exits or behaves unexpectedly

- Inspect `%USERPROFILE%\.glzr\glazewm\errors.log` for error-level output.
- Launch from a terminal with debug logging: `.\glazewm.exe start --verbose`.

### A window disappeared after a crash

- Relaunch `glazewm.exe` so startup recovery reads `%USERPROFILE%\.glzr\glazewm\cloaked_windows.json` and uncloaks matching windows before populating state.
- Ensure `glazewm-watcher.exe` is stored in the same directory as `glazewm.exe`.

### Port `6123` is already in use (`os error 10048`)

- Exit any existing instance with `glazewm-cli.exe command wm-exit`.
- When running a second test instance side by side, set `GLAZEWM_IPC_PORT` (for example `setx GLAZEWM_IPC_PORT 6124`) for both the WM and the CLI.

### Admin / higher-privilege windows do not tile or grab-and-move

- Windows UIPI blocks a non-elevated process from moving or hooking higher-privilege windows. `grab_and_move` intentionally caches and skips them. Run with a signed `ui_access` build only if you need to manage those windows.

### macOS refuses to start

- Grant Accessibility permission under **System Settings → Privacy & Security → Accessibility** and relaunch.

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md) for the codebase overview, container-tree diagram, and crate layout. Fork changes land directly on `main` (with `upstream` tracking `glzr-io/glazewm`).

- Pre-commit hook: `.githooks/pre-commit` runs `cargo fmt --check` on staged Rust files.
- CI checks (`.github/workflows/lint-check.yaml`):

  ```powershell
  cargo fmt --check
  cargo clippy --all-targets --all-features -- -D warnings
  cargo test --workspace --lib --bins --tests
  ```

## Credits & Legal

- Upstream project: [glzr-io/glazewm](https://github.com/glzr-io/glazewm) (core architecture, original `logo.svg`/`icon.png`, and upstream community at [discord.gg/ud6z3qjRvM](https://discord.gg/ud6z3qjRvM)).
- Optional status bar: [zgndia/zebar](https://github.com/zgndia/zebar) (fork of [glzr-io/zebar](https://github.com/glzr-io/zebar)).
- Native border renderer adapted from MIT-licensed [luke-you/tacky-borders](https://github.com/luke-you/tacky-borders).
- Fork maintained at [zgndia/glazewm](https://github.com/zgndia/glazewm).

Licensed under the [GNU GPLv3](LICENSE.md).

<div align="center">
<br>

**GlazeWM (fork)** · *vblank-paced animations, native Direct2D borders, and daily-driver refinements on Windows*

</div>
