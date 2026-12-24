# GlazeFork (`zgndia/glazefork`)

- **Branch layout:** Work directly on `main` (tracks `origin/main` on `zgndia/glazefork`; upstream is `glzr-io/glazewm`).
- **Build toolchain:** Requires nightly Cargo (`+nightly-2026-12-24`) and `$env:VERSION_NUMBER = '<semver>'` at compile time:
  ```powershell
  $env:VERSION_NUMBER = '<semver>'
  cargo +nightly-2026-12-24 build --release -p wm -p wm-watcher -p wm-cli --bin glazefork --bin glazefork-watcher --bin glazefork-cli
  ```
- **CI checks (`.github/workflows/lint-check.yaml`, Windows-only matrix):**
  - `cargo +nightly-2026-12-24 fmt --check`
  - `cargo +nightly-2026-12-24 clippy --all-targets --all-features -- -D warnings`
  - `cargo +nightly-2026-12-24 test --workspace --lib --bins --tests`
- **Local rebuild & relaunch:** Stop running `glazefork` and `glazefork-watcher` (`glazefork command wm-exit` or `Stop-Process`) before rebuilding to avoid `os error 5` locks on `target\release\glazefork.exe`. Relaunch persistently via `Invoke-CimMethod -ClassName Win32_Process -MethodName Create` and verify with `query app-metadata`.
- **Win32 & layout invariants:**
  - **Never send `WM_GETMINMAXINFO` cross-process:** Its `LPARAM` pointer is not marshaled across processes and crashes target apps. Track observed clamped frames post-`SetWindowPos` instead (see `handle_window_moved_or_resized.rs` and `position_getters.rs::distribute_tile_lengths`).
  - **`WH_KEYBOARD_LL` modifier tracking:** Use `GetAsyncKeyState` (not stale thread-local `GetKeyState`) and preserve physical modifier holds across `LLKHF_INJECTED` key-ups (`ModifierTracker` in `keyboard_hook.rs`), because remappers like PowerToys Keyboard Manager synthetically release `LWin` while holding `LAlt` during chords such as `Win+Q` (`Alt+F4`) -> `Win+T`.
  - **Transient browser fullscreen overlays:** Gecko's `MozillaTransitionWindowClass` must be excluded consistently in `manage_window`, `handle_window_focused` (before `confirm_fullscreen_taskbar`/`MarkFullscreenWindow`), and `window_listener.rs::should_pre_hide`, or browsers exit fullscreen or flash pure black instead of alpha-fading.
- **Animation & tiling entry points:** `packages/wm/src/animations/`, `packages/wm/src/traits/position_getters.rs`, `packages/wm/src/commands/window/move_window_in_direction.rs`, and `packages/wm/src/commands/general/platform_sync.rs`.
- **Deferred / known issues:** If local `docs/KNOWN_ISSUES.md` exists, read it before investigating startup flash or launch delays (tracks deferred **L1**). **Never commit or push `docs/KNOWN_ISSUES.md` to git** (it is gitignored and local-only).
