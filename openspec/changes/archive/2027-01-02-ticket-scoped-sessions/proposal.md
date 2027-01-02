# Proposal — Ticket-scoped sessions

## Why

Unicron currently keys OpenCode session reuse to `(ticket_id, role)`: every
board status opens or reuses its own role-scoped session. A ticket therefore
accumulates one OpenCode session per role instead of one continuous
conversation. Context gathered by the planner and implementer is stranded in
separate sessions and the human watching a ticket must follow many sessions.

## What Changes

- One OpenCode session per ticket is reused across every status and role. When
  the ticket advances, Unicron switches the existing session's agent and model
  to the new role's agent definition and configured task model before
  delivering the needfulness prompt.
- Persist the session's project directory, current role/model, and a
  chronological role/model history in the session ledger (migration `0017`).
  On a successful switch the ledger is updated and the history appended.
- Ticket-scoped reuse detects directory mismatch or a remotely gone session
  (typed 404) and opens a fresh ticket session once; other agent/model switch
  failures fail the step with a named switch stage.
- Work admission and in-flight checks become ticket-wide: an open in-flight
  step for any role refuses duplicate work for that ticket while preserving
  strict project work order.
- Manual `Start session` reuses the ticket's open shared session by default
  (switching agent/model as needed) and accepts an explicit fresh option.
- Session listing and the board show the shared session's current role/model
  and its recent role history; durable transcripts render `agent-switched`
  entries alongside `model-switched` entries.
- Add the `UNICRON_SESSION_SCOPE` runtime knob (`ticket` default, `role`
  fallback) so deployments can keep the previous `(ticket, role)` reuse
  behavior.
- Update the OpenCode stub and server/core/orchestrator tests, and sync the
  session-linkage, agent-orchestration, and factory-configuration specs.

## Capabilities

### Modified Capabilities

- `session-linkage`: one ticket-scoped session reused across statuses with
  agent/model switching and role history, replacing one-session-per-role reuse.
- `agent-orchestration`: ticket-wide admission/in-flight checks and switching
  during reuse, with role-scoped reuse available through configuration.
- `factory-configuration`: `UNICRON_SESSION_SCOPE` env knob.
