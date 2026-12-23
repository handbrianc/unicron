# Spec Delta

## ADDED Requirements

### Requirement: Saved transcripts record structured tool observability

Durable transcript entries for assistant tool calls and shell messages SHALL
retain structured tool-call records containing the tool name, bounded
redacted/truncated arguments, status, exit status when available, bounded
redacted/truncated output with an explicit truncation flag and an `output_ref`
identifying the source invocation, and any error text. Secrets, bearer tokens,
credential assignments, and URL userinfo SHALL be redacted before persistence.
Oversized arguments/output/errors SHALL be truncated with an explicit
truncation indication rather than stored unbounded. Existing rows without the
optional tool records SHALL decode and render unchanged. The closed-session
fallback SHALL reconstruct structured tool parts from the stored records, and
the transcript board SHALL display each tool block's exit status, truncation
state, and output reference when present.

#### Scenario: Assistant tool call retains arguments, output, and reference
- **WHEN** a snapshotted assistant message includes a completed tool call with input, result content, and metadata
- **THEN** the stored transcript entry contains a structured tool record with its name, redacted input, status, redacted output, truncation flag, and output reference, and the fallback renders it as a structured tool part

#### Scenario: Shell message preserves exit and truncation
- **WHEN** a snapshotted shell message carries an exit value and output exceeding the storage bound
- **THEN** the stored tool record preserves the exit value, truncated redacted output, truncation flag, and output reference

#### Scenario: Secrets are redacted before storage
- **WHEN** tool arguments or output contain a bearer token, credential environment assignment, common API token prefix, or URL password
- **THEN** the persisted tool record replaces the secret with a redaction marker while retaining the surrounding diagnostic text

#### Scenario: Legacy transcript rows remain readable
- **WHEN** a stored transcript row predates tool records and carries no tool field
- **THEN** it decodes and renders as before without error

### Requirement: Saved transcripts include explicit ticket context

When snapshotting a session whose ticket carries meaningful context — guided
intake, a linked proposal, or current-state documentation — the server SHALL
include a dedicated ticket-context transcript entry containing the ticket
title, status, intake if present, linked change id, and bounded excerpts of the
proposal and current-state documentation. The context entry SHALL survive the
closed-session fallback and be ordered chronologically with the transcript;
raw tickets without such context do not require an extra entry.

#### Scenario: Snapshot records ticket context
- **WHEN** a session for a ticket with intake or a linked proposal is snapshotted
- **THEN** the durable transcript contains a context entry with the ticket's title and context summary, available in the closed-session fallback

#### Scenario: Context survives fallback
- **WHEN** OpenCode is unreachable or the session is closed and the transcript is served from the store
- **THEN** the fallback includes the saved ticket-context entry in chronological order
