# Proposal: Disable Cargo incremental compilation

## Why

The local Cargo target directory grew to roughly 93 GiB, dominated by
`target/debug/incremental` sessions and duplicated debug artifacts. Incremental
compilation is a development-speed optimization whose on-disk state accumulates
across repeated builds and is not needed for correctness or CI image builds.

## What Changes

- Add project-local `.cargo/config.toml` setting `build.incremental = false`,
  disabling incremental compilation by default for all Cargo invocations in
  this checkout.
- Record the Cargo configuration reference and verification steps in the
  change artifacts.

## Capabilities

### New Capabilities

(none)

### Modified Capabilities

(none; build-tool configuration only, no product capability change)

## Impact

- `.cargo/config.toml`: new project-local Cargo configuration.
- `openspec/changes/archive/2026-12-28-disable-incremental-compilation/`:
  proposal, design, and tasks.
