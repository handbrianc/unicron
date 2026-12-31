# project-memory Delta

## MODIFIED Requirements

### Requirement: Project memory files live under the active project

Project memory SHALL consist of a shared base file at
`<project>/.unicron/memory/base.md` and one role overlay per role at
`<project>/.unicron/memory/<role>.md` inside the ticket's active project root
(its stamped project, else the boot-time factory root), never inside the
Unicron checkout or process working directory. Each file SHALL carry a
first-line HTML-comment JSON metadata header with a schema version, scope
(`base` or `role`), the role slug for role overlays, the bestpractices library
fingerprint used to build it, the kept pieces with id, document id, and
character length, and the SHA-256 content digest of the rendered Markdown
body; role overlays SHALL also record the content digest of the base body they
compose with. Each body SHALL render its kept pieces verbatim with a stable
piece marker. Memory reads and writes SHALL keep access confined to the active
project: they SHALL reject symlinked or escaped `.unicron` or
`.unicron/memory` directories, symlinked memory files, and role names that are
not a single safe file-name component. A ticket with no resolvable project
root and a loaded bestpractices library SHALL fail its step with a
`project_memory_root` failure stage instead of writing memory elsewhere.

#### Scenario: Memory file is written into the ticket project

- **WHEN** a role step with a loaded bestpractices library runs for a ticket
  stamped to a project root
- **THEN** the shared base is read from or written to
  `<project>/.unicron/memory/base.md` and the role overlay from or to
  `<project>/.unicron/memory/<role>.md`, with metadata and verbatim piece
  Markdown in each file

#### Scenario: Rootless ticket never writes memory outside the project

- **WHEN** a role step with a loaded bestpractices library runs for a ticket
  that has no stamped project and no boot-time project root
- **THEN** the step fails with the `project_memory_root` failure stage and no
  memory file is written to the Unicron checkout or current directory

#### Scenario: Roles keep independent memory files

- **WHEN** different role agents run against the same project
- **THEN** each role reads the shared base and writes only its own
  `.unicron/memory/<role>.md` overlay, while the runner atomically creates or
  replaces the shared base once per bestpractices fingerprint

#### Scenario: Symlinked or escaped memory paths are rejected

- **WHEN** `.unicron` or `.unicron/memory` is a symlink, a memory file is a
  symlink, or a role name is not a single safe file-name component
- **THEN** memory reads and writes fail instead of following or writing
  outside the active project

### Requirement: Bestpractices changes are detected per run

`SidecarLibrary` SHALL expose a deterministic SHA-256 fingerprint over a
format/schema version, the sidecar bundle manifest, and every indexed document
and piece in sorted order (ids, paths, titles, summaries, headings, levels,
and verbatim text). Role runs SHALL resolve the current bestpractices library
through a provider before evaluating memory: the production provider SHALL
reload/parse local sidecar Markdown and the bundle manifest on each run and,
for remote sources, check the remote HEAD revision with a bounded
`git ls-remote` while reusing the cached library until the revision changes
and reloading only on change. A startup-loaded library carried without an
associated checkout revision SHALL NOT be assumed to match a remote HEAD: the
provider SHALL reload on the first remote probe when its revision is unknown.
Stored base and role memory metadata SHALL record the fingerprint used to
build it. Memory SHALL be reused only when the stored fingerprint equals the
current library fingerprint and the files are otherwise valid; any
bestpractices document, piece, or bundle manifest change SHALL force a rebuild
for that agent. Equal libraries and manifests SHALL produce equal
fingerprints and any added, removed, or edited document, piece, or bundle
entry SHALL change the fingerprint.

#### Scenario: Unchanged bestpractices fingerprint reuses memory

- **WHEN** a role runs and the current bestpractices library and bundle
  manifest fingerprint equals the stored memory fingerprint
- **THEN** the stored base and role memory are reused and no bestpractices
  change rebuild is performed

#### Scenario: Changed bestpractices rebuilds agent memory

- **WHEN** any bestpractices document, piece, or bundle entry changes between
  runs and the current library fingerprint differs from the stored memory
  fingerprint
- **THEN** the project memory for that agent is rebuilt deterministically from
  the current library and manifest and the new version is used for its
  guardrails

#### Scenario: Manifest change invalidates memory

- **WHEN** only the selection metadata in the sidecar bundle manifest
  changes while every source document and piece stays identical
- **THEN** the fingerprint changes, the stored memory is stale, and the base
  and affected role overlays are rebuilt

#### Scenario: Local sidecar changes are observed while running

- **WHEN** Markdown under the configured local sidecar `src/` or its bundle
  manifest changes while Unicron is running
- **THEN** the next role run resolves the updated library fingerprint and
  rebuilds memory as needed

#### Scenario: Remote sidecar reloads only on revision change

- **WHEN** the configured remote sidecar HEAD revision is unchanged between
  runs
- **THEN** the cached library and manifest are reused without recloning; when
  the revision changes the sidecar is cloned and reloaded for the new
  fingerprint

## REMOVED Requirements

### Requirement: Per-agent memory is reused or rebuilt from role-focused selection

**Reason**: Runtime document and piece selection was expensive, duplicated
most selected content across roles, and produced non-deterministic
attestation behavior; Pong's eight role memories contained 833 piece
selections of 315 unique pieces (62.8% duplicated characters) after 19m18s of
selection turns. Deterministic sidecar role bundles replace it.

**Migration**: Use the deterministic bundle-backed memory requirement below
together with the sidecar bundle manifest contract in `factory-configuration`;
there are no document-selection or piece-pruning turns, no selection markers,
and no selection model switches.

## ADDED Requirements

### Requirement: Per-agent memory is built deterministically from the sidecar role bundle

After an agent determines its ticket is needed and a non-empty bestpractices
library is loaded, the runner SHALL read the sidecar bundle manifest and build
or reuse memory without any LLM selection turn:

- The shared base memory (`base.md`) SHALL contain the resolved universal
  bundle pieces in manifest order; the role overlay (`<role>.md`) SHALL contain
  the resolved role bundle pieces in manifest order, excluding any piece
  already present in the universal base and applying ancestor subsumption.
  Limits SHALL be enforced before writing: the universal bundle SHALL contain
  at most 20 pieces and at most 8,000 characters; a role bundle SHALL contain
  at most 25 pieces and at most 10,000 characters; the combined base plus role
  overlay for a role SHALL contain at most 40 pieces and at most 18,000
  characters. Oversized bundles SHALL fail closed rather than truncating.
- The bundle manifest SHALL be validated before writing: malformed or missing
  manifest, unsupported schema, non-array bundle entries, unknown piece ids,
  or a bundle exceeding a cap SHALL fail the step with a
  `bestpractices_bundle` failure stage and deliver no task prompt, leaving any
  existing valid memory untouched.
- Memory SHALL be reused when the shared base and role overlay both match the
  current schema (schema 2), scope, role, bestpractices fingerprint, metadata,
  piece markers, body SHA-256 digest, and—where applicable—the base body digest
  recorded in the role overlay. Otherwise the base and/or role overlay SHALL
  be built deterministically and written atomically (same-directory temporary
  file then rename) after ensuring git exclusion. Base reuse SHALL be shared
  across roles for the same fingerprint; a stale role overlay SHALL be rebuilt
  without rebuilding a valid base.
- A valid empty universal or role bundle SHALL write an empty-body memory file
  with the current fingerprint so later runs reuse it. There are no selection
  markers (`unicron-documents:`, `unicron-pieces:`), no document/piece
  selection turns, and no selection model switches; the role task model is
  used throughout the step. A write failure SHALL fail the step with a
  `project_memory_write` failure stage and no task prompt.

#### Scenario: Valid base and role memory are reused without LLM turns

- **WHEN** a needed role step finds a valid schema 2 base and role overlay
  matching the current bestpractices fingerprint and base digest
- **THEN** the task prompt carries the base plus role bodies as guardrails, no
  document or piece selection turn runs, no model switch occurs, and the audit
  marks both memory files reused

#### Scenario: Stale or missing memory is rebuilt deterministically

- **WHEN** the base or role overlay is missing, schema 1, stale, mismatched,
  or corrupt
- **THEN** the runner resolves the manifest's exact piece ids, writes the
  needed memory file(s) atomically, and uses their pieces for the task prompt
  guardrails

#### Scenario: Shared base is built once and reused across roles

- **WHEN** two different roles run against the same project and fingerprint
  with a valid shared base
- **THEN** each role reuses that base and builds only its own role overlay

#### Scenario: Role overlay avoids duplicating base pieces

- **WHEN** a role bundle lists a piece also listed in the universal bundle, or
  lists both an ancestor and a descendant piece
- **THEN** the base owns the universal piece and the role overlay stores only
  the non-duplicated resolved pieces in manifest order

#### Scenario: Oversized or invalid bundle fails closed

- **WHEN** the manifest is missing or malformed, names an unknown piece id, or
  exceeds a piece or character cap
- **THEN** the step fails with `bestpractices_bundle` naming the reason, no
  task prompt is delivered, and any existing valid memory remains untouched

#### Scenario: Legacy schema 1 memory is rebuilt

- **WHEN** a role finds a schema 1 memory file from the previous memory system
- **THEN** it is treated as stale and replaced by schema 2 base and role files
  built from the current manifest

#### Scenario: Memory write failure fails closed

- **WHEN** writing the rebuilt base or role memory file fails (including a
  tracked-memory refusal or unwritable project path)
- **THEN** the step fails with `project_memory_write` and delivers no task
  prompt, leaving any previous valid memory untouched

### Requirement: Local bestpractices lookup library supports on-demand reading

When a non-empty bestpractices library is loaded, the runner SHALL materialize
a local-only lookup file at `<project>/.unicron/bestpractices/library.md`
containing every indexed piece verbatim with its stable piece marker and the
library fingerprint in a metadata header. The file SHALL be reused when its
fingerprint, metadata, markers, and body digest remain valid and SHALL be
rebuilt atomically otherwise. The task prompt SHALL name the lookup file and
direct agents to consult it with bounded reads only when they need a specific
piece beyond the compact role bundle; the full lookup library SHALL NOT be
injected into prompts. The lookup library SHALL be excluded from version
control like project memory: `.git/info/exclude` receives `/.unicron/bestpractices/`
idempotently, lifecycle commits exclude it and refuse tracked lookup files,
and post-verification snapshots and cleanup skip `.unicron` internal state. A
lookup-library write failure SHALL log a warning and SHALL NOT block the task
prompt.

#### Scenario: Lookup library contains all indexed pieces

- **WHEN** a non-empty bestpractices library is available for a needed role
  step
- **THEN** `<project>/.unicron/bestpractices/library.md` is written with every
  piece verbatim under its stable marker and the current fingerprint

#### Scenario: Task prompt points to on-demand lookup

- **WHEN** a task prompt includes project-memory guardrails
- **THEN** it names the lookup library path for optional bounded reading and
  does not inject the lookup library text into the prompt

#### Scenario: Lookup library stays local and out of git

- **WHEN** the project is committed by lifecycle finalization or walked by
  post-verification checks while `.unicron/bestpractices/library.md` exists
- **THEN** the lookup file is excluded from the commit and internal-state
  checks, and a tracked lookup file fails lifecycle commit closed

#### Scenario: Lookup library is reused across runs

- **WHEN** the lookup library exists with valid metadata, markers, body digest,
  and current bestpractices fingerprint
- **THEN** it is reused without rewriting

#### Scenario: Lookup write failure does not block the task

- **WHEN** materializing the lookup library fails
- **THEN** the runner logs a warning naming the failure and still delivers the
  task prompt with the compact role bundle
