# Proposal

## Why

Authored Lean code currently runs with access to the application filesystem
and can interfere with trusted checker inputs. A nonterminating Lean process
can also block the verifier runner indefinitely.

## What Changes

- Run Lean in a dedicated, network-isolated verifier container with a
  read-only project mount and protected trusted checker inputs.
- Accept success only from the isolated invocation of the trusted checker.
- Bound total Lean execution time, kill and reap timed-out processes, and run
  verification outside Tokio executor threads.

## Capabilities

### Modified Capabilities

- `intent-proof`: Lean execution is isolated, has a fixed deadline, and
  reports successful verification only through a trusted checker result.

## Non-goals

- Changing the intent-proof manifest or theorem contract.
- Running Lean when the isolated verifier service is unavailable.
