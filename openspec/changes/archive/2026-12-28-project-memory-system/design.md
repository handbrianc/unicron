# Design: Project memory system and needfulness-first agent runs

## Decisions

### D1 — Project-local markdown memory, excluded from VCS

Memory files live in the active project, never in the Unicron checkout:
`<project>/.unicron/memory/<role>.md`. Each file is Markdown containing a
single HTML-comment JSON metadata header on its first line and rendered
verbatim bestpractices pieces in its body:

```
<!-- unicron:project-memory {"schema":1,"role":"implementer","bestpractices_version":"<sha256>","documents":["..."],"pieces":[{"id":"...","document_id":"...","chars":42}]} -->
---
<!-- piece <id> | <document> -->
<verbatim piece markdown>
```

The file path resolves through the existing ticket project root (`tip
project` stamp, else boot-time factory root). A ticket with no project root
and a loaded bestpractices library fails the step with a
`project_memory_root` failure stage rather than writing elsewhere.

Git exclusion is enforced in three places:

1. `ensure_project_memory_git_exclude` resolves the repository's real
   `info/exclude` with `git rev-parse --git-path info/exclude` (handles
   worktree `.git` files), appends `/.unicron/memory/` idempotently, refuses
   if `.unicron/memory` is already tracked, and is called unconditionally
   during project bootstrap/backfill and before every memory write.
2. Project lifecycle commit stages with a pathspec excluding
   `.unicron/memory` and fails closed if any memory path is tracked.
3. The post-verification project snapshot ignores `.unicron` internal state,
   and lifecycle core-dump cleanup skips `.unicron`.

Missing `.git` means no version control exists; the helper is a no-op, and a
later bootstrap/memory write installs the exclusion once git exists.

### D2 — Bestpractices change detection per run

`SidecarLibrary::fingerprint()` returns a deterministic SHA-256 over the
library/format schema version plus every document and piece in sorted order
including ids, paths, titles, summaries, headings, levels, and verbatim text.
Any added, removed, or edited bestpractices content changes the fingerprint.

`RunnerOptions` gains an optional `BestPracticesProvider` (`current(&self)`
sync, called via `spawn_blocking`). Production wires a
`SidecarSourceProvider` built from `config.sidecar_source()` and the startup
library:

- Local source: reload/parse the sidecar `src/` Markdown each run and compare
  the parsed library (cheap, no clone), returning the current version.
- Remote source: check the remote HEAD revision with a bounded
  `git ls-remote`; reuse the cached startup library while the revision is
  unchanged and clone/reload only when it changes. Only successful complete
  loads update the cache.
- Tests and existing runner options keep the static `library` fallback by
  leaving the provider unset; a mutable fake provider simulates live
  bestpractices changes.

An empty library behaves like no configured library: no memory read/write or
selection turns.

### D3 — Needfulness-first determination

After the session opens, before memory evaluation, model switching, selection,
or task work, the runner sends a tool-free needfulness prompt containing the
ticket context and role step ask. It asks the agent to decide whether the
ticket would benefit from this role — whether working the role goal to
conclusion adds value that justifies the time and tokens to support the work —
and answer only:

- `unicron-needfulness: needed`
- `unicron-needfulness: not-needed: <reason>` (reason falls back to a
  deterministic phrase when omitted)

Parsing uses the transcript slice after the needfulness prompt (falling back
to the full transcript only for a legacy transcript without user prompt
entries). An errored/interrupted run, missing assistant message, missing or
malformed marker is a failed step with a `needfulness_*` failure stage.

`not-needed` yields a skipped outcome with audit `needed=false` and reason,
sends no selection/memory/model-switch/task prompts, counts no failure, and
uses the existing skipped-step handoff: the next lifecycle agent is triggered
when gates allow (gates continue to refuse skips across unmet boundaries such
as leaving `idea` without a proposal or entering `done` without DoD).
`needed` records `needed=true` and continues. The old task-prompt needfulness
block and `unicron-verdict: not-needed` protocol are removed; task verdicts
remain ok/failed/failing-tests/contradictory-requirements/host-tool-missing.

### D4 — Per-agent memory rebuild and reuse

After a `needed` decision, the runner resolves the current library/fingerprint
and reads `<project>/.unicron/memory/<role>.md`:

- **Reuse**: file exists, schema/role match, stored
  `bestpractices_version` equals the current fingerprint, metadata parses,
  and every listed piece marker exists in the body. Fill audit metadata from
  the file, apply its markdown body as guardrails, skip document/piece
  selection turns and selection model switches, record `memory_reused=true`.
- **Rebuild**: missing/stale/corrupt file, or fingerprint mismatch. Record
  `memory_rebuilt=true`, run the existing tool-free document-selection and
  piece-selection turns with selection model switching (configured selection
  model -> restore task model before task prompt; switch/restore failure
  fails the step without later prompts), and write memory after complete
  selection success.

Memory selection is durable and role/project-focused, not ticket-shaped:

- Document prompt: project context from the active project's `AGENTS.md` and
  `openspec/config.yaml` (when present), the role, and the full document
  catalog. Select all documents containing guidance applicable to this role's
  ongoing responsibilities in this project/stack/domain; prefer completeness
  over omission. Ticket details are not selection criteria.
- Piece prompt: selected-document piece catalog without character
  lengths/totals or budget language. Select every piece that states a
  requirement, guardrail, or best practice for the role or project
  stack/domain; do not drop role-wide guardrails because a single ticket does
  not exercise them.
- Applied pieces are resolved in selection order with no budget cap. Ancestor
  subsumption and unknown/duplicate ids remain omissions with
  `duplicate_subsumed`/`unknown` reasons; there is no `over_budget` reason.
- A valid empty selection writes a memory file with the current version and
  empty lists/body, so later runs reuse it instead of re-running selection.
- Writing is atomic (same-directory temp file then rename) and updates the
  git exclusion first. Write failure fails the step with
  `project_memory_write` without sending the task prompt. Earlier valid
  memory is never overwritten by a failed selection/model-switch run.

Guardrails are rendered into the task prompt as the agent's project-memory
guardrails (verbatim markdown body) with per-piece attestation ids from the
file metadata. Task prompts always carry full ticket context (deduplicated
artifacts) because memory selection prompts no longer carry ticket context.

### D5 — No bestpractices budget and audit/UI semantics

Removed entirely: `UNICRON_BESTPRACTICES_PIECE_BUDGET_CHARS`, config parser and
tests, `RunnerOptions.piece_budget_chars`, `DEFAULT_PIECE_BUDGET_CHARS`,
`apply_piece_budget`, budget prompt/catalog language, `budget_chars` audit/DTO
and UI line, `OmissionReason::OverBudget`/`over_budget`. Legacy audit JSON
with `over_budget` deserializes as `unknown` via serde's other-variant fallback
and old `budget_chars` fields are ignored. Piece character lengths remain only
as recorded audit metrics and metadata (`chars`, `total_chars`).

`BestPracticesAudit` adds serde-defaulted `memory_version`, `memory_path`,
`memory_reused`, and `memory_rebuilt`, removes `budget_chars` and
`selection_reused`; DTO/UI mirror them and render memory status ("memory
reused"/"memory rebuilt", version, path) plus kept characters as a metric.

### D6 — Prompt/gateway/stub updates

Selection prompts no longer carry ticket context and no longer use the
selection-context reuse path; the task prompt always includes the ticket
intro/details once (duplicates collapsed). The test `StubSessionGateway`
simulates turns from recorded prompts: tool-free prompt 1 auto-answers
`unicron-needfulness: needed` (configurable for not-needed tests), later
tool-free prompts default to `unicron-documents: none`, and the task prompt
uses the scripted transcript; transcript generation includes user prompt
entries so slice-after-prompt parsing works. The server `stub_opencode`
example recognizes the needfulness prompt and answers `needed` tool-free
without incrementing attempts.

## Risks

- Memory files are local-only; clones do not carry them, and every writer
  re-ensures exclusion.
- Role/project memory can be broader than a single ticket needs; agents can
  attest non-applicable pieces as `n/a`, and selection prompts ask for
  completeness instead of budgeting.
- Remote sidecar checks add a bounded network probe per run; revision caching
  avoids recloning and startup remains fail-closed on unreachable sidecars.
- Removing `selection_reused` changes wire DTO fields; serde defaults keep old
  payloads decodable.
