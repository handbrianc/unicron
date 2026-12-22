# factory-configuration Delta

## MODIFIED Requirements

### Requirement: Compose projects volume is host-mountable at an environment-specified path

The Compose deployment SHALL source the app and Lean verifier projects mounts
from the host directory named by `UNICRON_PROJECTS_HOST_PATH` when set and
non-empty, and SHALL default to `~/project` (the `project` directory under the
home directory of the host running Compose) when the variable is unset or
empty, bind-mounting that host directory into both services. The
Docker-managed named volume `projects` SHALL remain available when
`UNICRON_PROJECTS_HOST_PATH` names it. The app mount SHALL be writable and the
Lean verifier mount SHALL be read-only. `UNICRON_PROJECTS_ROOT` SHALL set the
in-container projects root for the app and the mount target and allowlisted
root (`UNICRON_LEAN_VERIFIER_ROOTS`) for the Lean verifier, both defaulting to
`/projects`.

#### Scenario: Host host-path is configured

- **WHEN** `UNICRON_PROJECTS_HOST_PATH` names a host directory
- **THEN** Compose bind-mounts that directory into the app (writable) and the Lean verifier (read-only)

#### Scenario: Host path is unset or empty

- **WHEN** `UNICRON_PROJECTS_HOST_PATH` is unset or empty
- **THEN** the app and Lean verifier bind-mount the host's `~/project` directory (expanded to its absolute path) instead of using the named volume

#### Scenario: Named volume is selected explicitly

- **WHEN** `UNICRON_PROJECTS_HOST_PATH` is set to `projects`
- **THEN** the app and Lean verifier use the Docker-managed named volume `projects`

#### Scenario: Container root path is configured

- **WHEN** `UNICRON_PROJECTS_ROOT` is set
- **THEN** both services mount the projects source at that absolute path, the app's projects root is that path, and the Lean verifier allowlists and read-only mounts that same path

#### Scenario: Host and container paths match for external OpenCode

- **WHEN** `UNICRON_PROJECTS_HOST_PATH` and `UNICRON_PROJECTS_ROOT` are set to the same absolute host path
- **THEN** projects are visible on the host and at the same absolute path in the app, the Lean verifier, and a host OpenCode server, satisfying path-addressed session and proof requests
