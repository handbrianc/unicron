# Design

## Context

See `proposal.md`. Canonical `VerificationPlan` JSON is
`{ "unit": { "command", "runnable", "evidence", "test_paths" }, ...,
"environment": "<string>" }`; the real run produced camelCase aliases plus
an object environment and `browser_e2e`, so `serde_json` failed and
`read_verification_plan` returned `None` fail-closed. The DoR gate then refused
the ticket. Once the proposal was approved, `record_gate_refusal` only
escalates unapproved proposals, so the refused ready ticket stayed in `ready`
while reconcile skipped refused gates.

## Decisions

### D1 — Exact prompt schema

Planner and gatekeeper step asks include the exact snake_case JSON shape,
explicitly stating that `environment` is a plain string summary, suite
`evidence` is a string, and `test_paths` is a repository-relative array. A
runner test pins the shape in both asks.

### D2 — Tolerant, fail-closed verification-plan parsing

`PlannedSuite.test_paths` accepts `testPaths`/`test-paths` aliases and
string-or-list input; `evidence` accepts `capabilityEvidence`/
`capability_evidence` aliases and string-or-list input (joined with `"; "`);
`VerificationPlan.e2e` accepts `browser_e2e`/`browserE2e`; `environment`
accepts a string or serializes an object/non-string scalar to a compact
non-empty summary. Missing environment defaults to empty so the gate names
the missing environment criterion instead of treating the whole file as
malformed. Syntactically malformed JSON still parses to `None`.

### D3 — Refresh ready inputs during reconciliation

`AppServices::derive_ready_inputs` becomes idempotent: it only overwrites
atomicity/current-state/verification-plan inputs when their value changed, so
polling cannot churn `updated_at` or versions. Add
`AppServices::refresh_ready_inputs(id) -> Option<Ticket>` for `ready` tickets
that saves only when inputs changed. `reconcile_once` calls it for `ready`
tickets whose latest Definition of Ready result was refused, then re-evaluates
the gate-wait check and publishes the ready trigger once the criteria are met.
