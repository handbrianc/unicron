# Design: remove-openchamber-support

## Context

OpenChamber exists today only as an optional endpoint in `unicron.toml` /
`UNICRON_OPENCHAMBER_URL` and an optional `TicketDetail.openchamber` string
that selects an absolute session URL and shows a warning badge when unset.
Every session already has a working same-origin OpenCode deep link through the
dashboard proxy, so the OpenChamber path is dead configuration.

## Decisions

### D1 — Delete the configuration surface instead of deprecating it

Remove `EndpointsConfig.openchamber`, `ConfigSources.openchamber`,
`ENV_OPENCHAMBER_URL`, `Config::openchamber_url()`, its validation entry, its
environment override, and its `init`/`config check` rendering. Because
`EndpointsConfig` uses `deny_unknown_fields`, a config still spelling
`openchamber` fails to load; this is intentional and breaking, matching the
request to remove support completely. Migration is deleting the key and the
environment variable. No compatibility shim or ignored-field alias is kept.

### D2 — Keep only the same-origin OpenCode deep link

`crates/server/src/app/board.rs` always renders the session link through
`opencode_session_link`, labeled "open in OpenCode". Remove the
`openchamber_base` branch, the conditional label, and the "OpenChamber not
connected" badge. The dashboard proxy remains the only browser-facing route to
OpenCode.

### D3 — Remove the DTO and service state field

Remove `TicketDetail.openchamber` from `crates/server/src/dto.rs`, remove
`AppServices.openchamber` from `crates/server/src/state/mod.rs`, and stop
wiring `config.openchamber_url()` in `in_memory` and `real::start`. Update
test fixtures that construct `TicketDetail` explicitly.

### D4 — Documentation, specs, and tests

Update active specs (`session-linkage` purpose and requirement,
`factory-configuration` endpoint-validation requirement), `openspec/config.yaml`
context, comments in `crates/opencode-client`, e2e setup comment, and the e2e
board assertion. Keep historical archives under `openspec/changes/archive/`
untouched — they record what past changes did, not current requirements.

## Risks

- Breaking configs with a stale `openchamber` key. The error is immediate and
  names the unknown field; README already tells operators to remove/regenerate
  config. No silent fallback keeps the configuration honest.
- Removing the `openchamber` field changes the serialized `TicketDetail`
  payload; no external consumer relies on it inside this repository.

## Validation

- `cargo fmt --check`
- `cargo clippy --workspace --all-targets`
- `cargo test --workspace` (database/broker-backed integration tests skip with
  a notice when Postgres/NATS are unavailable)
- Grep active source, tests, e2e, and active OpenSpec files for remaining
  OpenChamber references.
