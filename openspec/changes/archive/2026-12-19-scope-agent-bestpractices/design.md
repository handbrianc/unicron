# Design

## Context

`crates/config/src/sidecar.rs::load_sidecar` currently reads two required
files from the sidecar root: `AGENTS.md` (the bestpractices repository's own
contributor guidance) and `src/vol-22-role-foundations.md`. It concatenates
them into per-role `instructions`, skips the role-foundations volume when
building the selectable library, and returns `SidecarContext { instructions,
library }`. `crates/server/src/real.rs` moves those instructions into
`RunnerOptions.instructions`; the runner prepends the role's instructions to
every task prompt in `build_prompt_with_sections`, ahead of the selected
pieces.

That baseline is the leakage: the sidecar's `AGENTS.md` talks about the
bestpractices repository's layout, Markdown conventions, OpenSpec workflow,
and verification commands, and that text is sent to every role working on an
arbitrary project. The role-foundations volume is also large generic content
that bypasses the document -> piece relevance selection introduced for
bestpractices context.

`crates/config/src/opencode.rs::ensure_opencode_with` spawns `opencode serve`
with the caller's working directory. When `unicron serve` runs from a
repository checkout (for example the unicron repo during local development),
the server process inherits a directory containing that repository's
`AGENTS.md`, which can be discovered as ambient project instructions.

## Goals / Non-Goals

**Goals:**

- No bestpractices repository guidance (`AGENTS.md`) or fixed sidecar
  baseline reaches agent prompts or project files.
- Every bestpractices document in `src/` — including role foundations — is
  selectable through the role agent's own relevance evaluation.
- The task prompt carries bestpractices text only from the pieces selected
  for the current role and ticket.
- A spawned OpenCode server has a neutral working directory so no checkout's
  `AGENTS.md` leaks as ambient guidance.

**Non-Goals:**

- No change to the two-stage document -> piece selection protocol or its
  `unicron-documents:` / `unicron-pieces:` markers.
- No change to the project-local `AGENTS.md` lifecycle (covered by the
  project bootstrap change).
- No changes to the sidecar's own repository contents; unicron simply stops
  treating its root `AGENTS.md` as agent input.

## Decisions

### D1 - Sidecar loader returns only the task-selectable library

`SidecarContext` carries only `library: SidecarLibrary`; the `instructions`
map and `load_sidecar_instructions` wrapper are removed from the config crate
and its exports. `load_sidecar` still resolves/checks out the sidecar source
and loads its documents, but it no longer reads `AGENTS.md` or
`vol-22-role-foundations.md` specially. `load_library` indexes every `.md`
file under `src/` (recursively) including
`src/vol-22-role-foundations.md`; the exclusion constant is removed. The
sidecar root `AGENTS.md` sits outside `src/` and therefore never appears in
the library or catalogs.

### D2 - Runner has no baseline instruction injection

Remove `RunnerOptions.instructions` and the runner's `instructions` map.
`build_prompt_with_sections(ticket, role, sections)` renders only the
selected pieces section (when non-empty), ticket intro/details, step ask, and
verdict protocol. The task prompt never prepends fixed instruction text.
`crates/server/src/real.rs` stops moving sidecar instructions into runner
options. Role identity/duty continues to come from the project's installed
OpenCode role agent definitions; task-specific best practices come from the
agent's selected pieces.

### D3 - Selection prompts state the relevance evaluation explicitly

The document-selection prompt and piece-pruning prompt already ask the agent
to choose only what is genuinely necessary for its role and ticket; tighten
the wording so the agent evaluates each document/piece against its role and
the task being worked rather than loading repository-level guidance. The
catalog now includes the role-foundations document as an ordinary selectable
document with its own summary and pieces.

### D4 - Neutral working directory for a spawned OpenCode server

In `ensure_opencode_with`, create a fresh empty directory under the system
temp directory (for example `unicron-opencode-<uuid>`) and set it as the
`Command::current_dir` for `opencode serve`. If creating the directory fails,
return `OpenCodeProvisioned::Unavailable` naming the failure rather than
spawning from an arbitrary checkout directory. Sessions created through the
API carry their own `location.directory` (the ticket's project), so moving
the server process's cwd does not change session addressing. Tests: the
serving stub records its `os.getcwd()` and asserts it is not the caller's
working directory and contains no `AGENTS.md`.

### D5 - Tests and documentation

- `crates/config/src/sidecar.rs`: tests load a sidecar without root
  `AGENTS.md`, prove a root `AGENTS.md` sentinel does not enter the library or
  catalogs, and prove the role-foundations document is indexed as selectable
  documents/pieces. Remote checkout test updated to a library document.
- `crates/orchestrator/src/runner.rs`: prompt tests assert no fixed baseline
  text is prepended; selected pieces render only when selected; selection
  prompt tests assert relevance wording. Remove/replace `instructions`
  argument tests.
- `crates/config/src/opencode.rs`: spawn test asserts neutral cwd.
- `README.md`, `openspec/config.yaml`, and specs updated to describe
  selection-only bestpractices context and no AGENTS.md leakage.
