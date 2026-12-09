# Proposal

## Why

The workspace review confirmed the config crate's env layering is sound,
but the edges have drifted: runtime tuning values are hardcoded in prod
code (the Postgres pool size, and a runner poll interval that exists as two
disagreeing inline numbers — 500 ms default in the runner, 250 ms at the
wiring), the same environment-variable names and defaults are re-declared
in three crates, the OpenChamber URL skips the port-normalization and
validation OpenCode gets, authority-less URLs pass `unicron config check`
only to die later with a worse error, and the OpenCode client treats an
empty `OPENCODE_BASE_URL` as set while the config layer treats it as unset.

## What Changes

- New environment knobs, following the `UNICRON_RECONCILE_MS` pattern
  (named const default + parse-fallback helper):
  - `UNICRON_PG_MAX_CONNECTIONS` — Postgres pool size (default 5, the
    current hardcoded value), so laptop and enterprise deployments can tune
    it without a rebuild.
  - `UNICRON_RUNNER_POLL_MS` — role-runner poll interval. One named const
    (250 ms, the current prod-effective value) replaces both inline numbers;
    the wiring and the runner default share it.
- Single source of truth for env names and auth defaults: the server's
  re-declared `ENV_OPENCODE_PASSWORD`/`ENV_OPENCODE_SERVER_PASSWORD` consts
  are deleted in favor of `unicron_config`'s; `OPENCODE_USERNAME` and its
  `opencode` default move to `unicron-config` as named consts; a root-crate
  test pins `opencode-client`'s `DEFAULT_BASE_URL`/`BASE_URL_ENV` to the
  config crate's values so the "4096" default can no longer drift.
- The CLI stops re-implementing config semantics: `src/main.rs` reads
  environment through `unicron_config`'s `ENV_*` consts with one
  empty-means-unset helper; `cli.rs`'s config-less fallback reuses
  `Config::fallback` instead of duplicating the bind precedence; the
  `http://` scheme prefix is assembled in one place.
- `OpenCodeClient::from_env` treats an empty `OPENCODE_BASE_URL` as unset,
  matching every other layer.
- Endpoint URL hygiene in the config crate: `unicron config check`
  rejects URLs without a host (authority); OpenChamber URLs get the same
  validation OpenCode has. OpenCode keeps its port normalization; OpenChamber
  is validated but never gets a synthesized port (there is no canonical
  OpenChamber port — the operator writes the full URL).
- `config check` reports where `project.path` came from (a `project`
  source is added to the provenance report), closing the one endpoint-like
  value with no `ValueSource`.

## Capabilities

### New Capabilities

- (none)

### Modified Capabilities

- `factory-configuration`: runtime tuning knobs are environment-configurable
  with safe defaults; endpoint URLs are validated (no authority-less URLs
  pass check) and the provenance report covers the project path.

## Impact

- `crates/config/src/config.rs` — `UNICRON_PG_MAX_CONNECTIONS` /
  `UNICRON_RUNNER_POLL_MS` consts, authority validation, project-path
  provenance; `crates/config/src/opencode.rs` — `DEFAULT_OPENCODE_USERNAME`
  const, openchamber validation.
- `crates/core/src/pg/mod.rs` — pool size from config (parameter, not env
  read — core stays env-free).
- `crates/orchestrator/src/runner.rs` + `crates/server/src/real.rs` — one
  poll-interval const, env override at the wiring.
- `crates/server/src/state.rs` — drop re-declared env consts, use
  `unicron_config`'s.
- `crates/opencode-client/src/lib.rs` — `from_env` empty-means-unset.
- `src/main.rs`, `src/cli.rs` — env consts + fallback reuse.
- `README.md` (knobs list), `openspec/config.yaml` (context block), and
  the root crate's tests (const-drift guard).
- No compose changes; no new dependencies.
