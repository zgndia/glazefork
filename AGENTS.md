# GlazeWM Fork (`zgndia/glazewm`)

- **Branch layout:** Keep `main` tracking `upstream` (`glzr-io/glazewm`); develop custom features on `custom/animated`.
- **Build:** `cargo build --release -p wm -p wm-watcher -p wm-cli --bin glazewm --bin glazewm-watcher --bin glazewm-cli` (omit `--features ui_access`).
- **CI checks (`.github/workflows/lint-check.yaml`):** Run `cargo fmt --check`, `cargo clippy --all-targets --all-features -- -D warnings`, and `cargo test --workspace --lib --bins --tests`.
- **Animation entry points:** `packages/wm/src/animations/` (`move_animation.rs`, `window_animations.rs`, `workspace_slide.rs`, `focus_animation.rs`) and `packages/wm/src/commands/general/platform_sync.rs`.
- **Side-by-side deploy:** Copy `target\release\{glazewm,glazewm-watcher}.exe` and `glazewm-cli.exe` (`cli\glazewm.exe`) to `C:\Users\zgn\AppData\Local\Programs\glazewm-animated\` after `cli\glazewm.exe command wm-exit`; relaunch via `explorer.exe` and verify in a separate shell.
