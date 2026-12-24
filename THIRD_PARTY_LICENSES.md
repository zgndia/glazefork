# Third-Party Licenses & Attribution

`zgndia/glazewm` as a whole is licensed under the GNU General Public License v3.0. See [`LICENSE.md`](LICENSE.md) for the full, unmodified license text.

This file documents the upstream project, incorporated community work, and adapted third-party code included in this fork.

## Upstream Base: `glzr-io/glazewm` (GNU GPL v3.0)

- **Repository:** [glzr-io/glazewm](https://github.com/glzr-io/glazewm)
- **Authors:** Glzr Software Pte. Ltd., Lars Berger, and upstream GlazeWM contributors
- **Base commit:** [`5709ad0a`](https://github.com/glzr-io/glazewm/commit/5709ad0a) (2026-04-08)
- **License:** GNU General Public License v3.0 ([`LICENSE.md`](LICENSE.md))

## Incorporated Community PR: `glzr-io/glazewm` PR 1480 (GNU GPL v3.0)

- **Pull request:** [glzr-io/glazewm#1480](https://github.com/glzr-io/glazewm/pull/1480)
- **Author:** Alberto Delgado ([`@turutupa`](https://github.com/turutupa))
- **Commits:** [`f89ad991`](https://github.com/zgndia/glazewm/commit/f89ad991) through [`4ebcd740`](https://github.com/zgndia/glazewm/commit/4ebcd740) (December 2026)
- **Scope:** accordion tiling layout, initial opt-in animation framework, WM-exit and watcher uncloaking, `mio` socket inheritance fix, `GLAZEWM_IPC_PORT` override, opt-in Zebar installer default, DPI adjustment mark clearing, accordion focus-order restacking, and `child_focus_order` fix
- **License:** GNU General Public License v3.0 ([`LICENSE.md`](LICENSE.md))

## Adapted Third-Party Code: `luke-you/tacky-borders` (MIT License)

- **Repository:** [luke-you/tacky-borders](https://github.com/luke-you/tacky-borders)
- **Adapted files:**
  - `packages/wm-platform/src/platform_impl/windows/borders/mod.rs`
  - `packages/wm-platform/src/platform_impl/windows/borders/animations.rs`
  - `packages/wm-platform/src/platform_impl/windows/borders/colors.rs`
  - `packages/wm-platform/src/platform_impl/windows/borders/drawer.rs`
  - `packages/wm-platform/src/platform_impl/windows/borders/effects.rs`
  - `packages/wm-platform/src/platform_impl/windows/borders/window_border.rs`
  - `packages/wm-platform/src/models/borders_config.rs`
- **Licensing note:** The MIT License is compatible with GNU GPL v3.0. The original MIT copyright and permission notice below are preserved for the adapted border code, while the combined work (`zgndia/glazewm`) is distributed under the GNU General Public License v3.0 ([`LICENSE.md`](LICENSE.md)).

```text
MIT License

Copyright (c) 2024 luke-you

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```
