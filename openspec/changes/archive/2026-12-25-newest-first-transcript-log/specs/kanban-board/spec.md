# Spec Delta

## REMOVED Requirements

### Requirement: Transcript renders normalized chronological messages

**Reason**: The transcript pane now displays the most recent entry at the top
instead of oldest-first.

**Migration**: Replaced by the "Transcript renders normalized newest-first
messages" requirement below; the API contract still returns entries
oldest-first.

## ADDED Requirements

### Requirement: Transcript renders normalized newest-first messages

The transcript pane SHALL display messages in reverse chronological order
with the most recent entry at the top regardless of the server's raw ordering,
SHALL suppress blank or unrenderable rows, and SHALL present a session's
system prompt as a collapsed detail block instead of an empty or raw row.
Assistant model/effort labels, model-switch entries, tool output, run markers,
inline subagent transcripts, and live updates SHALL remain visible as
specified.

#### Scenario: Out-of-order response renders newest-first

- **WHEN** the transcript API returns messages in non-chronological order
- **THEN** the pane renders them newest-first by timestamp with the most
  recent entry at the top

#### Scenario: Blank message rows are not rendered

- **WHEN** a message has an unknown or generic kind with no renderable text or parts
- **THEN** the pane renders no blank row for it

#### Scenario: System prompt appears collapsed

- **WHEN** a transcript contains a system prompt message
- **THEN** the pane presents it as a collapsed detail block that the user can expand
