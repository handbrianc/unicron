# project-memory Specification

## Purpose

Project memory is a project-local, per-agent collection of Markdown files that
bakes applicable bestpractices guardrails into the active factory project,
reuses them across agent runs, rebuilds them when bestpractices changes, and
keeps them out of version control.

## Requirements

### Requirement: Project memory files live under the active project

Each role's project memory SHALL be a Markdown file at
`<project>/.unicron/memory/<role>.md` inside the ticket's active project root
(its stamped project, else the boot-time factory root), never inside the
Unicron checkout or process working directory. The file SHALL carry a
first-line HTML-comment JSON metadata header with a schema version, the role
slug, the bestpractices library fingerprint used to build it, the selected
document ids, the kept pieces with id, document id, and character length, and
the SHA-256 content digest of the rendered Markdown body, followed by a
Markdown body rendering each kept piece verbatim with a stable piece marker.
Memory reads and writes SHALL keep access confined to the active project:
they SHALL reject symlinked or escaped `.unicron` or `.unicron/memory`
directories, symlinked memory files, and role names that are not a single
safe file-name component. A ticket with no resolvable project root and a
loaded bestpractices library SHALL fail its step with a `project_memory_root`
failure stage instead of writing memory elsewhere.

#### Scenario: Memory file is written into the ticket project

- **WHEN** a role step with a loaded bestpractices library runs for a ticket
  stamped to a project root
- **THEN** its memory is read from and written to
  `<project>/.unicron/memory/<role>.md`, with metadata and verbatim piece
  Markdown in the file

#### Scenario: Rootless ticket never writes memory outside the project

- **WHEN** a role step with a loaded bestpractices library runs for a ticket
  that has no stamped project and no boot-time project root
- **THEN** the step fails with the `project_memory_root` failure stage and no
  memory file is written to the Unicron checkout or current directory

#### Scenario: Roles keep independent memory files

- **WHEN** different role agents run against the same project
- **THEN** each role reads and writes only its own
  `.unicron/memory/<role>.md` file

#### Scenario: Symlinked or escaped memory paths are rejected

- **WHEN** `.unicron` or `.unicron/memory` is a symlink, a memory file is a
  symlink, or a role name is not a single safe file-name component
- **THEN** memory reads and writes fail instead of following or writing
  outside the active project

### Requirement: Project memory is never included in version control

Project memory SHALL be excluded from the project's git repository. The
system SHALL idempotently add an anchored `/.unicron/memory/` pattern to the
repository's real `info/exclude` path resolved with
`git rev-parse --git-path info/exclude` (covering worktree `.git` files),
called unconditionally during project bootstrap/backfill for existing
projects and before every memory write. Memory writing SHALL refuse when any
`.unicron/memory` path is already tracked in the project repository. The
post-Done lifecycle commit SHALL stage project changes with a pathspec that
excludes `.unicron/memory` and SHALL fail closed if any memory path is
tracked. The post-verification project snapshot and lifecycle core-dump
cleanup SHALL skip `.unicron` internal state. When no `.git` exists the
exclusion helper SHALL be a no-op; once git exists a later bootstrap or
memory write installs the exclusion before the file can be committed.

#### Scenario: Bootstrap and backfill install the exclusion

- **WHEN** a new project is bootstrapped or an existing bootstrapped project
  is backfilled
- **THEN** `.git/info/exclude` (or the worktree's resolved exclude path)
  contains the anchored `.unicron/memory/` pattern without removing existing
  entries or duplicating the pattern

#### Scenario: Worktree git layout is supported

- **WHEN** the project root is a git worktree whose `.git` is a file
- **THEN** the exclusion is written to the repository's resolved
  `info/exclude` path from `git rev-parse --git-path info/exclude`

#### Scenario: Lifecycle commit never includes memory

- **WHEN** the lifecycle finalizer commits project changes while memory files
  exist under `.unicron/memory/`
- **THEN** `git add -A` excludes `.unicron/memory`, the commit contains no
  memory file, and the memory files remain local

#### Scenario: Tracked memory is refused

- **WHEN** `.unicron/memory` is already tracked in the project repository
- **THEN** memory writing and lifecycle commit fail closed naming the tracked
  memory path instead of modifying or committing it

#### Scenario: Lifecycle and post-verification internals skip memory

- **WHEN** post-verification file guard snapshots or core-dump cleanup walks
  the project
- **THEN** `.unicron` internal state is excluded from those checks

### Requirement: Bestpractices changes are detected per run

`SidecarLibrary` SHALL expose a deterministic SHA-256 fingerprint over a
format/schema version and every indexed document and piece in sorted order
(ids, paths, titles, summaries, headings, levels, and verbatim text). Role
runs SHALL resolve the current bestpractices library through a provider
before evaluating memory: the production provider SHALL reload/parse local
sidecar Markdown on each run and, for remote sources, check the remote HEAD
revision with a bounded `git ls-remote` while reusing the cached library
until the revision changes and reloading only on change. A startup-loaded
library carried without an associated checkout revision SHALL NOT be assumed
to match a remote HEAD: the provider SHALL reload on the first remote probe
when its revision is unknown. Stored memory metadata SHALL record the
fingerprint used to build it. Memory SHALL be
reused only when the stored fingerprint equals the current library
fingerprint and the file is otherwise valid; any bestpractices change SHALL
force a rebuild for that agent. Equal libraries SHALL produce equal
fingerprints and any added, removed, or edited document or piece SHALL change
the fingerprint.

#### Scenario: Unchanged bestpractices fingerprint reuses memory

- **WHEN** a role runs and the current bestpractices library fingerprint
  equals the stored memory fingerprint
- **THEN** the stored memory is reused and no bestpractices change rebuild is
  performed

#### Scenario: Changed bestpractices rebuilds agent memory

- **WHEN** any bestpractices document or piece changes between runs and the
  current library fingerprint differs from the stored memory fingerprint
- **THEN** the project memory for that agent is rebuilt from the current
  library and the new version is used for its guardrails

#### Scenario: Local sidecar changes are observed while running

- **WHEN** Markdown under the configured local sidecar `src/` changes while
  Unicron is running
- **THEN** the next role run resolves the updated library fingerprint and
  rebuilds memory as needed

#### Scenario: Remote sidecar reloads only on revision change

- **WHEN** the configured remote sidecar HEAD revision is unchanged between
  runs
- **THEN** the cached library is reused without recloning; when the revision
  changes the sidecar is cloned and reloaded for the new fingerprint

### Requirement: Per-agent memory is reused or rebuilt from role-focused selection

After an agent determines its ticket is needed and a non-empty bestpractices
library is loaded, the runner SHALL read the agent's project memory file:

- If the file is valid (schema, matching role, matching bestpractices
  fingerprint, parseable metadata, every listed piece marker present in the
  body, and the body matching the metadata's SHA-256 content digest), the
  runner SHALL reuse its Markdown body as the agent's guardrails and fill
  audit metadata from the header without running document or piece selection
  turns or selection model switches.
- If the file is missing, stale, mismatched, or corrupt, the runner SHALL
  rebuild it for this agent by running tool-free document-selection and
  piece-selection turns. The document-selection prompt SHALL use the active
  project's `AGENTS.md` and `openspec/config.yaml` context when present, the
  role, and the document catalog, and SHALL ask for all documents containing
  guidance applicable to the role's ongoing responsibilities in this
  project/stack/domain, preferring completeness over omission. The
  piece-pruning prompt SHALL offer only the selected documents' piece catalog
  and ask for every piece stating a requirement, guardrail, or best practice
  for the role or project stack/domain, explicitly not dropping role-wide
  guardrails because one ticket does not exercise them. Selection SHALL NOT
  be limited to the current ticket's details and SHALL NOT impose any
  character or token budget, length, or total-size hint.
- Selected pieces SHALL be resolved and applied in selection order with no
  budget cap; ancestor subsumption and unknown/duplicate ids remain omission
  reasons (`duplicate_subsumed`, `unknown`) and there SHALL be no over-budget
  omission reason. A valid empty selection SHALL write a memory file with the
  current fingerprint and empty document/piece lists and body so later runs
  reuse it.
- Memory SHALL be written atomically (same-directory temporary file then
  rename) only after complete selection success, after ensuring git
  exclusion. A write failure SHALL fail the step with a
  `project_memory_write` failure stage and no task prompt; a selection or
  model-switch failure SHALL NOT overwrite an existing valid memory file.
  When a selection model is configured, rebuild selection turns run under it
  and the role task model is restored before the task prompt; switch/restore
  failures fail the step without later prompts. Memory reuse skips those
  switches.

#### Scenario: Valid memory is reused without selection turns

- **WHEN** an agent's memory file matches the current bestpractices
  fingerprint and role
- **THEN** its stored Markdown body becomes the guardrails in the task
  prompt, no document or piece selection turns are sent, no selection model
  switch occurs, and the audit records memory reuse

#### Scenario: Stale or corrupt memory is rebuilt

- **WHEN** the memory file is missing, its schema/role differs, its
  bestpractices fingerprint is stale, its metadata is malformed, a listed
  piece marker is missing from its body, or the body's content digest does not
  match the stored digest (including a body truncated after a piece marker)
- **THEN** the runner rebuilds the memory with document and piece selection
  and atomically replaces the file on success

#### Scenario: Guardrails are not truncated by a budget

- **WHEN** the agent selects any number of pieces of any total size
- **THEN** every resolved selected piece is applied to the task prompt with
  no character or token budget prefix, no over-budget omission, and no
  budget/length framing in the selection prompt or catalog

#### Scenario: Empty selection is cached as project memory

- **WHEN** the agent answers `unicron-documents: none` or `unicron-pieces:
  none`
- **THEN** a valid memory file with the current fingerprint and no pieces is
  written and the task proceeds without extra pieces, and later runs reuse it

#### Scenario: Memory write failure fails closed

- **WHEN** writing the rebuilt memory file fails (including a tracked-memory
  refusal or unwritable project path)
- **THEN** the step fails with `project_memory_write` and delivers no task
  prompt, leaving any previous valid memory untouched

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
