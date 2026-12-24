# Spec Delta

## MODIFIED Requirements

### Requirement: Deep links to OpenCode

Each linked session that is still open in OpenCode SHALL offer a deep link
that opens that session in OpenCode. The OpenCode deep link SHALL be a
same-origin URL on the dashboard's own origin — served by the dashboard's
OpenCode proxy through its `/opencode/` UI mount with the session id in the
`session` query parameter — so it works from any browser location, without the
browser holding OpenCode's basic-auth credentials, and with OpenCode's relative
web UI assets loading fully. A closed session SHALL remain listed and keep its
durable transcript access, but SHALL NOT offer an OpenCode deep link, because
Unicron deletes the session from OpenCode when it closes it.

#### Scenario: Session deep link is shown
- **WHEN** a linked session that is not closed appears on the ticket drill-down
- **THEN** it shows an OpenCode deep link to that session at
  `/opencode/?session=<session-id>`

#### Scenario: Closed session has no dead deep link
- **WHEN** a linked session is closed
- **THEN** its row shows the closed state and offers no OpenCode deep link, while its transcript remains viewable

#### Scenario: Deep link works from any browser location
- **WHEN** a user opens the board from a machine other than the one running the OpenCode server and follows a live session's OpenCode deep link
- **THEN** the session opens through the dashboard's proxy, without a basic-auth prompt for OpenCode's password, and its interactive terminal WebSocket connects through the proxy

#### Scenario: Deep link loads the OpenCode UI assets
- **WHEN** the browser follows the deep link
- **THEN** the OpenCode page's relative scripts, WASM, and other assets resolve under the `/opencode/` mount and are served through the dashboard proxy as their real asset content, not the SPA HTML fallback

### Requirement: Session rows show task model, effort, and persisted closed state

Every linked session SHALL display its role, session id, its task model
(`provider/model`), its effort level (the model reference's `#variant`, or
`default` when absent), and whether it is active, idle, or closed. A linked
session that is not closed SHALL also display its OpenCode deep link; a closed
session SHALL NOT display an OpenCode deep link. The closed state SHALL come
from the persisted session state so a session closed before a server restart
still shows as closed afterwards, and a session without a recorded model SHALL
still render with an explicit unknown-model indication rather than
disappearing.

#### Scenario: Session shows model and effort
- **WHEN** a ticket drill-down lists a session whose recorded task model is `litellm/deepseek-ai/DeepSeek-V4-Flash#high`
- **THEN** the session row shows the model `litellm/deepseek-ai/DeepSeek-V4-Flash` and the effort level `high`

#### Scenario: Session without a variant shows default effort
- **WHEN** a listed session's task model has no `#variant` suffix
- **THEN** its effort level is displayed as `default`

#### Scenario: Model-less historical session remains listed
- **WHEN** a listed session has no recorded model
- **THEN** the session row remains listed and visibly indicates the model is unknown

#### Scenario: Closed state survives a restart
- **WHEN** a session was closed before the server restarted and is loaded from persisted session state afterwards
- **THEN** the ticket drill-down still shows that session as closed rather than open and omits its OpenCode deep link
