# Spec Delta

## MODIFIED Requirements

### Requirement: Session list shows model, effort, and closed state

The ticket drill-down's session list SHALL show each session's task model and
effort level next to its role and session id, and SHALL label closed sessions
as closed based on persisted state. A non-closed session SHALL show its
OpenCode deep link, while a closed session SHALL NOT show a dead OpenCode deep
link. The existing model and effort display SHALL preserve the documented
transcript selectors (`.msg-model`, `.msg-effort`,
`.msg-model-switched`).

#### Scenario: Session row shows model and effort badges
- **WHEN** a user opens a ticket drill-down containing a session with a recorded model and variant
- **THEN** the session row displays the model and effort level, and closed sessions are visibly labeled closed

#### Scenario: Closed session stays closed after reload
- **WHEN** a user reloads a ticket drill-down whose session was closed before the server restarted
- **THEN** the session row still shows the closed state and no longer offers an OpenCode deep link
