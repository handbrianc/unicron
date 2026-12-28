# Proposal: Project memory system and needfulness-first agent runs

## Why

Unicron currently re-selects bestpractices documents and pieces from the
sidecar for each role step and caps the applied text with a character budget
(`UNICRON_BESTPRACTICES_PIECE_BUDGET_CHARS`). The budget silently drops
critical guardrail content, the selections are ephemeral and ticket-shaped,
and every agent starts work without a dedicated value-versus-time/tokens check
before touching bestpractices or performing its role.

Agents need a durable, project-local memory of the guardrails that apply to
them, rebuilt only when bestpractices changes, and every agent must decide
first whether the ticket would benefit from its role at all.

## What Changes

- Add a project memory system: per-agent markdown files under the active
  project at `.unicron/memory/<role>.md`, baked into that project and excluded
  from its version control via `.git/info/exclude`, bootstrap backfill, and
  lifecycle commit hardening. Nothing is stored in the Unicron checkout.
- Memory files carry a local metadata header (schema, role, bestpractices
  library fingerprint, selected document ids, and kept piece metadata) plus
  the rendered verbatim markdown guardrail pieces. Corrupt, mismatched, or
  stale files are rebuilt; valid matching files are reused without selection
  turns.
- Detect bestpractices changes per run against a deterministic SHA-256
  fingerprint of the current sidecar library. Production refreshes the
  configured local/remote sidecar source per run (with remote caching by
  revision) so changes made while Unicron is running are observed.
- Make the agent's needfulness determination the first action of every run:
  a tool-free LLM turn with the ticket context and the value-versus-time/tokens
  definition, answering `unicron-needfulness: needed` or
  `unicron-needfulness: not-needed: <reason>`. A not-needed determination
  skips all memory and task work and hands off to the next lifecycle agent
  through the existing skipped-step path. Only after `needed` does the agent
  evaluate guardrails.
- Rebuild per-agent memory with role/project-focused document and piece
  selection prompts (project `AGENTS.md`/OpenSpec context, not a single
  ticket's transient details). Reuse an existing matching memory version for
  guardrails; apply all selected pieces with no character/token budget.
- Remove every bestpractices token/character budget concept from Unicron: the
  environment knob and parser, runner option and prefix-budget application,
  audit `budget_chars` and over-budget omission reason, prompt/catalog
  budget/length language, UI budget display, docs, and context text. Keep
  character counts only as observed audit metrics.
- Replace the in-memory per-ticket selection cache with project memory reuse;
  record memory version, reused/rebuilt state, and path in the bestpractices
  audit, DTOs, and dashboard drill-down.

## Capabilities

### New Capabilities

- `project-memory`: project-local per-agent markdown memory files, git
  exclusion, metadata/fingerprint format, bestpractices change detection, and
  rebuild/reuse behavior.

### Modified Capabilities

- `agent-orchestration`: needfulness-first tool-free turn, project-memory
  guardrail flow replacing task-scoped budgeted selection and cache, updated
  audit fields/attestations, and full ticket context in task prompts.
- `factory-configuration`: remove the bestpractices piece budget knob;
  bestpractices sidecar guidance reaches agents through project memory;
  deterministic sidecar library fingerprint and catalog without length/total
  budget hints.
- `kanban-board`: audit drill-down renders memory reuse/rebuild state and
  kept characters without budget usage/over-budget omissions.

## Impact

- `crates/config`: new `memory` module (markdown metadata parse/render,
  atomic write, git exclude), `SidecarLibrary::fingerprint`, catalog cleanup,
  sidecar provider refresh, remove budget env knob/tests.
- `crates/core`: audit model removes `budget_chars` and `OverBudget` (legacy
  `over_budget` JSON decodes as unknown), adds memory audit fields.
- `crates/orchestrator`: needfulness-first turn, memory reuse/rebuild flow,
  removal of selection cache and budget, provider hook, updated stub gateway
  and tests.
- `crates/server`: DTO/mapping/board audit UI, project bootstrap exclude
  backfill, lifecycle commit hardening and cleanup skip, runtime provider
  wiring, stub OpenCode needfulness responses, updated API/board/e2e tests.
- `README.md`, `openspec/config.yaml`: replace budget/cache prose with
  project memory, needfulness-first runs, and no-budget documentation.
- No database migration: audit/memory metadata ride existing JSONB events and
  project files.
