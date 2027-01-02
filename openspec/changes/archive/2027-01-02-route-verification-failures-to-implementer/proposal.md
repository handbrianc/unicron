# Proposal

## Why

A verifier-reported failure (`unicron-verdict: failed:`) in the `verifying`
status currently leaves the ticket in `verifying`, so Unicron retries the same
verifier session until the consecutive-failure threshold blocks the ticket.
The verifier sees the failure summary, but it is not the role that owns the
implementation defect, and no implementer turn runs to repair the code between
verification attempts. In the Pac-Man factory run this repeated the same
verifier failure three times against unchanged code and blocked the ticket as a
repeatedly failing loop without ever asking the implementer to fix the bug.

## What Changes

- Add an explicit core state-machine transition that returns a ticket from
  `verifying` to `implementing` when the verifier reports a failed verdict and
  the failure is below the escalation threshold.
- In the runner, after recording a verifier-reported failure that does not
  block the ticket, move the ticket back to `implementing`, emit the status
  change, and delegate a fresh `implementing` trigger to the implementer.
- Give the returning implementer the latest verification failure summary via
  the existing previous-failure prompt context and keep the failure counted
  toward the existing consecutive-failure threshold so repeated failed cycles
  still escalate to `blocked`.
- Keep runtime/protocol failures (provider errors, session failures, missing
  verdicts) and `failing-tests`/`contradictory-requirements` escalations on
  their existing paths.

## Capabilities

### Modified Capabilities

- `agent-orchestration`: verifier-reported verification failures route back to
  the implementer for rework below the failure threshold, while preserving
  repeated-failure escalation and the verifier retry path for non-verdict
  failures.
