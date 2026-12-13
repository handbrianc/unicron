# Spec Delta

## MODIFIED Requirements

### Requirement: Deep links to OpenChamber and OpenCode

Each linked session SHALL offer a deep link that opens that session in
OpenChamber when OpenChamber is configured, and in OpenCode otherwise. The
OpenCode deep link SHALL be a same-origin URL on the dashboard's own origin
— served by the dashboard's OpenCode proxy — so it works from any browser
location and without the browser holding OpenCode's basic-auth credentials.

#### Scenario: OpenChamber configured
- **WHEN** OpenChamber is configured and reachable
- **THEN** every linked session shows a working deep link to that session in OpenChamber

#### Scenario: OpenChamber not configured
- **WHEN** OpenChamber is not configured
- **THEN** deep links to OpenChamber are hidden, the board states it is not connected, and each session's OpenCode deep link opens that session on the dashboard's own origin while inline transcripts still work

#### Scenario: Deep link works from any browser location
- **WHEN** a user opens the board from a machine other than the one running the OpenCode server and follows a session's OpenCode deep link
- **THEN** the session opens through the dashboard's proxy, without a basic-auth prompt for OpenCode's password
