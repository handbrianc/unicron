# Design

## Context

Where the values live today: pool size `5` inline at
`crates/core/src/pg/mod.rs:33`; poll interval `Duration::from_millis(500)`
at `crates/orchestrator/src/runner.rs:205` and `Duration::from_millis(250)`
at `crates/server/src/real.rs:194` (the wiring overrides the runner
default, so prod runs at 250 ms); env names duplicated at
`crates/server/src/state.rs:951-953` vs `crates/config/src/opencode.rs:47-48`
(and `serve.rs:198-199` already uses the config crate's consts — two
sources of truth in one workspace); client defaults
`DEFAULT_BASE_URL`/`BASE_URL_ENV` at `crates/opencode-client/src/lib.rs:44,47`
vs `unicron_config::DEFAULT_OPENCODE_BASE_URL`/`ENV_OPENCODE_BASE_URL`,
with "4096" in three crates; `from_env` at `lib.rs:98` using bare
`unwrap_or_else`; openchamber skipping normalization at
`crates/config/src/config.rs:297-301`; `validate()` only rejecting
empty-trimmed values at `config.rs:395-407`; raw env literals in
`src/main.rs:159-162,214-216,222-227`; `cli.rs:24-36` duplicating the
config-less bind precedence; `ENV_PROJECT_PATH` applied without a
`ValueSource` at `config.rs:336-338`.

## Goals / Non-Goals

**Goals:**

- Every new knob follows the existing `UNICRON_RECONCILE_MS` idiom: a
  documented named default const and a parse-fallback helper.
- One source of truth per env name and default value; drift is caught by
  a test, not by an operator.
- Behavior-preserving: prod-effective values do not change.

**Non-Goals:**

- No new config file sections — the knobs are environment-only, like
  `UNICRON_RECONCILE_MS` (a `[server]`/`[postgres]` table is a later
  change if the knobs multiply).
- No secret management beyond what exists (`OPENCODE_PASSWORD` handling is
  unchanged, only its const location).
- No change to the precedence order (env beats file beats default).

## Decisions

### D1 — Knob defaults and parsing

`UNICRON_PG_MAX_CONNECTIONS` default 5 (current value; the product shape
runs laptop-to-enterprise, so a bigger pool is a real deployment need).
`UNICRON_RUNNER_POLL_MS` default 250 — the current prod-effective number;
`RunnerOptions::default` switches to the same const, so the in-memory
harness polls at 250 ms too (slightly faster tests, no semantic change).
Parsing mirrors `reconcile_interval()` (`real.rs:317-323`); an unparsable
value is a startup error naming the variable — matching the spec — rather
than the silent fallback the reconcile knob currently does (the reconcile
helper's silent fallback is left alone; changing it is out of scope).

The pool size crosses no env boundary into core: `pg::connect` gains a
`max_connections: u32` parameter and the server passes the resolved value.
Core keeps reading no environment (its layering rule, verified by review).

### D2 — Const ownership map

- `ENV_OPENCODE_USERNAME` + `DEFAULT_OPENCODE_USERNAME` ("opencode") move
  to `unicron-config` (`opencode.rs`, next to the password consts);
  `state.rs` imports them.
- `state.rs:951-953` local password consts are deleted; imports come from
  `unicron-config` (which `serve.rs` already uses).
- `opencode-client` keeps its own `DEFAULT_BASE_URL`/`BASE_URL_ENV` — it
  deliberately does not depend on `unicron-config` (Cargo.toml), and
  adding that dependency inverts the layering. Instead the root `unicron`
  crate (which depends on both) gains a const-equality test, so drift
  breaks the build's test run, not an operator's deployment.

### D3 — OpenChamber: validated, not normalized

OpenCode normalization exists because unicron connects to (and spawns)
that endpoint on a known default port. OpenChamber is consumed only as a
deep-link base and unicron never spawns it, so there is no canonical port
to synthesize — inventing one would be worse than port 80. OpenChamber
URLs therefore get the same authority/scheme validation and the same
`config check` reporting, but no `finished()` port rewrite; the asymmetry
is documented at the normalization site so the next reviewer doesn't
"fix" it.

### D4 — Authority validation reuses the existing parser

`validate()` (config.rs:395-407) grows a check on http(s) and
postgres/nats URLs: non-empty authority via the existing `parse_host_port`
/ URL parsing. Careful not to break shipped defaults: every `DEFAULT_*`
URL has a host. The check runs on the single `finished()` load path so
file, env, and fallback values all pass through it.

### D5 — CLI reuses config, doesn't mirror it

`main.rs` imports the `ENV_*` consts and gains one
`fn env_opt(name) -> Option<String>` implementing empty-means-unset, used
by the three sites. `cli.rs::base_url`'s `NotFound` arm calls
`Config::fallback(&std::env::current_dir()?)` and reads `bind_addr()` —
the exact precedence `serve` already uses (`main.rs:395-402`) — and the
`http://` scheme prefix is assembled in that one helper (`C3`).

## Risks / Trade-offs

- [New knobs can be set to values that starve or overload] → defaults are
  the current values; unparsable values refuse startup; README documents
  sane ranges.
- [Const-equality test lives in the root crate] → it is a `cargo test
  --workspace` citizen like every other root-crate test; if the root crate
  ever stops depending on the client, the test moves with it.
- [Authority validation could reject a working exotic setup] → it only
  rejects URLs with no host at all (`http://`, `postgres://`), which today
  fail later with worse errors (`InvalidBaseUrl`, autostart "not a usable
  http(s) URL").
- [Poll default unification changes in-memory harness cadence] → 500→250 ms
  in tests only makes the harness more responsive; the e2e suite drives the
  stub with `STUB_OK_DELAY_MS`, not the poll interval.

## Migration Plan

No migration; additive env knobs and const moves. Rollback is the previous
image (new env vars are simply ignored by it). Docs: README knobs list and
the `openspec/config.yaml` context block gain the two knobs.

## Open Questions

- None.
