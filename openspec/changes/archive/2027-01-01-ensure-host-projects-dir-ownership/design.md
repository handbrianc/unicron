# Design

## Context

`unicron up` is the host-side wrapper around `docker compose up`. It already
resolves `UNICRON_PROJECTS_HOST_PATH` (`~` and relative paths resolved on the
host, defaulting to `~/projects`) into the bridge path map. The app and Lean
verifier bind-mount the same source; the app's entrypoint deliberately never
chowns host bind mounts and only initializes the named `projects` volume root.
Docker creates a missing bind source itself as `root:root`, leaving the
non-root app runtime unable to create projects under it.

## Goals / Non-Goals

**Goals:**
- Create a missing host bind source for the projects mount before Docker
  Compose starts containers, owned by the runtime identity under which the app
  writes projects.
- Never change ownership of an existing host bind directory or its contents.
- Keep named-volume behavior (`UNICRON_PROJECTS_HOST_PATH=projects`) unchanged.
- Document the wrapper creation behavior and cover it with unit and
  integration tests.

**Non-Goals:**
- Creating host bind directories when an operator invokes plain
  `docker compose up` directly; Compose has no host hook to set ownership
  before bind creation, and `README.md` documents pre-creating the directory in
  that path.
- Recursively migrating ownership of legacy root-owned project trees or named
  volumes.
- Adding a separate Compose init service or image.

## Decisions

### D1 — Create the directory in the `unicron up` host wrapper

Extend the resolved startup plan with the host bind source path (absent for
the named-volume selection) and resolve it only in `compose_up` before the
host bridge and Docker Compose start. The wrapper runs on the host with access
to the invoking account's filesystem identity and sees whether the path
already exists, unlike the container entrypoint which cannot reliably
distinguish a freshly Docker-created bind source from a pre-existing empty
directory.

Rejected alternatives:

- Container entrypoint chown: cannot distinguish a missing directory Docker
  just created from an existing host directory that must not be chowned, and
  would violate the existing "never chown host bind mounts" contract.
- Separate Compose init service: forbidden by the single-image/no-projects-init
  specification and would still need host identity coordination.
- Blind recursive chown of the bind source: violates the requirement to leave
  existing contents and ownership untouched.

### D2 — Ownership target follows configured runtime identity with host fallback

Resolve `UNICRON_UID` and `UNICRON_GID` (process environment over `.env`,
empty values falling through to defaults) with validation as non-negative
integer IDs below the reserved 32-bit maximum. When unset, default to the
invoking process's effective UID/GID, falling back to the non-root
`1000:1000`/resolved UID identity when the invoking identity is root (matching
the e2e identity rules and Compose's non-root runtime expectation). This makes
a normal host invocation create a directory owned by that host account while
honoring explicit UID/GID configuration. The wrapper also passes those resolved
`UNICRON_UID`/`UNICRON_GID` values to the `docker compose` subprocess, so when
the variables were unset or empty the app runs as the same host identity that
owns the new directory instead of Compose's `1000:1000` fallback; explicit
configuration resolves to the same values and is preserved. The identity
resolved from the raw dotenv pass is authoritative: `.env` values are
re-parsed with that same effective identity available to interpolation before
planning paths and path maps, and the final plan uses those same resolved
values rather than re-deriving an identity from the re-parsed map. Values such
as `UNICRON_PROJECTS_HOST_PATH=/tmp/projects-${UNICRON_UID:-1000}`—including
cross-ID references such as `UNICRON_GID=${UNICRON_UID:-1000}` before a later
`UNICRON_UID` assignment—therefore resolve to the same path and identity in
the wrapper plan and in the Compose subprocess.

Create parents separately, then use `create_dir` for the final directory and
treat `AlreadyExists` as an existing path without changing ownership or
removing it. After creating only a missing directory, capture the directory's
device/inode identity, verify it again while opening the directory without
following symlinks, and apply `fchown` only to that verified directory when its
owner/group differs from the target. If the invoking account cannot perform
that change, remove the fresh empty directory (only while it still has the
captured identity) and fail with actionable guidance naming
`UNICRON_UID`/`UNICRON_GID`; a corrected retry then sees the path as missing
and creates it correctly. Existing paths are never chowned, and only the new
top-level projects directory is modified (not parents or contents).

### D3 — Preserve existing path semantics

An existing directory (or symlink resolving to a directory) is returned
untouched. A non-directory path is refused with a clear error. Named-volume
selection skips host directory creation while still resolving and forwarding
the runtime identity to Compose. `UNICRON_PROJECTS_ROOT` continues to control
only the in-container mount target and verifier allowlist.

## Risks / Trade-offs

- An operator running plain `docker compose up` on a fresh host still gets a
  root-owned bind source from Docker. Mitigation: `README.md` and Compose
  comments direct fresh startup through `unicron up` and document pre-creating
  the directory for plain Compose usage.
- A non-root invoking account with a conflicting configured `UNICRON_UID` or
  `UNICRON_GID` cannot set ownership to another user without privileges.
  Mitigation: fail early with actionable guidance and remove the fresh empty
  directory so a retry with corrected IDs succeeds; running as root can apply
  the configured IDs directly.
- Creating the directory before bridge startup means a failed ownership check
  prevents containers from starting with a broken projects mount. Mitigation:
  clear error text and rollback of the fresh empty directory.
