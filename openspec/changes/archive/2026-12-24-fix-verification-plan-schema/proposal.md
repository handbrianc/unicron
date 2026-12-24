# Proposal

## Why

A live Pong run stalled in `ready`: the planner/gatekeeper wrote
`verification-plan.json` with camelCase fields (`testPaths`,
`capabilityEvidence`), a nested `environment` object, and a `browser_e2e`
suite name, while Unicron parses snake_case `PlannedSuite` fields and a string
`environment`. Deserialization therefore returned `None`, the Definition of
Ready refused, and after the proposal was approved the refused gate had no
reconciliation path to reload the corrected plan, leaving the ticket stuck in
`ready`.

## What Changes

- Specify the exact `verification-plan.json` snake_case JSON shape in the
  planner and gatekeeper prompts so agents stop guessing key names and field
  types.
- Accept common agent aliases in the verification-plan reader: camelCase
  `testPaths`/`capabilityEvidence`/`browser_e2e` names, string-or-list
  evidence, single-or-list test paths, and a string-or-object environment
  summary.
- Refresh on-disk ready inputs during reconciliation for `ready` tickets whose
  Definition of Ready was refused, so a corrected plan unblocks the ticket
  instead of leaving it waiting forever.

## Impact

- Core domain serde for `VerificationPlan`/`PlannedSuite` (backward compatible
  with canonical snake_case JSON).
- Orchestrator planner/gatekeeper step asks.
- Server ready-input derivation is idempotent and exposed to the reconcile
  loop for refused-ready recovery.
