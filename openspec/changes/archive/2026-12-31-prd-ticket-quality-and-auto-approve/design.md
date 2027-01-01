# Design

## Context

The board has one persisted instance state row (`factory_state`) holding the
active project. Proposal approval is recorded on the ticket as
`HumanApproval`; the Definition of Ready refuses until it exists. PRD discovery
drafts deterministic idea candidates from extracted document intents, binds
them into the Lean coverage proof, and promotes them sequentially into `idea`
tickets with the planner triggered for each.

## Goals / Non-Goals

**Goals:**
- Operator-controlled auto-approval toggle persisted across restarts and visible
  in the dashboard.
- Honest audit trail distinguishing automatic and human approval.
- Deterministic, concise PRD idea titles without raw Markdown noise.
- Deterministic implementation-order PRD ticket creation.

**Non-Goals:**
- Adding an authentication or authorization system for settings.
- Replacing human approvals that already happened or changing their audit
  records.
- LLM-authored PRD title/order polishing; discovery remains deterministic and
  reproducible for Lean proof verification.

## Decisions

### D1: Settings persistence

Migration `0012` adds `auto_approve_proposals BOOLEAN NOT NULL DEFAULT FALSE`
to `factory_state`. Extend `unicron_core::ports::FactoryStateStore` (and the
server `FactoryStateRecords` mirror) with defaulted read/write methods so
existing test doubles keep compiling; implement them in the in-memory and
Postgres stores. `AppServices::settings()` reads the flag and
`AppServices::set_auto_approve_proposals(enabled)` writes it and publishes a
board refresh.

`BoardData` carries `auto_approve_proposals` (serde-defaulted false). Add
`GET /api/settings` and `POST /api/settings` with `SettingsDto`, plus the
`set_auto_approve_proposals` server function for the dashboard island.

### D2: Automatic approval application

Core adds `Ticket::approve_proposal_automatically()` recording
`approved_by = "unicron auto-approval"` with a system actor event.

Server applies auto-approval when the setting is enabled:
- at ticket creation when a proposal is already present on disk;
- after `attach_drafted_proposal_locked` links a planner-drafted proposal;
- during a sweep when the setting is toggled on, covering all active-project
  tickets with a proposal and no approval; blocked `proposal_approval` tickets
  are approved and resumed to their prior status so they re-enter the pipeline;
- in the reconcile loop as a safety net for active-project tickets that acquired
  a proposal while the setting was on.

When the setting is off no automatic approval occurs and the existing human
approval button/API remains required at the Definition of Ready.

### D3: Deterministic PRD title summarization

`make_title` becomes a deterministic summarizer:
- Split Markdown table rows on `|`, strip empty/separator cells and inline
  formatting (`**`, backticks, links -> label text).
- Discard pure ID-like tokens, numeric-only cells, hex data, and standalone
  priority keywords (`MUST`, `SHOULD`, `MAY`), then pick the first meaningful
  text cell (combining key/value cells when the row is metadata).
- Remove boilerplate normative prefixes (`The system SHALL`, `Users MUST`,
  `Faithful mode MUST`, ...) and take the remaining outcome phrase.
- Prefer an explicit bold lead sentence when present, cut at strong clause
  boundaries (`.` `;` `:` `—`), and bound to 72 characters at a word boundary
  with an ellipsis.
- Strip trailing punctuation and capitalize the first character; fall back to
  `Idea <n>` only when no meaningful text remains.

Titles remain deterministic from the statement bytes; the Lean proof still
checks title non-emptiness and intent matching.

### D4: Deterministic implementation ordering

Drafting builds all atomic idea candidates from the document intents, then
stable-sorts them with an `implementation_sort_key`:
- explicit implementation phase/step/milestone labels (e.g. `Phase 2`) sort by
  their number when present;
- otherwise classify statement text into implementation bands:
  0 foundation/setup/platform/build/config,
  1 core domain/data/logic/models/rules/engine,
  2 interfaces/integration/API/input/network/storage,
  3 presentation/UI/UX/rendering/visuals,
  4 content/assets/audio/art/copy,
  5 verification/tests/QA/acceptance,
  6 documentation/metadata/references/glossary/appendices/table-of-contents;
- preserve original source order within equal keys. `idea-<n>` ids are assigned
  after ordering so ids, manifest ideas, and promoted ticket creation follow the
  implementation sequence.

## Verification

- Core unit tests for title summarization (table rows, links, emphasis, long
  normative statements, fallbacks) and ordering (bands, phases, stable order).
- Core memory/Postgres tests for factory-state setting round-trip/default false.
- Server integration tests for settings API, auto-approve toggle on/off,
  creation/attach/sweep/blocked-resume behavior, and PRD titles/order in
  promoted tickets.
- Board SSR/markup test for the toggle accessibility and initial state.
- `cargo fmt --all -- --check`, workspace clippy with `-D warnings`, full
  `cargo test --workspace`, and `openspec validate --strict`.
