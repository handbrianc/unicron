# Spec Delta

## REMOVED Requirements

### Requirement: Deep links to OpenChamber and OpenCode
**Reason**: Unicron no longer supports OpenChamber; the dashboard's same-origin
OpenCode proxy is the only session deep-link path.
**Migration**: Remove any OpenChamber configuration and follow the replacement
OpenCode-only requirement below.

## ADDED Requirements

### Requirement: Deep links to OpenCode

Each linked session SHALL offer a deep link that opens that session in
OpenCode. The OpenCode deep link SHALL be a same-origin URL on the dashboard's
own origin — served by the dashboard's OpenCode proxy — so it works from any
browser location and without the browser holding OpenCode's basic-auth
credentials.

#### Scenario: Session deep link is shown
- **WHEN** a linked session appears on the ticket drill-down
- **THEN** it shows an OpenCode deep link to that session

#### Scenario: Deep link works from any browser location
- **WHEN** a user opens the board from a machine other than the one running the OpenCode server and follows a session's OpenCode deep link
- **THEN** the session opens through the dashboard's proxy, without a basic-auth prompt for OpenCode's password
