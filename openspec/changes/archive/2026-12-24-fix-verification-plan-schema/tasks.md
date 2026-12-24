# Tasks

## 1. Core verification-plan parsing
- [x] 1.1 Make `PlannedSuite`/`VerificationPlan` serde accept agent aliases and flexible string-or-list/object values while accepting canonical snake_case
- [x] 1.2 Add core tests for camelCase/nested-environment plans and malformed JSON fail-closed

## 2. Prompts
- [x] 2.1 Add the exact verification-plan JSON shape to planner and gatekeeper step asks
- [x] 2.2 Add runner prompt test pinning the schema keys and snake_case warning

## 3. Ready recovery
- [x] 3.1 Make server `derive_ready_inputs` idempotent and add `refresh_ready_inputs`
- [x] 3.2 Refresh refused-ready tickets from disk in `reconcile_once`
- [x] 3.3 Add server reconcile test that a corrected plan unblocks a ready ticket

## 4. Verification and lifecycle
- [x] 4.1 Run fmt, clippy, targeted and workspace tests
- [x] 4.2 Validate OpenSpec strict, archive change, commit on branch, open PR
