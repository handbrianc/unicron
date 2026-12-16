# Proposal: remove-openchamber-support

## Why

Unicron's current requirements, configuration, server payloads, UI, tests, and
project context still carry optional OpenChamber support inherited from the
baseline. OpenChamber is no longer part of the product surface or deployment;
the dashboard's same-origin OpenCode proxy already provides session deep links.
Keeping an unused endpoint, environment variable, provenance field, and UI
fallback adds dead configuration and misleads operators about what is
supported.

## What Changes

- **BREAKING**: Remove the OpenChamber endpoint from configuration:
  `[endpoints] openchamber`, `UNICRON_OPENCHAMBER_URL`, its provenance source,
  validation branch, accessor, `unicron init` emission/header mention, and the
  `config check`/`status` summary line. Existing configs that still contain the
  key are refused as unknown; migration is deleting the key and any environment
  variable.
- Remove OpenChamber from the server contract and UI: the ticket-detail DTO's
  optional base URL, `AppServices` state and wiring, the conditional
  "OpenChamber"/"OpenCode" deep-link label, and the "OpenChamber not
  connected" badge. Session deep links are always same-origin OpenCode links
  through the dashboard proxy.
- Update the active specifications and project context so session deep links
  require only OpenCode and configuration no longer mentions OpenChamber.
- Remove OpenChamber references from Rust comments, server tests, e2e harness
  comments, and the e2e board assertion; keep historical archived changes
  untouched as immutable records.
- **No new capabilities**; no database migration or data model change.

## Capabilities

### New Capabilities

(none)

### Modified Capabilities

- `session-linkage`: replace the OpenChamber/OpenCode deep-link requirement
  with an OpenCode-only same-origin deep-link requirement; remove the
  OpenChamber-configured/not-configured scenarios and update the capability
  purpose.
- `factory-configuration`: remove the OpenChamber URL validation exception
  from the endpoint-validation requirement.

## Impact

- `crates/config/src/config.rs`, `crates/config/src/lib.rs`: endpoint schema,
  env override, provenance, validation, accessor, generated header/config
  summary, and unit tests.
- `src/main.rs`: `unicron init` config emission and header, `config check` /
  `status` endpoint output.
- `crates/server/src/dto.rs`, `state/mod.rs`, `real.rs`, `app/board.rs`,
  `crates/server/tests/*.rs`: DTO and service state, session link rendering,
  and test fixtures.
- `crates/opencode-client/src/lib.rs`, `crates/opencode-client/tests/live_smoke.rs`:
  genericize basic-auth comments.
- `e2e/global-setup.ts`, `e2e/tests/board.spec.ts`: remove OpenChamber comment
  and assertion.
- `openspec/specs/session-linkage/spec.md`,
  `openspec/specs/factory-configuration/spec.md`, `openspec/config.yaml`:
  active behavior contract and project context.
- Historical files under `openspec/changes/archive/` remain as records of past
  changes.
