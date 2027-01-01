# factory-configuration Delta

## ADDED Requirements

### Requirement: Startup initializes a missing host projects directory

When the host-side startup wrapper (`unicron up`) resolves a host bind-mount
source for the projects mount (`UNICRON_PROJECTS_HOST_PATH`, defaulting to
`~/projects`) and that directory does not exist, the wrapper SHALL create it
before starting the host tool bridge and running `docker compose up`. The
newly created directory SHALL be owned by the host runtime identity: the
configured `UNICRON_UID`/`UNICRON_GID` when set and non-empty, otherwise the
invoking host account's effective UID/GID, falling back to a non-root
`1000:1000` identity when the invoking account is root; the reserved maximum
32-bit value SHALL be rejected for either ID. The wrapper SHALL pass the
resolved `UNICRON_UID`/`UNICRON_GID` values to the `docker compose`
subprocess so the app runtime matches the host identity when those variables
were unset or empty, while preserving explicit configuration. `.env` values
interpolated from the runtime identity SHALL resolve under that same effective
identity environment so the wrapper's projects mount and bridge plan matches
Compose, with that initially resolved identity remaining authoritative for the
final plan. Existing host
bind-mount directories SHALL NOT be chowned and their existing contents SHALL
keep their ownership. Selecting the Docker-managed named volume
(`UNICRON_PROJECTS_HOST_PATH=projects`) SHALL NOT trigger host directory
creation. If the target ownership cannot be applied, startup SHALL fail with
actionable guidance and remove the freshly created empty directory so a
corrected retry recreates it with the intended ownership. `README.md` SHALL
document that `unicron up` creates a missing host projects directory with host
runtime ownership, that existing host bind directories and contents are not
migrated, and that plain `docker compose up` requires pre-creating the host
directory.

#### Scenario: Missing default host projects directory is created with host ownership

- **WHEN** `unicron up` starts and the resolved host projects directory (default `~/projects`) does not exist
- **THEN** the wrapper creates the directory before Compose runs, owned by the configured runtime UID/GID or the invoking host account, and passes the resolved UID/GID to Compose so first-start dashboard project creation succeeds without a manual `chown`

#### Scenario: Existing host bind-mount directory is preserved

- **WHEN** the resolved host projects directory already exists
- **THEN** the wrapper leaves its ownership and existing contents unchanged

#### Scenario: Named projects volume skips host directory creation

- **WHEN** `UNICRON_PROJECTS_HOST_PATH` is set to `projects`
- **THEN** the wrapper does not create or modify a host projects directory

#### Scenario: Unusable configured ownership fails actionably

- **WHEN** the configured `UNICRON_UID`/`UNICRON_GID` is invalid or the invoking account cannot assign the newly created directory to the configured runtime identity
- **THEN** startup fails before Compose with actionable guidance and does not leave the fresh empty directory behind
