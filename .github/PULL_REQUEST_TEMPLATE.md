## Summary

<!-- Briefly describe what this PR changes and why. -->

## Related issue / upstream PR

<!-- e.g. Fixes #12, or Ports glzr-io/glazewm#1485 -->

## Testing

<!-- Describe how you tested this (Windows version, monitor setup, relevant config flags). -->

## Checklist

- [ ] `cargo fmt --check` passes
- [ ] `cargo clippy --all-targets --all-features -- -D warnings` passes
- [ ] `cargo test --workspace --lib --bins --tests` passes
- [ ] Tested on Windows (specify Windows 10 or 11 above)
- [ ] Existing `%USERPROFILE%\.glzr\glazewm\config.yaml` files remain backward-compatible (new visual/behavioral features are opt-in where appropriate)
- [ ] GPL-3.0 / third-party attribution included if porting an upstream PR or external code
