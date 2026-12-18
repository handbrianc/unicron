# Design

## Context

See `proposal.md` — Why. Today `unicron_config::load_sidecar_instructions`
reads two files from the configured sidecar (`AGENTS.md` and
`src/vol-22-role-foundations.md`) and returns the same combined string for
every role. `RunnerOptions.instructions` carries that map, and
`runner::build_prompt` prepends the role's instructions to the ticket
context. The rest of the sidecar's `src/vol-*.md` documents is never loaded.

The bestpractices repository's agent protocol (Vol 0 §7.1, spelled out in
`AGENTS.md`) says an agent maps task properties to volumes and loads the
relevant ones, with Vol 0's precedence machinery always applying. The
challenge is to make that just-in-time choice without dumping the whole
library into every prompt, and without making unicron duplicate sidecar
content.

Relevant constraints:

- The sidecar may be local or a remote Git URL; remote checkouts are
  temporary and removed after loading, so section text must be captured during
  loading rather than read later from a checkout path.
- Role sessions run through the OpenCode session gateway and only receive
  text prompts; a role step currently sends one prompt and reads the verdict
  from the transcript's final assistant message.
- The stub OpenCode server answers each prompt synchronously and drives the
  full-flow E2E and API tests.

## Decisions

### D1 — Sidecar library parsing and section catalog (config crate)

A new `library` module parses Markdown documents into `SidecarSection`s:

- Only ATX headings outside fenced code blocks at levels 1 and 2 delimit
  selectable sections; deeper headings remain part of the enclosing level-1/2
  section's text. A document without level-1/2 headings becomes one fallback
  section.
- A section's `text` is the verbatim Markdown from its heading line through
  the line before the next heading of the same or higher level (so selecting a
  level-1 chapter includes its level-2 subsections, and selecting a level-2
  section includes its level-3+ detail).
- Each section has a stable id `<doc-key>#<heading-slug>`, where `<doc-key>`
  is the file stem (e.g. `vol-01-software-engineering-foundations`) and the
  slug lowercases ASCII alphanumerics and joins runs with `-`; duplicate ids
  get `-2`, `-3`, etc. Each also carries `document` (sidecar-relative path),
  `document_title` (first H1, cleaned of Markdown decoration), `heading`,
  `line_start`, `line_end`, and `text`.
- `SidecarLibrary::catalog()` renders a deterministic compact catalog grouped
  by document with ids and headings; `SidecarLibrary::resolve(&ids)` maps ids
  to sections in selection order, ignores unknown ids, dedupes repeats, and
  drops descendants when an ancestor section is also selected (avoiding
  duplicated text).

`load_sidecar(source)` reads the existing required baseline files plus every
Markdown file under `src/` except `src/vol-22-role-foundations.md` (already
always in the baseline), sorted by path, and returns
`SidecarContext { instructions, library }`. `load_sidecar_instructions` stays
as a thin wrapper for existing callers/tests. The baseline role instructions
stay unchanged.

### D2 — Two-phase role step: agent-driven selection, then task prompt

`RunnerOptions` gains `library: Option<Arc<SidecarLibrary>>` (default `None`),
stored on `RoleRunner`. When a non-empty library is present, `run_step`:

1. Opens the role session as today (same title, agent, model, directory).
2. Sends a selection prompt built from the ticket task context (status,
   title, intake, proposal/docs, current state, step ask) and the library
   catalog. It tells the role agent to determine the bestpractices sections
   necessary to do the ticket's step and reply with one line:
   `unicron-sections: <id>, <id>, ...` (or `unicron-sections: none`), and not
   to perform the step or edit files yet. The selection prompt deliberately
   omits the baseline instructions: the role agent definition already defines
   the role, and keeping the 90 KB baseline out of the selection turn avoids
   duplicating it in the session history.
3. Waits for the run to finish (the gateway's existing prompt completion
   wait) and reads the transcript. `parse_section_selection` takes the last
   assistant message (after checking the terminal idle marker for a failed
   run, mirroring `parse_verdict`) and parses its `unicron-sections:` line.
4. Resolves the ids through the library and renders the selected full
   sections into the task prompt under a "Best practices sections selected for
   this task" heading, before the ticket context and step instructions.
5. Sends the task prompt (baseline instructions + selected sections + ticket
   context + step ask + verdict protocol) in the same session, waits for
   completion, and parses the verdict from the final assistant message as
   before.

The selection exchange stays in the same session so the role agent retains
why it chose the sections and the transcript records the selection for audit;
the final verdict parser reads the last assistant message, which is the task
answer.

### D3 — Selection failure semantics

- A missing/unparseable `unicron-sections:` line, a transcript with no
  assistant message, or a terminal failed/idle-error run in the selection
  turn fails the step with a clear summary naming the selection failure; the
  failure follows the existing escalation path.
- `unicron-sections: none` (or an empty marker) is a valid empty selection:
  the task prompt proceeds without extra sections.
- Unknown section ids are ignored with a warning; duplicates collapse and an
  ancestor selection subsumes its descendants.
- When no library is configured or the library has no sections (including
  existing in-memory tests), the selection turn is skipped and the single
  prompt behavior is unchanged.

### D4 — Wiring, stub, and documentation

- `crates/server/src/real.rs` calls `load_sidecar`, passes its instructions
  into `RunnerOptions.instructions`, and wraps its library in
  `Some(Arc::new(...))` for `RunnerOptions.library`.
- `crates/server/examples/stub_opencode.rs` recognizes the selection prompt
  (contains the `unicron-sections:` marker request), answers
  `unicron-sections: none` without consuming the implementer attempt counter
  or running verifier side effects, then answers the task prompt with the
  existing verdict policy.
- Update `openspec/config.yaml`'s implemented-baseline note and README's
  bestpractices description. Add tests for parsing, catalog/resolve, prompt
  construction, selection parsing, runner two-phase flow, and failure cases.
