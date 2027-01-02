# agent-orchestration Delta

## ADDED Requirements

### Requirement: Verifier-reported failures return to the implementer for rework

When a verifier step in `verifying` ends with an explicit agent-reported
`unicron-verdict: failed:` outcome and the recorded failure does not yet
trigger the consecutive-failure escalation (the failure-loop threshold has not
been exceeded), the runner SHALL return the ticket from `verifying` to
`implementing`, record the status change, and delegate a fresh `implementing`
trigger to the implementer role. The implementer prompt SHALL carry the latest
recorded verification failure summary as previous-attempt context. The failure
SHALL remain recorded and counted toward the
consecutive-failure threshold, so repeated failed verification cycles still
escalate the ticket to `blocked` with the repeatedly-failing-loop case once
the threshold is exceeded. Runtime/protocol failures without an explicit
agent-reported failed verdict, failing-test verdicts, and contradictory-
requirement verdicts SHALL keep their existing escalation or retry paths.

#### Scenario: Verifier failed verdict routes back to implementing

- **WHEN** a verifier step in `verifying` reports an explicit `unicron-verdict: failed:` within the consecutive-failure threshold
- **THEN** the ticket moves from `verifying` to `implementing`, a status-change event is recorded, and a fresh implementing trigger is delegated to the implementer role

#### Scenario: Implementer receives the verification failure context

- **WHEN** the implementer runs after a verifier-reported failure returned the ticket to `implementing`
- **THEN** the implementer task prompt includes the latest verification failure summary as previous-attempt failure context

#### Scenario: Repeated failed verification cycles still block

- **WHEN** verifier-reported failures return the ticket to `implementing` repeatedly and the consecutive-failure count exceeds the configured threshold
- **THEN** the ticket moves to `blocked` with the repeatedly-failing-loop escalation and no further rework trigger is delegated

#### Scenario: Verifier retry path remains for non-verdict failures

- **WHEN** a verifier step fails because of a runtime, protocol, or session failure without an explicit agent-reported failed verdict
- **THEN** the ticket stays in `verifying` and follows the existing verifier retry path
