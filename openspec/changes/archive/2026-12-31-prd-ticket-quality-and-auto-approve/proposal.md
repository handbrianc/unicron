# Proposal

## Why

Real PRD uploads now verify and create idea tickets, but the resulting tickets
are hard to work with. Titles are raw requirement fragments or Markdown table
rows truncated mid-word, ideas are created in document extraction order rather
than an implementable sequence, and every proposal waits for a human approval
even when an operator wants the factory to run unattended. Operators need an
explicit, persisted setting that turns proposal auto-approval on or off, and
PRD idea tickets need titles that summarize their intent and an ordering that
reflects implementation sequence.

## What Changes

- Add a persisted instance setting, `auto_approve_proposals`, exposed as a
  toggle in the dashboard and through the settings API. When enabled, Unicorn
  automatically approves proposals when they are linked or drafted, and sweeps
  existing active-project tickets that have proposals awaiting approval
  (including blocked `proposal_approval` tickets). When disabled, proposal
  approval remains a human action at the Definition of Ready.
- Record automatic approvals with a system actor and distinct approval
  identity so the audit trail is honest about how approval happened.
- Summarize PRD idea ticket titles deterministically from each requirement
  statement: strip Markdown table/link/emphasis/code syntax and ID/priority
  columns, extract the meaningful clause or post-normative-keyword outcome,
  and bound the result to a concise human-readable title.
- Create PRD idea tickets in a deterministic implementation order: explicit
  phase/step markers first, then a stable implementation band ordering
  (foundation/setup, core domain logic, interfaces/integration,
  presentation/UI, assets/audio/content, verification/tests, and documentation/
  metadata/references last), preserving source order within each band.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `ticket-management`: proposal auto-approval setting semantics, audit actor,
  and preservation of human approval when the setting is off.
- `prd-discovery`: summarized deterministic idea titles and implementation-
  order idea drafting/promotion.
- `kanban-board`: dashboard toggle for the auto-approve proposals setting.

## Impact

- `crates/core`: `Ticket` automatic-approval method, `FactoryStateStore` port
  setting methods, in-memory and Postgres factory-state implementations, and
  PRD title/order drafting in `prd_discovery.rs`.
- `crates/core/migrations`: migration `0012` adds the `auto_approve_proposals`
  column to the single-row `factory_state` table.
- `crates/server`: settings read/write methods, API routes and DTO fields,
  auto-approval application on ticket creation/draft attachment/toggle sweep,
  reconcile safety net, server function, and dashboard toggle.
- Tests across core and server for settings persistence, auto-approval on/off
  behavior, PRD titles, and implementation ordering.
- No changes to Pong or Pac-Man project sources.
