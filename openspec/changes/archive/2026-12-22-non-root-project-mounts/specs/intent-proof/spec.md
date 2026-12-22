# intent-proof Delta

## ADDED Requirements

### Requirement: Verifier socket is owned by the app runtime user

The intent proof verifier SHALL keep its root start and read-only project
mount for isolated Lean execution, and SHALL make its private Unix socket
accessible to the non-root app runtime user. On startup the verifier SHALL
create the socket parent directory as root-owned mode `0711`, bind the socket
with mode `0600`, and chown the socket file to the UID/GID named by
`UNICRON_LEAN_VERIFIER_SOCKET_UID` and `UNICRON_LEAN_VERIFIER_SOCKET_GID`
(defaulting to `1000:1000`). The Compose deployment SHALL pass the same
configured runtime UID/GID to both verifier services and the app service.

#### Scenario: App can reach the verifier socket as non-root

- **WHEN** the app and Lean verifier containers share the socket volume and
  both are configured with the host runtime UID/GID
- **THEN** the socket file is owned by that UID/GID with mode `0600`, the app
  can connect to it, and the verifier's root process can still manage and
  rebind the socket across restarts

#### Scenario: Verifier keeps root isolation and read-only project access

- **WHEN** the Lean verifier verifies an intent proof
- **THEN** the verifier still starts as root, its project mount remains
  read-only, authored Lean still runs as the isolated unprivileged UID, and
  the verifier does not create or modify files in the project mount
