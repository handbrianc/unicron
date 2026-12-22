# factory-configuration Delta

## ADDED Requirements

### Requirement: Compose project mounts run as the host runtime user

The Compose services that write to project mounts (`app`, `stub-opencode`, and
`e2e-app`) SHALL run as the host UID/GID configured by `UNICRON_UID` and
`UNICRON_GID`, defaulting to `1000:1000` when unset or empty, so files and
directories created in the projects mount are owned by the host user running
Unicron instead of root. Non-verifier runtime images SHALL default to UID/GID
`1000:1000` and SHALL provide a writable `/home/unicron` home (with `HOME`
set to it) and a matching `unicron` passwd/group entry so OpenCode, git,
OpenSpec, and CodeGraph run without root. `README.md` SHALL document setting
`UNICRON_UID`/`UNICRON_GID` from the host identity (including `.env`), creating
the host projects directory with user ownership, and the one-time ownership
migration for project trees created by an older root-running container.

The OpenCode global provider config mount SHALL use the non-root home path
`/home/unicron/.config/opencode/opencode.json` rather than
`/root/.config/opencode/opencode.json`.

#### Scenario: App runs as the configured host user

- **WHEN** Compose starts the `app` service with `UNICRON_UID` and
  `UNICRON_GID` set to the host user's ids (or unset, defaulting to
  `1000:1000`)
- **THEN** the long-running `unicron` and spawned OpenCode processes run as
  that UID/GID, not root

#### Scenario: Files written to the projects mount are host-owned

- **WHEN** the app or e2e services create or modify files under the mounted
  projects directory
- **THEN** the created files are owned by the host user's UID/GID on the host
  and are editable by that user

#### Scenario: Non-root home supports OpenCode configuration

- **WHEN** the app image runs as the non-root runtime user
- **THEN** `HOME` is `/home/unicron`, the home directories needed by tool
  caches are writable, and a provider config mounted at
  `/home/unicron/.config/opencode/opencode.json` is readable by OpenCode

#### Scenario: e2e Compose harness uses the runner identity

- **WHEN** the Compose e2e harness starts its services
- **THEN** it passes the test runner's UID/GID as `UNICRON_UID`/`UNICRON_GID`
  so the fixture project mount and container processes agree on ownership
