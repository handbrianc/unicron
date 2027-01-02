# project-memory delta

## ADDED Requirements

### Requirement: Sidecar libraries and resolved bundles cache by source state

Sidecar providers SHALL cache parsed libraries and resolved bundle manifests by
source path and observed metadata/content digest, re-checking local source
state before reuse while observing local changes and remote HEAD changes as
specified by bestpractices change detection. Local file/manifest changes SHALL
invalidate the cached parse and bundles; remote HEAD changes SHALL force a
reload; existing project-memory fingerprint reuse/rebuild rules SHALL still
apply to the resolved library.

#### Scenario: Unchanged sidecar source reuses parsed library

- **WHEN** a role step runs and the local sidecar files and manifest metadata/digest are unchanged since the last parse
- **THEN** the cached parsed library and resolved bundles are reused without reparsing every role step

#### Scenario: Changed sidecar source invalidates cache

- **WHEN** a local sidecar document/piece or `bundles.json` changes
- **THEN** the cached library and bundles are reparsed/re-resolved before the role prompt uses them, and a new fingerprint rebuilds stale memory

#### Scenario: Remote sidecar still reloads on revision change

- **WHEN** the configured remote sidecar HEAD revision changes between role steps
- **THEN** the library is cloned/reloaded and the new fingerprint invalidates dependent memory
