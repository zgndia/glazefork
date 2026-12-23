<div align="center">

> Fork of [`glzr-io/glazewm`](https://github.com/glzr-io/glazewm) (`main` @ `5709ad0a`) — branch `custom/animated` (47 commits ahead of upstream).

  <br>
  <img src="./resources/assets/logo.svg" width="230" alt="GlazeWM logo" />
  <br>

# GlazeWM (`zgndia` Fork)

**A tiling window manager for Windows inspired by i3wm — extended with vblank-paced animations, accordion and dwindle layouts, dynamic and special workspaces, urgency tracking, grab-and-move, split configs, and Windows stability fixes.**

[Changes vs Upstream](#changes-vs-upstream) •
[Building & Installation](#building--installation) •
[Default Keybindings](#default-keybindings) •
[Config Documentation](#config-documentation) •
[CLI & IPC Reference](#cli--ipc-reference) •
[FAQ](#faq)

![Demo video][demo-video]

</div>

This fork builds on upstream [GlazeWM](https://github.com/glzr-io/glazewm) (GPL-3). All core architecture, original assets (`logo.svg`, `demo.webp`, `cheatsheet.png`), and optional [Zebar](https://github.com/glzr-io/zebar) integration come from upstream.

> Note: `README_zh.md` still reflects upstream `glzr-io/glazewm` and has not been rewritten for this fork.

---

## Changes vs Upstream

Everything below summarizes the 47 commits on `custom/animated` relative to upstream `glzr-io/glazewm` `main` (`5709ad0a`).

### Animations & Visual Transitions

- **Opt-in window animations (`animations:`):** five independently toggled animations — `window_move`, `fullscreen`, `accordion_focus` (`fade` or `slide`), `workspace_switch` (two-phase opaque slide transition), and `window_focus` (`fade`, `glow`, or both). All default to `enabled: false`.
- **Vblank-paced animation driver:** driven by a single elevated-priority (`THREAD_PRIORITY_ABOVE_NORMAL`) `DwmFlush` thread synchronized to the display refresh rate, with dynamic per-window monitor refresh-rate pacing, dynamic command coalescing and fallback sleep scaling, and optional `animations.refresh_rate` capping.
- **Pooled DWM thumbnail proxy overlays:** GPU-composited resize and workspace slide overlays (`DwmProxyPool`, up to 8 recycled overlays) with rounded borders (`DWMWA_BORDER_COLOR`), mirrored dark-mode shadows (`DWMWA_USE_IMMERSIVE_DARK_MODE`), and `tacky-borders` hide/restore coordination.
- **Extra easing curve:** adds `ease_in_quad` alongside `linear`, `ease_out_quad`, `ease_out_cubic`, `ease_in_out_cubic`, and `ease_out_back`.
- **Smart suppression guards:** workspace slides are skipped with `hide_method: 'place_in_corner'`, on display settings changes, when leaving empty or minimized-only workspaces, when entering empty or fullscreen workspaces, and when leaving explicit or borderless fullscreen.

### Layouts & Tiling

- **Accordion tiling layout:** AeroSpace-style stacked windows for workspaces and split containers, with hidden siblings peeking out by `gaps.accordion_padding` (default `30px`). Controlled via workspace `tiling_layout`, `set-tiling-layout`, and `toggle-tiling-layout`.
- **Native synchronous dwindle tiling (`window_behavior.dwindle`):** alternates tiling direction synchronously before inserting each new tiling window (`horizontal` when `width >= height`, `vertical` when `height > width`) so rapid window launches alternate cleanly without racing external scripts. Includes initial placement glide animation for newly managed windows.

### Workspaces & Window Management

- **Dynamic workspaces (`general.dynamic_workspaces`):** creates numbered workspaces on demand beyond those declared in `workspaces` and removes dynamic ones once empty. Pairs with `--next-empty-workspace` on `focus` and `move`.
- **Special scratchpad workspace (`special_workspace:`):** summonable scratchpad workspace toggled with `focus --special-workspace` and `move --special-workspace`, preserving `recent_workspace`. Exposed via `WorkspaceDto.isSpecial`.
- **Flashing-window urgency tracking:** tracks Windows `HSHELL_FLASH` shell hook notifications, clears the taskbar flash to prevent auto-hidden taskbars from staying stuck open, exposes `WindowDto.isUrgent`, broadcasts `window_urgency_changed`, and adds `focus --urgent-window` and `set-urgency`.
- **Move-only grab-and-move (`general.grab_and_move`):** hold `lwin` (default), `win`, or `alt` and left-drag anywhere on a shown tiling or floating window to move and re-tile it on drop. `Escape` cancels and restores the original position. Uses a single `WH_MOUSE_LL` hook that passes right-click, middle-click, and scroll wheel events through untouched, skips higher-privilege windows it cannot move, and masks modifier release at both press and key-up so dragging does not open the Start menu or Alt menu bar.

### Configuration & IPC

- **Split config files (`include:`):** top-level list of YAML files merged key by key across sections, with duplicate-key errors naming both files, self-include/duplicate-entry/nested-include rejection, and validation for `special_workspace.name`.
- **Unknown-key warnings:** logs ignored unknown config keys via `serde_ignored` while explicitly allowing `include` and `window_layouts` (plus `window_layouts.*`, for external auto-layout tooling).
- **Custom IPC port (`GLAZEWM_IPC_PORT`):** overrides the default TCP IPC port (`6123`) for both the WM and CLI.
- **Privacy in logs:** `WindowDto`'s `Debug` implementation redacts `title` as `"<redacted>"` (IPC JSON payloads still include `title`).
- **Opt-in Zebar installer:** `resources/wix/bundle.wxs` sets `Custom_InstallZebar` to `0` (unchecked by default) and fixes operator precedence in the x64 `InstallCondition` so Zebar is no longer force-installed when unchecked.

### Performance Improvements

- **Shared `DwmFlush` thread & local driver state:** replaces per-window `8 ms` tokio intervals with one elevated-priority thread; animation entries are pushed/removed via commands with reused command/token buffers instead of locking shared state every vblank.
- **Mapped/cloaked proxy pool:** keeps recycled DWM proxy overlays mapped and hidden via `DWMWA_CLOAK` instead of toggling `SW_HIDE`/`SWP_SHOWWINDOW`, skips message pumping when no proxies are active, tracks visibility to avoid redundant writes, batches multi-overlay moves with `BeginDeferWindowPos`, sends selective `DWM_TNP_*` flags, and throttles `tacky-borders` retries.
- **Acrylic-aware workspace slides:** keeps DWM thumbnail proxy slides for non-Acrylic windows and restricts direct `SWP_NOSIZE` slides to Acrylic windows (`DWMWA_SYSTEMBACKDROP_TYPE == 3`) to avoid Electron and UI-thread stalls.
- **Allocation-free `tacky-borders` matching:** formats the HWND hex suffix on the stack and compares directly against the UTF-16 `GetWindowTextW` buffer.
- **Redraw pass optimizations:** indexes focus order once per `redraw_containers` pass; hoists `has_tacky_borders()` once per redraw; skips redundant `SWP_FRAMECHANGED`, no-op `SetWindowPos`, and matching `corner_style` updates; uses `SWP_NOSIZE` for position-only non-proxy slides; short-circuits animated move events before querying DWM frame bounds.

### Stability, Crash Recovery & Bug Fixes

- **Cloak crash-recovery journal:** atomically persists `{ hwnd, pid }` of WM-cloaked windows to `%USERPROFILE%\.glzr\glazewm\cloaked_windows.json`. On startup (before `populate()`), restores only journaled windows that are still alive, still owned by the recorded PID, and still cloaked. Cleared cleanly on exit.
- **Clean uncloaking on exit & watcher thread safety:** uncloaks windows before showing them on `wm-exit` and in `glazewm-watcher`. The watcher runs cleanup on a short-lived thread so COM uninitialization does not deadlock during main-thread process exit.
- **No inherited IPC sockets:** upgrades `mio` (`1.0.4` → `1.2.3`, creating sockets with `WSA_FLAG_NO_HANDLE_INHERIT`) so spawned processes (`glazewm-watcher`, `shell-exec`) no longer hold port `6123` open and block restarts (`os error 10048`).
- **Transparency exit safety:** `Drop` for `WmState` clears transparency only when GlazeWM actually applied it (`has_applied_transparency()`), avoiding adding `WS_EX_LAYERED` to untouched windows.
- **Fullscreen & borderless fixes:** eliminates borderless fullscreen gaps by refreshing `shadow_borders` live and snapping undersized windows directly; forces `square` corners on fullscreen/borderless windows while skipping `DWMWA_WINDOW_CORNER_PREFERENCE` mutations on untouched native borderless fullscreen windows; deduplicates `confirm_fullscreen_taskbar` (`150 ms` per-window cooldown, generation check, single `100 ms` follow-up) and skips redundant pre-focus `mark_fullscreen` calls.
- **Workspace slide focus timing:** emits `FocusChanged` immediately for status bars while deferring the native focus drop until phase 2 starts.
- **`DeferWindowPos` handle-leak fix:** omits `SWP_NOSENDCHANGING` in `DeferWindowPos` calls (rejected with `ERROR_INVALID_PARAMETER` on Windows 11, previously aborting batched frames and leaking `HDWP` USER objects).
- **`DisableProcessWindowsGhosting` at startup:** prevents Windows from substituting hit-testable "Not Responding" ghost windows for proxy overlays.
- **Pending focus-request echo tracking:** tracks WM-initiated focus requests (`1 s` expiry) so stale async OS focus echoes cannot pull focus back.
- **Cloak-race & lifecycle hardening:** stops stale `HideMethod::Cloak` events from unmanaging live windows, auto-adopts unmanaged visible windows on focus, and cancels active animations / clears `prev_effects_window` when ignoring or unmanaging windows.
- **Z-order, owned-window, and embedded-window safety:** guards platform and WM handling against owned/embedded window and z-order edge cases.
- **Safe `ITaskbarList2` initialization:** calls `HrInit` before shell taskbar operations and avoids panicking when COM is already initialized on the thread.
- **DPI adjustment flag clearing:** clears a window's pending DPI adjustment after positioning twice for the new DPI so subsequent move animations are not permanently disabled.
- **Accordion restack anti-flicker:** restacks windows sequentially in focus order (most recently focused first) before redrawing.
- **`child_focus_order` iterator fix:** resumes after the previously returned child instead of repeating the first child forever.

---

## Building & Installation

This fork does not currently publish prebuilt releases under `zgndia/glazewm`. Package managers (`winget`, `choco`, `scoop`) and [upstream GitHub Releases](https://github.com/glzr-io/glazewm/releases) install **upstream `glzr-io/glazewm`**, not this fork.

### Build from source (Windows)

`rust-toolchain.toml` pins the **nightly** Rust toolchain (required for `#![feature(iterator_try_collect)]`). Run `cargo +nightly` from inside the repository directory:

```powershell
git clone https://github.com/zgndia/glazewm.git
Set-Location glazewm
git checkout custom/animated

cargo +nightly build --release -p wm -p wm-watcher -p wm-cli --bin glazewm --bin glazewm-watcher --bin glazewm-cli
```

*(Omit `--features ui_access` unless you are signing the binary for UIAccess.)*

Copy the built executables into an installation directory of your choice (`<install-dir>`), keeping `glazewm-watcher.exe` in the **same directory** as `glazewm.exe` (the WM resolves it relative to its own executable path):

- `target\release\glazewm.exe`
- `target\release\glazewm-watcher.exe`
- `target\release\glazewm-cli.exe`

To upgrade a running instance, exit it first, replace the binaries, and launch again:

```powershell
<install-dir>\glazewm-cli.exe command wm-exit
# Copy updated executables into <install-dir>, then start:
Start-Process -FilePath "<install-dir>\glazewm.exe"
```

### Installing upstream GlazeWM instead

If you want upstream `glzr-io/glazewm` without this fork's changes:

- **Releases:** [github.com/glzr-io/glazewm/releases](https://github.com/glzr-io/glazewm/releases)
- **Winget:** `winget install GlazeWM`
- **Chocolatey:** `choco install glazewm`
- **Scoop:** `scoop bucket add extras && scoop install extras/glazewm`

---

## Default Keybindings

On first launch, a default config can be generated from [`resources/assets/sample-config.yaml`](./resources/assets/sample-config.yaml).

The cheat sheet below is from upstream `glzr-io/glazewm` and covers the base keybindings:

![Infographic](/resources/assets/cheatsheet.png)

In this fork's `sample-config.yaml`, two additional layout keybindings are defined:

| Binding            | Command                                          |
| ------------------ | ------------------------------------------------ |
| `alt+oem_comma`    | `set-tiling-layout accordion horizontal vertical` |
| `alt+oem_question` | `set-tiling-layout tiles horizontal vertical`     |

---

## Config Documentation

The default config file path is `%USERPROFILE%\.glzr\glazewm\config.yaml` (error logs are written to `%USERPROFILE%\.glzr\glazewm\errors.log`).

To use a custom config path, pass `--config` (or `-c`) to `start`:

```powershell
.\glazewm.exe start --config="C:\<PATH_TO_CONFIG>\config.yaml"
```

Or set the `GLAZEWM_CONFIG_PATH` environment variable:

```powershell
setx GLAZEWM_CONFIG_PATH "C:\<PATH_TO_CONFIG>\config.yaml"
```

### Environment variable: `GLAZEWM_IPC_PORT`

The WM and CLI communicate over `127.0.0.1:6123` by default. Set `GLAZEWM_IPC_PORT` for both the WM and the CLI to override the port (e.g., for testing a second instance):

```powershell
setx GLAZEWM_IPC_PORT 6124
```

Values that are empty, non-numeric, `0`, negative, or above `65535` are ignored with a warning, falling back to `6123`.

### Split config files (`include`) and unknown-key warnings

You can split your config across multiple YAML files using a top-level `include:` list in the main config file:

```yaml
include:
  - "keybindings.yaml"
  - "rules.yaml"
  - "animations.yaml"
```

Rules enforced during loading:

- Paths are resolved relative to the main config file's directory (`include: []` or `include: null` is allowed).
- Sections are merged key by key across files, so a single section (e.g., `general:`) can span multiple files.
- Setting the same non-mapping key in more than one file fails with an error naming both files.
- Only the main config file may set `include` (nested includes in included files are rejected).
- Self-includes and duplicate entries in `include` are rejected.
- Empty included files are treated as empty mappings.
- Unknown config keys produce a warning listing their dotted paths. `include`, `window_layouts`, and `window_layouts.*` (used by external auto-layout tooling) are explicitly allowed without warnings.

### Config: `general`

Defaults shown below are from `GeneralConfig::default()` in `packages/wm-common/src/parsed_config.rs` (differences in `sample-config.yaml` are noted inline).

```yaml
general:
  # Commands to run when the WM starts (sample-config.yaml sets ['shell-exec zebar']).
  startup_commands: []

  # Commands to run just before the WM shuts down (sample-config.yaml kills zebar.exe).
  shutdown_commands: []

  # Commands to run after the WM config reloads.
  config_reload_commands: []

  # Whether to automatically focus windows underneath the cursor.
  focus_follows_cursor: false

  # Whether to switch back and forth between the previously focused
  # workspace when focusing the current workspace.
  # Code default: true (sample-config.yaml sets false).
  toggle_workspace_on_refocus: true

  cursor_jump:
    # Whether to automatically move the cursor on the specified trigger.
    # Code default: false (sample-config.yaml sets true).
    enabled: false

    # Allowed values: 'monitor_focus', 'window_focus'.
    trigger: "monitor_focus"

  # How windows are hidden when switching workspaces.
  # Allowed values: 'cloak' (default on Windows), 'hide', 'place_in_corner' (forced on macOS).
  hide_method: "cloak"

  # Whether to show windows from all workspaces in the native Windows taskbar.
  # Has no effect with `hide_method: 'hide'`.
  show_all_in_taskbar: false

  # Allow creating numbered workspaces on demand beyond `workspaces:` and
  # removing dynamic workspaces once empty.
  dynamic_workspaces: false

  # Hold modifier + left-drag anywhere on a shown tiling or floating window
  # to move and re-tile it on drop (Windows-only; move-only, no resizing).
  # Escape cancels and restores the starting position.
  # Right-click, middle-click, and scroll wheel always pass through.
  grab_and_move:
    enabled: false
    # Allowed values: 'lwin', 'win', 'alt'.
    modifier: "lwin"
```

### Config: `gaps`

```yaml
gaps:
  # Whether to scale gaps with the monitor's DPI.
  scale_with_dpi: true

  # Gap between adjacent windows.
  # Code default: '0px' (sample-config.yaml sets '20px').
  inner_gap: "20px"

  # Gap between windows and the screen edge.
  # Code default: '0px' on all sides (sample-config.yaml sets top: '60px', others: '20px').
  outer_gap:
    top: "60px"
    right: "20px"
    bottom: "20px"
    left: "20px"

  # Optional override for `outer_gap` when only one window is on the workspace.
  # Code default: null.
  single_window_outer_gap:
    top: "20px"
    right: "20px"
    bottom: "20px"
    left: "20px"

  # How far windows hidden behind the focused window in an accordion layout
  # peek out from under it.
  accordion_padding: "30px"
```

### Config: `workspaces`

```yaml
workspaces:
  # Unique ID used in commands and status bars (unless `display_name` is set).
  - name: "1"

    # Optional label shown in 3rd-party apps (e.g., Zebar). Does not need to be unique.
    display_name: "Work"

    # Optional monitor index (0 = leftmost monitor, 1 = next to the right, etc.).
    bind_to_monitor: 0

    # Prevent workspace from being deactivated when empty.
    keep_alive: false

    # Optional initial layout: 'tiles' (default when omitted) or 'accordion'.
    # Applies only when the workspace is created; live workspaces keep their
    # current layout across config reloads.
    tiling_layout: "tiles"
```

### Config: `special_workspace`

Defines the summonable scratchpad workspace toggled with `focus --special-workspace` and `move --special-workspace`. `name` cannot be empty and must not collide with any entry in `workspaces`. The special workspace cannot be modified via `update-workspace-config`; edit this config block instead.

```yaml
special_workspace:
  # Name used to address the special scratchpad workspace.
  name: "special"

  # Optional label shown by status bars (default: null).
  display_name: null

  # Optional initial layout: 'tiles' or 'accordion' (default: null -> 'tiles').
  tiling_layout: null
```

### Config: `animations`

All animations are Windows-only and disabled (`enabled: false`) by default. Changes apply on `wm-reload-config`. The `glow` focus effect requires Windows 11.

Supported easing curves (`AnimationEasing`):

- `'linear'`
- `'ease_in_quad'` *(present in code; currently omitted from the comment in `sample-config.yaml`)*
- `'ease_out_quad'`
- `'ease_out_cubic'` (default for `window_move`, `fullscreen`, and `workspace_switch`)
- `'ease_in_out_cubic'`
- `'ease_out_back'` (overshoots slightly like a spring)

```yaml
animations:
  # Optional target refresh rate in Hz (e.g. 60 or 120).
  # Code default: null (automatically matches each window's monitor refresh rate).
  # Values <= 0 are rejected during config load. Always stays DwmFlush-synced
  # (values above the monitor/DWM refresh rate clamp to the native vblank rate).
  refresh_rate: null

  # Slide windows to their new position (e.g., when moving or re-tiling).
  window_move:
    enabled: false
    duration_ms: 150
    easing: "ease_out_cubic"

  # Grow or shrink windows when entering or leaving fullscreen.
  fullscreen:
    enabled: false
    duration_ms: 150
    easing: "ease_out_cubic"

  # Animate the newly focused window of an accordion. Replaces the `window_focus`
  # fade inside accordions (its `glow` effect still applies).
  accordion_focus:
    enabled: false
    # Allowed values: 'fade', 'slide'.
    style: "fade"
    duration_ms: 150
    easing: "ease_out_quad"
    # Starting opacity for 'fade'.
    fade_from: "60%"

  # Two-phase opaque slide transition on workspace switch. Outgoing windows
  # slide out at full opacity, then incoming windows slide in.
  # Accordion windows stagger outward from the focused window.
  # Skipped with `hide_method: 'place_in_corner'`, empty/minimized-only source,
  # empty/fullscreen target, leaving fullscreen, or display settings changes.
  workspace_switch:
    enabled: false
    duration_ms: 150
    easing: "ease_out_cubic"
    # Delay in milliseconds between accordion windows starting to slide in.
    accordion_stagger_ms: 200

  # Animate the window that gains focus.
  window_focus:
    enabled: false
    # Allowed values: 'fade', 'glow' (can be combined, e.g. ['fade', 'glow']).
    # 'fade' applies only to floating and fullscreen windows.
    # 'glow' requires Windows 11.
    effects: ["fade"]
    duration_ms: 150
    easing: "ease_out_quad"
    fade_from: "60%"
    # Starting border color for 'glow' (fades to the focused border color).
    glow_color: "#ffffff"
```

### Config: `window_behavior`

```yaml
window_behavior:
  # Allowed values: 'tiling', 'floating'.
  initial_state: "tiling"

  # Automatically set tiling direction synchronously before inserting each new
  # tiling window into a `tiles` container: 'horizontal' when width >= height,
  # 'vertical' when height > width.
  dwindle: false

  state_defaults:
    floating:
      centered: true
      shown_on_top: false

    fullscreen:
      # Code default: true (sample-config.yaml sets false).
      maximized: true
      shown_on_top: false
```

### Config: `window_effects`

`border` and `corner_style` are exclusive to Windows 11.

```yaml
window_effects:
  focused_window:
    border:
      # Code default: false, '#8cbeff' (sample-config.yaml sets true, '#8dbcff').
      enabled: true
      color: "#8dbcff"
    hide_title_bar:
      enabled: false
    corner_style:
      # Code default style: 'default'.
      # Allowed values: 'default', 'square', 'rounded', 'small_rounded'.
      enabled: false
      style: "square"
    transparency:
      # Code default opacity: '100%' (sample-config.yaml sets '95%' focused, '0%' other).
      enabled: false
      opacity: "95%"

  other_windows:
    border:
      # Code default: false, '#8cbeff' (sample-config.yaml sets true, '#a1a1a1').
      enabled: true
      color: "#a1a1a1"
    hide_title_bar:
      enabled: false
    corner_style:
      enabled: false
      style: "square"
    transparency:
      enabled: false
      opacity: "0%"
```

### Config: `window_rules`

Match criteria support `window_process`, `window_class`, and `window_title` with `equals`, `includes`, `regex`, `not_equals`, and `not_regex`.

- `on` defaults to `['manage', 'title_change']` (allowed: `'focus'`, `'manage'`, `'title_change'`).
- `run_once` defaults to `true`.

```yaml
window_rules:
  - commands: ["move --workspace 1"]
    match:
      - window_process: { regex: "msedge|brave|chrome" }

  - commands: ["ignore"]
    match:
      - window_process: { equals: "zebar" }
      # Both `window_title` and `window_class` must match for this entry.
      - window_title: { regex: "[Pp]icture.in.[Pp]icture" }
        window_class: { regex: "Chrome_WidgetWin_1|MozillaDialogClass" }
```

### Config: `binding_modes`

Enable with `wm-enable-binding-mode --name <NAME>` and disable with `wm-disable-binding-mode --name <NAME>`. Supports an optional `display_name`.

```yaml
binding_modes:
  - name: "resize"
    keybindings:
      - commands: ["resize --width -2%"]
        bindings: ["h", "left"]
      - commands: ["resize --width +2%"]
        bindings: ["l", "right"]
      - commands: ["resize --height +2%"]
        bindings: ["k", "up"]
      - commands: ["resize --height -2%"]
        bindings: ["j", "down"]
      - commands: ["wm-disable-binding-mode --name resize"]
        bindings: ["escape", "enter", "alt+r"]
```

### Config: `keybindings`

Each entry binds one or more key combinations to one or more commands run in sequence.

```yaml
keybindings:
  - commands: ["focus --workspace 1"]
    bindings: ["alt+1"]

  - commands: ["move --workspace 1", "focus --workspace 1"]
    bindings: ["alt+shift+1"]
```

<details>
<summary>Full list of supported key names</summary>

| Key                   | Description                                                               |
| --------------------- | ------------------------------------------------------------------------- |
| `a` - `z`             | Alphabetical letter keys                                                  |
| `0` - `9`             | Number keys                                                               |
| `numpad0` - `numpad9` | Numerical keypad keys                                                     |
| `f1` - `f24`          | Function keys                                                             |
| `shift`               | Either left or right SHIFT key                                            |
| `lshift`              | The left SHIFT key                                                        |
| `rshift`              | The right SHIFT key                                                       |
| `control`             | Either left or right CTRL key                                             |
| `lctrl`               | The left CTRL key                                                         |
| `rctrl`               | The right CTRL key                                                        |
| `alt`                 | Either left or right ALT key                                              |
| `lalt`                | The left ALT key                                                          |
| `ralt`                | The right ALT key                                                         |
| `lwin`                | The left ⊞ Windows logo key                                               |
| `rwin`                | The right ⊞ Windows logo key                                              |
| `space`               | The spacebar key                                                          |
| `escape`              | The ESCAPE key                                                            |
| `back`                | The BACKSPACE key                                                         |
| `tab`                 | The TAB key                                                               |
| `enter`               | The ENTER key                                                             |
| `left`                | The ← arrow key                                                           |
| `right`               | The → arrow key                                                           |
| `up`                  | The ↑ arrow key                                                           |
| `down`                | The ↓ arrow key                                                           |
| `num_lock`            | The NUM LOCK key                                                          |
| `scroll_lock`         | The SCROLL LOCK key                                                       |
| `caps_lock`           | The CAPS LOCK key                                                         |
| `page_up`             | The PAGE UP key                                                           |
| `page_down`           | The PAGE DOWN key                                                         |
| `insert`              | The INSERT key                                                            |
| `delete`              | The DELETE key                                                            |
| `end`                 | The END key                                                               |
| `home`                | The HOME key                                                              |
| `print_screen`        | The PRINT SCREEN key                                                      |
| `multiply`            | The `*` key (only on numpad)                                              |
| `add`                 | The `+` key (only on numpad)                                              |
| `subtract`            | The `-` key (only on numpad)                                              |
| `decimal`             | The DEL key (only on numpad)                                              |
| `divide`              | The `/` key (only on numpad)                                              |
| `volume_up`           | The volume up key                                                         |
| `volume_down`         | The volume down key                                                       |
| `volume_mute`         | The volume mute key                                                       |
| `media_next_track`    | The media next track key                                                  |
| `media_prev_track`    | The media prev track key                                                  |
| `media_stop`          | The media stop key                                                        |
| `media_play_pause`    | The media play/pause key                                                  |
| `oem_semicolon`       | The `;`/`:` key on a US standard keyboard (varies by keyboard)            |
| `oem_question`        | The `/`/`?` key on a US standard keyboard (varies by keyboard)            |
| `oem_tilde`           | The `` ` ``/`~` key on a US standard keyboard (varies by keyboard)        |
| `oem_open_brackets`   | The `[`/`{` key on a US standard keyboard (varies by keyboard)            |
| `oem_pipe`            | The `\`/`\|` key on a US standard keyboard (varies by keyboard)           |
| `oem_close_brackets`  | The `]`/`}` key on a US standard keyboard (varies by keyboard)            |
| `oem_quotes`          | The `'`/`"` key on a US standard keyboard (varies by keyboard)            |
| `oem_8`               | The `` ` ``/`¬` key on a UK keyboard (varies by keyboard)                 |
| `oem_102`             | The `\`/`\|` key next to left Shift on ISO keyboards (varies by keyboard) |
| `oem_plus`            | The `=`/`+` key on a US standard keyboard (varies by keyboard)            |
| `oem_comma`           | The `,`/`<` key on a US standard keyboard (varies by keyboard)            |
| `oem_minus`           | The `-`/`_` key on a US standard keyboard (varies by keyboard)            |
| `oem_period`          | The `.`/`>` key on a US standard keyboard (varies by keyboard)            |
| `muhenkan`            | The 無変換 (non-convert) key for Japanese keyboard layouts                |
| `henkan`              | The 変換 (convert) key for Japanese keyboard layouts                      |

</details>

Other keys are generally supported by their literal character (e.g., `alt+å`). On German and US international layouts, use `ralt+ctrl` instead of `ralt`.

---

## CLI & IPC Reference

Top-level CLI subcommands (`packages/wm-common/src/app_command.rs`, usable via `glazewm.exe` or `glazewm-cli.exe`):

- `start` (`-c`/`--config <PATH>`, `-v`/`--verbose`, `-q`/`--quiet`)
- `query` (alias `q`): `app-metadata`, `binding-modes`, `focused`, `tiling-direction`, `monitors`, `windows`, `workspaces`, `paused`
- `command` (alias `c`, optional `--id <UUID>`): invokes any WM command
- `sub` (`-e`/`--events <EVENTS>...`): subscribes to one or more IPC events
- `unsub` (`--id <UUID>`): unsubscribes from a prior event subscription

### New Commands & Flags vs Upstream

| Command / Flag | Description |
| --- | --- |
| `set-tiling-layout <LAYOUTS>...` | Sets the layout and/or tiling direction of the focused container's parent (applies the first argument not matching current state). Values: `tiles`, `accordion`, `horizontal`, `vertical`, `h_tiles`, `v_tiles`, `h_accordion`, `v_accordion`. |
| `toggle-tiling-layout` | Toggles the focused container's parent between `tiles` and `accordion`. |
| `focus --next-empty-workspace` | Focuses an empty non-special workspace on the current monitor, else the next inactive configured workspace, else an empty non-special workspace on another monitor, else creates the next dynamic numeric workspace if `general.dynamic_workspaces: true`. No-op if the current workspace is already empty. |
| `move --next-empty-workspace` | Moves the subject window using the same target resolution as `focus --next-empty-workspace`. |
| `focus --special-workspace` | Summons the special scratchpad workspace to the focused monitor, or returns to the previous workspace on that monitor if already focused. |
| `move --special-workspace` | Moves the subject window into the special workspace, or back out to the previous workspace on that monitor without moving focus. |
| `focus --urgent-window` | Focuses the window that most recently requested attention, switching to its workspace first if hidden. |
| `set-urgency [--urgent <true\|false>]` | Marks the subject window urgent (default `true`) or clears urgency (`--urgent false`). Skips focused windows and debounces repeat urgent broadcasts for `3 s`. |

`update-workspace-config` now preserves `tiling_layout` and returns an error when targeted at the special workspace.

### IPC Events (`sub --events ...`)

All 18 subscribable events (`SubscribableEvent`, `snake_case`):

- `all`
- `application_exiting`
- `binding_modes_changed`
- `focus_changed`
- `focused_container_moved`
- `monitor_added`
- `monitor_updated`
- `monitor_removed`
- `tiling_direction_changed`
- **`tiling_layout_changed`** *(new)* — `{ directionContainer, newTilingLayout }`
- `user_config_changed`
- `window_managed`
- `window_unmanaged`
- **`window_urgency_changed`** *(new)* — `{ updatedWindow, workspaceName }`
- `workspace_activated`
- `workspace_deactivated`
- `workspace_updated`
- `pause_changed`

### New DTO Fields (serialized `camelCase`)

- `WindowDto.isUrgent` (`bool`) — `WindowDto`'s `Debug` output also redacts `title` as `"<redacted>"`.
- `WorkspaceDto.tilingLayout` (`"tiles" | "accordion"`)
- `WorkspaceDto.isSpecial` (`bool`)
- `SplitContainerDto.tilingLayout` (`"tiles" | "accordion"`)

---

## FAQ

**Q: How do I run GlazeWM on startup?**

Right-click the GlazeWM system tray icon and select **Run on system startup**.

**Q: How can I get automatic dwindle tiling or accordion layouts?**

This fork supports both natively: set `window_behavior.dwindle: true` for synchronous dwindle splitting, and use `tiling_layout: "accordion"` / `set-tiling-layout` / `toggle-tiling-layout` for stacked accordion layouts. You can still toggle tiling direction manually with `alt+v` or use external scripts with `window_layouts:` (ignored without unknown-key warnings).

**Q: What happens to cloaked windows if GlazeWM crashes?**

On normal exit (`wm-exit`) or if `glazewm.exe` dies while `glazewm-watcher.exe` is alive, windows are uncloaked automatically. If both processes are killed together, `%USERPROFILE%\.glzr\glazewm\cloaked_windows.json` records `{ hwnd, pid }` of windows GlazeWM cloaked, and the next launch uncloaks only those still-alive, matching-PID, still-cloaked windows before populating state.

**Q: How do I create a window rule for a specific application?**

Match on `window_process`, `window_class`, or `window_title` (inspectable with WinLister or AutoHotkey Window Spy):

```yaml
window_rules:
  - commands: ["set-floating"]
    match:
      - window_process: { equals: "Flow.Launcher" }
        window_title: { equals: "Settings" }
```

**Q: How do I temporarily disable GlazeWM keybindings?**

Press `alt+shift+p` (bound to `wm-toggle-pause` in `sample-config.yaml`) to pause window management, grab-and-move, and all other keybindings until pressed again.

---

## Contributing & Attribution

- Upstream project: [`glzr-io/glazewm`](https://github.com/glzr-io/glazewm) (GPL-3 license)
- Upstream contributing guide: [`CONTRIBUTING.md`](https://github.com/glzr-io/glazewm/blob/main/CONTRIBUTING.md)
- Upstream Discord: [discord.gg/ud6z3qjRvM](https://discord.gg/ud6z3qjRvM)
- Fork repository: [`zgndia/glazewm`](https://github.com/zgndia/glazewm) (`custom/animated`)
- Pre-commit hook: `.githooks/pre-commit` runs `cargo fmt --check` on staged Rust files.
- CI checks: `cargo fmt --check`, `cargo clippy --all-targets --all-features -- -D warnings`, and `cargo test --workspace --lib --bins --tests` (see `AGENTS.md` for fork workflow notes).

[demo-video]: resources/assets/demo.webp
