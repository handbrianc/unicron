# Spec Delta

## ADDED Requirements

### Requirement: Transcripts show model and effort level

The transcript pane SHALL display the model and effort level for each
assistant message and SHALL record model changes as a transition from the
previous model and effort to the new one. OpenCode model references name the
provider and model id; the optional `#variant` (OpenCode's effort-level
selector) is displayed as the effort level, with `default` shown when the
variant is absent. The persisted transcript snapshot SHALL retain this model
metadata and model-switch records so the mirrored fallback for a closed
session shows them too.

#### Scenario: Assistant message shows its model and effort

- **WHEN** a linked session's assistant message carries a model reference
  from OpenCode
- **THEN** the transcript renders the model (`provider/id`) and its effort
  level (the variant, or `default` when absent) with that message

#### Scenario: Model change shows from what to what

- **WHEN** OpenCode's transcript contains a `model-switched` message with
  previous and current model references
- **THEN** the transcript renders a model-change entry showing the previous
  model and effort and the new model and effort

#### Scenario: Model switch without a previous reference

- **WHEN** a `model-switched` message has no previous model reference
- **THEN** the transcript renders the new model and effort without a from
  side

#### Scenario: Closed-session fallback retains model metadata

- **WHEN** a linked session is closed and its transcript is served from the
  mirrored snapshot
- **THEN** assistant entries retain their model and effort and model-switch
  entries retain the previous and new model and effort
