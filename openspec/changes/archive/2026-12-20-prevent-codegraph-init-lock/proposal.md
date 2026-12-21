# Proposal

## Why

Initial project creation failed at the CodeGraph bootstrap step with
`codegraph init --yes` exiting 1: `store worker: database is locked`.

Bootstrap wrote the CodeGraph MCP entry into `opencode.jsonc` (via
`codegraph install`) and registered the `oh-my-opencode-slim` plugin before
running `codegraph init`. OpenCode watches the project's OpenCode config,
reloaded it immediately, and started the CodeGraph MCP server for the new
project while `codegraph init` was still building its fresh index. CodeGraph's
fresh-index fast path switches the database to an in-memory journal, which
cannot succeed while the newly spawned MCP server holds the database open, so
the store worker failed with `database is locked`. Project creation rolled the
new folder back.

## What Changes

- Run `codegraph init --yes` before `codegraph install` writes the CodeGraph
  MCP entry and before the `oh-my-opencode-slim` plugin is registered, so
  OpenCode cannot start the CodeGraph MCP server against a half-built index.
- Update the bootstrap order documentation, pending-creation progress order,
  and bootstrap tests to match.

## Capabilities

### New Capabilities

(none)

### Modified Capabilities

- `factory-configuration`: project bootstrap builds the CodeGraph index before
  exposing the CodeGraph MCP configuration that makes OpenCode connect to it.

## Impact

- `crates/server/src/bootstrap.rs` only; the runtime API, persistence, and
  Docker image are unchanged.
