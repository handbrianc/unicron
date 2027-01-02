# Tasks

## 1. Core rework transition

- [x] 1.1 Add an explicit machine transition that returns a ticket from `verifying` to `implementing` with a `status_changed` event and refuses other source statuses.
- [x] 1.2 Add core tests covering the rework transition and its refusal outside `verifying`.

## 2. Runner routing

- [x] 2.1 After applying a verifier-reported `failed` verdict in `verifying`, when the ticket remains unblocked, move it back to `implementing` and mark the step as delegated.
- [x] 2.2 Publish the delegated `implementing` trigger to the implementer and carry the latest failure summary in the implementer's prompt context.
- [x] 2.3 Keep below-threshold failure counting and `blocked` escalation unchanged, and leave runtime/protocol failures and other escalation verdicts on their existing paths.

## 3. Tests and verification

- [x] 3.1 Add runner tests for verifier-reported failure rework delegation, implementer retry context, and threshold escalation without infinite verifier-only retries.
- [x] 3.2 Update existing tests that expected verifier verdict failures to remain in `verifying` for retries where the retry path is still verifier-specific.
- [x] 3.3 Run targeted orchestrator/core tests, full workspace tests, clippy, and formatting; archive the change and sync specs.
