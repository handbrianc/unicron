# Design

## Context

- `crates/core/src/prd_discovery.rs` owns deterministic extraction, tangible
  intent filtering, canonical dedupe, idea drafting, Lean proof input
  generation, and manifest validation.
- `crates/server/src/state/mod.rs` previously verified and immediately created
  one `idea` ticket per candidate inside `prd_discovery`.
- `crates/server/src/real.rs` spawned planner workers from
  `UNICRON_PLANNER_WORKERS` and hardcoded one worker for every other role.
- `crates/server/src/app/board.rs` is a Leptos SSR + WASM island; the PRD
  panel renders a result view and submits via `web_sys::Request`.

## Decisions

- Discovery upload is a preview: verify the Lean coverage proof over stored
  source bytes, store the manifest, create no tickets or triggers.
- Promotion is an explicit server operation and API endpoint. Selection is
  validated before any ticket creation (non-empty, known ids, at most 32 per
  request) and applied in manifest implementation order. Already-promoted ids
  are skipped idempotently by checking the manifest's `created_tickets`.
- Candidate drafting canonicalizes statements to lowercase alphanumeric token
  sequences for dedupe; coverage and Lean statement matching compare the same
  canonical key so case/punctuation variants collapse to one candidate whose
  `covers` lists every matching intent.
- Non-deliverable table rows are rejected by modal presence rather than a list
  of nouns: normative requirement rows carry uppercase `MUST`/`SHALL`/`SHOULD`/
  `MAY`, while glossary/definition/test-plan rows do not. Test-case rows with
  `TC-` in the first raw cell and acceptance-test scenario prefixes are always
  rejected.
- `UNICRON_ROLE_WORKERS` resolves defaults first, applies role=count overrides,
  then legacy `UNICRON_PLANNER_WORKERS` last for planner so existing
  deployments keep exact precedence and validation errors.
- Candidate cap 512 protects Lean/verifier and memory bounds while allowing
  large real PRDs to preview; the 32-per-promote cap bounds one request's
  ticket/trigger fan-out.

## Risks / Trade-offs

- Scenario-prefix rejection may also drop prose bullets that start with
  `When`/`Given`/`Then`; the filter favors removing acceptance-test noise over
  preserving such fragments because normative requirements use explicit modals
  and are retained when prefixed differently.
- Multiple workers of the same role share durable consumers and project step
  locks; artifact roles overlap under shared locks while mutating roles remain
  exclusive.
- Concurrent promote requests for the same discovery could in principle race
  on the manifest; the board presents one promotion control and idempotency
  covers sequential retries.
