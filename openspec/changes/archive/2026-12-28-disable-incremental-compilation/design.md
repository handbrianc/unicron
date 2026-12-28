# Design: Disable incremental compilation via Cargo config

## Approach

Create `.cargo/config.toml` at the repository root:

```toml
[build]
# Keep target/ from accumulating incremental compilation state.
incremental = false
```

Cargo documents `build.incremental` as a boolean whose default comes from the
active profile (`dev` enables incremental compilation by default). Setting it
in project-local Cargo config applies to workspace cargo commands regardless of
profile without changing runtime configuration or application behavior.

## Trade-offs

- Rebuilds after small edits can take longer because rustc will not reuse
  incremental query caches.
- Disk usage stays substantially smaller and more predictable because
  `target/debug/incremental` is no longer created.
- `CARGO_INCREMENTAL=1` can still explicitly override the config for a one-off
  local build when faster incremental rebuilds are worth the disk cost.

## Verification

- `cargo check -p unicron-config` succeeds.
- `target/debug/incremental` contains no incremental compilation data after the check (Cargo may leave the empty directory itself).
- `cargo metadata --no-deps` still parses the workspace normally.
