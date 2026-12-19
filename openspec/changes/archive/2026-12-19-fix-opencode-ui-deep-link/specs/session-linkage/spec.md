# Spec Delta

## MODIFIED Requirements

### Requirement: Deep links to OpenCode

Each linked session SHALL offer a deep link that opens that session in
OpenCode. The OpenCode deep link SHALL be a same-origin URL on the dashboard's
own origin — served by the dashboard's OpenCode proxy through its `/opencode/`
UI mount with the session id in the `session` query parameter — so it works
from any browser location, without the browser holding OpenCode's basic-auth
credentials, and with OpenCode's relative web UI assets loading fully.

#### Scenario: Session deep link is shown
- **WHEN** a linked session appears on the ticket drill-down
- **THEN** it shows an OpenCode deep link to that session at
  `/opencode/?session=<session-id>`

#### Scenario: Deep link works from any browser location
- **WHEN** a user opens the board from a machine other than the one running the OpenCode server and follows a session's OpenCode deep link
- **THEN** the session opens through the dashboard's proxy, without a basic-auth prompt for OpenCode's password

#### Scenario: Deep link loads the OpenCode UI assets
- **WHEN** the browser follows the deep link
- **THEN** the OpenCode page's relative scripts, WASM, and other assets resolve under the `/opencode/` mount and are served through the dashboard proxy as their real asset content, not the SPA HTML fallback
