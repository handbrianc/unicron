# Tasks

## 1. Manifest deletion overlay and core helpers

- [x] 1.1 Add `deleted_idea_ids` (serde default, skipped when empty) to `PrdDiscoveryManifest`.
- [x] 1.2 Add active-view derivation that removes deleted ideas and their covered document intents while keeping sources, proof, and created tickets intact.
- [x] 1.3 Preserve derived group ids while filtering deleted ideas from groups and rebuilding remaining member metadata.

## 2. Server deletion endpoint and promotion gating

- [x] 2.1 Add `AppServices::prd_discovery_delete_idea` serialized with the per-discovery promotion lock and binding/commit lock.
- [x] 2.2 Validate discovery id, unknown/deleted idea, and refusal when the candidate or its group is already promoted; persist and return the updated record.
- [x] 2.3 Add `DELETE /api/prd/discovery/{id}/ideas/{idea_id}` route and handler.
- [x] 2.4 Filter deleted candidates/intents from record DTOs and derived groups; reject deleted ids in explicit promotion selections and skip them in automatic promotion.
- [x] 2.5 Keep proof re-verification and promotion working for remaining active candidates after deletion.

## 3. UI delete controls

- [x] 3.1 Add a delete button to each unpromoted candidate row in the PRD discovery result with accessible labelling and pending/disabled state.
- [x] 3.2 Add hydrated DELETE helper and status/error handling; update the result signal from the returned record without refetching the board.
- [x] 3.3 Add SSR twin and markup tests for unpromoted delete controls and promoted-state hiding.

## 4. Verification

- [x] 4.1 Add server integration tests for deletion, filtering, idempotency, promoted refusal, explicit promotion refusal, automatic-promotion skipping, and proof validity after deletion.
- [x] 4.2 Add UI markup tests and update PRD panel e2e coverage for deleting an intent before promotion.
- [x] 4.3 Run targeted cargo tests, clippy/fmt, and relevant e2e checks; archive the change and sync specs.
