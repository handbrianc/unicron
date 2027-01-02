# Design — Ticket-scoped sessions

## Context

OpenCode sessions already support switching the active agent
(`POST /api/session/{id}/agent`) and model (`POST /api/session/{id}/model`),
recording `agent-switched` / `model-switched` transcript messages. Unicron's
`OpenCodeSessionGateway` already implements `switch_model`; `switch_agent` is
missing from the `SessionGateway` port. The session ledger (`sessions` table)
currently stores one role per row and matches reusable sessions by
`(ticket_id, role)`.

## Decisions

- **Keep `SessionHandle` unchanged (D1).** `SessionHandle` has many literal
  sites. `StoredSession` and new `SessionStore` methods carry the ticket-scoped
  state instead: `directory`, `current_role` (the `handle.role` field is
  updated in the ledger when the session switches), and
  `role_history: Vec<SessionRoleStep>` (`role`, `model`, `switched_at`).
- **Ledger migration `0017` (D2).** Add `sessions.directory TEXT NULL`; add
  `session_roles` (session id FK, role CHECK, model, switched_at) and an index
  on `(session_id, id)`. `record_opened` inserts the initial role/model history
  row; `record_switch` updates `sessions.role`/`model` and appends a history
  row. `record_opened_in` records the directory (defaulting to `record_opened`
  for simple doubles). Existing rows have no history rows; listing falls back
  to the current handle row.
- **Ticket-scoped reuse by default (D3).** `SessionScope` (`Ticket` default,
  `Role` fallback via `UNICRON_SESSION_SCOPE`) lives in `unicron-config`.
  `AppServices` reads the scope from `SessionRegistry` (so test literals do
  not grow a field); `RunnerOptions` carries it to the runner. Ticket scope:
  admission selects `latest_open_for_ticket`; the runner reuses the open
  session regardless of role/model, checking directory compatibility only when
  the stored directory is known. Role scope keeps the existing
  `(ticket, role)` + model-match behavior and opens fresh on mismatch.
- **Switch sequence (D4).** Before the needfulness prompt on a reused session,
  the runner calls `switch_agent` when the role differs and `switch_model`
  when the model differs (agent first, then model). A typed remote-gone error
  closes the ledger row and opens one fresh session; other switch failures
  fail the step with stage `agent_switch` or `model_switch`. After successful
  switches the runner records the switch in the ledger (current role/model +
  history). The step marker is claimed/refreshed as before.
- **Ticket-wide admission (D5).** In ticket scope, duplicate-step refusal and
  in-flight checks consider every open session for the ticket (any role)
  whose step marker is after the ticket's last save. Strict project work order
  is unchanged. Role scope keeps the existing role-scoped checks.
- **Manual session policy (D6).** In ticket scope, `open_session` reuses the
  ticket's latest open non-closing session by default, switching agent/model
  if needed and updating the ledger; `fresh: true` forces a new session. Role
  scope keeps always opening fresh.
- **Mirroring and display (D7).** Session titles keep the
  `unicron <role> for ticket <id>` convention so `session.created` still
  binds the ticket with its opening role; the ledger carries the current
  role/model and history, and a different opening-role bind for the same
  session id remains refused as a double bind. The server detail merge takes
  the current role/model and role history from the ledger. `SessionInfo` adds
  `role_history`; the board shows the current role and history;
  `agent-switched` transcript entries render with dedicated styling.
- **Stub and tests (D8).** The OpenCode stub gains
  `POST /api/session/{id}/agent`, updating the session detail and appending an
  `agent-switched` message. Tests cover core ledger history, gateway switching,
  runner reuse/switch/gone handling, server admission/list/open policy, config
  parsing, and stub behavior.

## Risks

- Existing tests assume role-scoped reuse in places; they are updated to the
  new ticket-scoped default, with role-scope config tests preserving the
  fallback contract.
- A role switch on a shared session leaves the OpenCode title naming the
  original role; the ledger and UI show the current role and history, and the
  title remains only a ticket binding key.
