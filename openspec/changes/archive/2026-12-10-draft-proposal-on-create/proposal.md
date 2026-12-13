# Proposal: draft-proposal-on-create

## Why

Creating a ticket today stops at a title. The planner role does run for a raw idea, but nothing tells it where to write, and its finished proposal is discarded: nothing links `openspec/changes/<id>/proposal.md` back to the ticket, so the idea sits in the idea column until a human does the planner's work by hand. The creator's details and context never reach the agent that needs them.

## What Changes

- The creation form captures the idea's details and context as guided intake — goal, constraints, and acceptance criteria — persisted on the ticket and shown in its drill-down.
- Creation reserves the ticket's OpenSpec change id: derived from the title when none is given (de-collided against existing changes), linked to the ticket from the start. An explicitly provided change id still wins.
- The planner invoked at idea receives the reserved change id plus the captured intake and drafts the proposal into `openspec/changes/<id>/` (proposal.md, the task breakdown, supplemental docs).
- Once the drafted proposal exists on disk, the system links its content back to the ticket, advances it idea → proposed, and delegates to the gatekeeper — the ticket is ready for human review under the existing Definition-of-Ready approval gate.
- No change to gate semantics, statuses, or the human approval flow: gates keep consulting ticket state; the draft's arrival on disk is what un-refuses the proposal gate.

## Capabilities

### New Capabilities

- (none)

### Modified Capabilities

- `ticket-management`: a new requirement covers creation-time guided intake (captured on the form, persisted, exposed in the drill-down, handed to the planner); the "Every ticket links an INVEST-format OpenSpec proposal" requirement's raw-idea scenario now covers reserving the change id at creation and linking the drafted proposal back once it exists on disk.
- `agent-orchestration`: the "Status entry invokes the configured agent role" requirement gains the idea→planner behavior (reserved change id and intake as context, draft written into the change directory); a new requirement covers the draft link-back and delegation to the gatekeeper, and that the planner is not re-invoked while no draft exists.

## Impact

- `crates/core`: new `Intake` type and `Ticket.intake` field — migration `0003_ticket_intake.sql`, repository write/read, `reassemble` threading.
- `crates/server`: `create_ticket` change-id derivation and intake parameters (server function + JSON API), drill-down DTO, reconcile link-back hook.
- `crates/orchestrator`: planner prompt — intake section and the write target for the draft.
- `crates/config`: planner agent definition — where deliverables land.
- `crates/server/src/app/board.rs`: creation form fields and drill-down intake section (leptos).
- Postgres: one additive, nullable column; committed `.sqlx` offline metadata regenerated.
- CLI: unchanged in this change (title + optional change id still create tickets; intake is dashboard-first).
