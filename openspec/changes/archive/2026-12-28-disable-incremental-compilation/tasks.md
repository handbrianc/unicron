# Tasks

## 1. Cargo configuration

- [x] 1.1 Add `.cargo/config.toml` with `[build] incremental = false`
- [x] 1.2 Verify `cargo check -p unicron-config` succeeds and leaves no incremental compilation data under `target/debug/incremental`
- [x] 1.3 Run `cargo fmt --all --check` and confirm `cargo metadata --no-deps` parses

## 2. Verification and closeout

- [x] 2.1 Validate and archive the OpenSpec change, commit on the branch, open and merge the PR, then return to fresh main
