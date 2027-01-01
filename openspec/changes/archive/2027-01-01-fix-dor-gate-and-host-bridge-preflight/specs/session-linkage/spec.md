# Session Linkage Spec Delta

## ADDED Requirements

### Requirement: Remote-gone session 404 bookkeeping closes cleanly

When OpenCode reports a typed HTTP 404 for a linked session during transcript
snapshot or remote close, the server SHALL treat the remote session as already
closed. Snapshot finalization SHALL mark the remote-closed phase and close the
persisted session record without leaving it open for retry, preserving any
durable snapshot rows already stored. Best-effort snapshot calls SHALL treat a
typed 404 as an already-closed remote rather than logging repeated snapshot
warnings. Existing retry behavior for transient network errors and durable
snapshot protection against empty replacement SHALL remain unchanged.

#### Scenario: First-attempt typed 404 closes session

- **WHEN** a terminal transition finalizes a session with no prior closure marker and the transcript fetch returns HTTP 404
- **THEN** the session record is marked closed and removed from the open set instead of remaining open forever

#### Scenario: Typed 404 on remote close is accepted

- **WHEN** session finalization attempts remote close and the remote server reports the session is already gone or closed
- **THEN** closure proceeds to record the persisted session closed without a warning loop

#### Scenario: Non-404 errors remain retryable

- **WHEN** transcript snapshot fails with a network or server error other than 404
- **THEN** the session remains open for a later retry and the failure is logged
