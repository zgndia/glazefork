# Contributing to GlazeFork

Thanks for your interest in improving [`zgndia/glazefork`](https://github.com/zgndia/glazefork).

This is a **Windows-first** community fork of [`glzr-io/glazewm`](https://github.com/glzr-io/glazewm) paired with [`zgndia/zefork`](https://github.com/zgndia/zefork). macOS support is inherited from upstream; Windows fixes and features take priority unless a co-maintainer adopts macOS.

There are three great ways to contribute:

1. **Opening issues**: Found a bug or have a feature request? Open an [issue](https://github.com/zgndia/glazefork/issues/new/choose).
2. **Helping triage & voting**: Join [GitHub Discussions](https://github.com/zgndia/glazefork/discussions) to vote on roadmap items and upstream PR ports, or add repro details to existing issues.
3. **Submitting PRs**: Pick up a [`good first issue`](https://github.com/zgndia/glazefork/issues?q=is%3Aissue+is%3Aopen+label%3A%22good+first+issue%22) or [`help wanted`](https://github.com/zgndia/glazefork/issues?q=is%3Aissue+is%3Aopen+label%3A%22help+wanted%22) issue and open a PR against `main`.

## Pull requests & dev workflow

PRs don't require a corresponding issue, though dropping a quick comment on an existing issue helps avoid duplicate work. Please try to keep each PR focused on a single feature or fix so it is easy to review.

### Compatibility & attribution contract

- **Drop-in config compatibility:** Existing `%USERPROFILE%\.glazefork\config.yaml` and legacy `%USERPROFILE%\.glzr\glazewm\config.yaml` files must continue to load without breaking. New visual or behavioral features should be opt-in where appropriate.
- **GPL-3.0 attribution:** When porting an upstream PR (from `glzr-io/glazewm`) or adapting third-party code, preserve original author credit and update `THIRD_PARTY_LICENSES.md` / `README.md` attribution as required under GPL-3.0.

### Setup

First fork, then clone the repo:

```shell
git clone https://github.com/your-username/glazefork.git
cd glazefork
```

This repo pins **nightly Rust** in [`rust-toolchain.toml`](rust-toolchain.toml). Install Rust via [rustup](https://rustup.rs/), then build and run without `--features ui_access` (UIAccess requires code signing and will fail to launch unsigned binaries):

```powershell
cargo +nightly build --release -p wm -p wm-watcher -p wm-cli --bin glazefork --bin glazefork-watcher --bin glazefork-cli
```

Before opening a PR, run the CI checks locally:

```powershell
cargo fmt --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test --workspace --lib --bins --tests
```

After making your changes, push to your fork and [submit a pull request](https://github.com/zgndia/glazefork/pulls) against `main`.

### Tips

If using VS Code, install [rust-analyzer](https://marketplace.visualstudio.com/items?itemName=rust-lang.rust-analyzer) and configure clippy checks in `settings.json`:

```json
{
  "rust-analyzer.check.command": "clippy"
}
```

## Codebase overview

Knowledge of the entire codebase should never be required to make changes. The notes below cover both upstream architecture and fork-specific areas.

### Crates

GlazeWM is organized into several Rust crates:

- `wm` (bin): Main application implementing the core window management logic.
  - Gets installed to `C:\Program Files\GlazeFork\glazefork.exe`.
- `wm-cli` (bin/lib): CLI for interacting with the main application.
  - Gets installed to `C:\Program Files\GlazeFork\cli\glazefork.exe` (added to `PATH`).
- `wm-common` (lib): Shared types, utilities, and constants used across other crates (including `include:` YAML merging and config schemas).
- `wm-ipc-client` (lib): WebSocket client library for IPC with the main application.
- `wm-platform` (lib): Wrappers over platform-specific APIs (Win32, DWM, Direct2D/DirectComposition, hooks) — other crates don't call OS APIs directly.
- `wm-watcher` (bin): Watchdog process that uncloaks windows if the main application exits unexpectedly.
  - Gets installed alongside `glazefork.exe` as `glazefork-watcher.exe`.

### Fork-specific areas

- **Native Direct2D/DirectComposition borders (`borders:`):** Managed in `wm-platform` / `wm-common` / `wm` (adapted from MIT-licensed `tacky-borders`).
- **Vblank-paced animations & pooled DWM proxies (`animations:`):** Single `DwmFlush` driver thread synchronized to monitor refresh rate with `DwmProxyPool` overlays.
- **Move-only `grab_and_move`:** Low-level mouse hook (`WH_MOUSE_LL`) with modifier key-up masking and FIFO mover thread.
- **Split YAML configs (`include:`):** Top-level merging with duplicate-key errors and `serde_ignored` unknown-key warnings.
- **Crash-safe cloak journal:** `cloaked_windows.json` written for surviving WM-cloaked windows and recovered on startup before `populate()`.
- **Urgency & special/dynamic workspaces:** `HSHELL_FLASH` tracking (`window_urgency_changed`, `focus --urgent-window`, `set-urgency`), `general.dynamic_workspaces`, and `special_workspace:`.

### Commands & events

GlazeWM uses a command-event architecture. The state of the WM (stored in [`WmState`](https://github.com/zgndia/glazewm/blob/main/packages/wm/src/wm_state.rs)) is modified via [commands](https://github.com/zgndia/glazewm/tree/main/packages/wm/src/commands) and [events](https://github.com/zgndia/glazewm/tree/main/packages/wm/src/events).

- Commands run from keybindings, IPC calls, the CLI (which calls IPC internally), or other commands. Most commands are internal and may not have a public-facing API.
- Events arise from the Windows platform (e.g. a window being created, destroyed, focused, or flashing). Each event has a handler that modifies WM state.

Commands and events are processed in a loop in [`start_wm`](https://github.com/zgndia/glazewm/blob/main/packages/wm/src/main.rs).

## Container tree

Windows in GlazeWM are organized within a tree hierarchy with the following "container" types:

- Root
- Monitors (physical displays)
- Workspaces (virtual groups of windows)
- Split containers (for tiling layouts)
- Windows (application windows)

Here's an example container tree:

```text
                                            Root
                                             |
                            +----------------+----------------+
                            |                                 |
                        Monitor 1                         Monitor 2
                            |                                 |
                   +--------+--------+                        |
                   |                 |                        |
               Workspace 1       Workspace 2             Workspace 3
               [horizontal]      [vertical]              [horizontal]
                   |                 |                        |
                   |                 |                        |
              +----+----+      Tiling Window            +-----+-----+
              |         |        (Spotify)              |           |
        Tiling Window   |                       Tiling Window  Floating Window
         (Terminal)     |                         (Discord)       (Slack)
                        |
                        |
                  Split Container
                    [vertical]
                        |
                   +----+----+
                   |         |
           Tiling Window  Tiling Window
             (Chrome)      (VS Code)
```

Windows can be either tiling (nested within split containers) or non-tiling (floating, minimized, maximized, or fullscreen). Non-tiling windows are always direct children of a workspace. Split containers can only have windows as children, and must have at least one child window.
