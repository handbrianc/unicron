# Design

## Context

The pipeline already runs the planner when a raw idea is created (`create_ticket` publishes the idea trigger; `Status::Idea → ActorRole::Planner`), but the run's output goes nowhere: the runner reads only the transcript verdict, the Proposal gate (`check_proposal_present`) consults the ticket's `openspec` field — never disk — and nothing after creation ever sets that field (`Ticket::attach_openspec` has no production caller). The creation form takes a title and an optional change id; `create_ticket` links a change id whose `proposal.md` is missing as `OpenSpecLink { proposal: None }` and leaves the ticket in idea. The reconcile loop skips tickets whose next gate was refused and whose criteria (ticket fields only) are still unmet — so raw ideas sit quietly forever. See proposal.md — Why.

## Goals / Non-Goals

**Goals:**
- The creator's details and context (guided intake) reach the planner as prompt context.
- A raw-idea ticket gets its OpenSpec change reserved at creation and its proposal drafted by the planner, landing in proposed ready for the human Definition-of-Ready review.
- Zero new gate or status semantics: the existing gates, escalation, and human approval flow apply unchanged.

**Non-Goals:**
- CLI intake flags (dashboard-first; the CLI still creates title-only tickets).
- Synchronous proposal generation in the create request (creation never blocks on the agent).
- Reworking gate checks to read the filesystem (gates stay pure over ticket state).
- Validating or linting the drafted proposal's content (the gatekeeper review owns quality).

## Decisions

### D1 — Intake is a structured, optional sub-object

`Intake { goal: Option<String>, constraints: Vec<String>, acceptance: Vec<String> }`, stored as `Ticket.intake: Option<Intake>`; all-empty input ⇒ `None`. Constraints and acceptance are one-per-line textareas (mirrors how the planner consumes lists); goal is free text. Persisted as a nullable JSONB column `intake`, following the `openspec`/`approval` JSONB pattern in `0001_init.sql`. Alternative considered: three flat columns — rejected; the object is the contract and one JSONB field keeps the repository mapping and `reassemble` threading to a single value.

### D2 — The server derives and reserves the change id

When no change id is given, `create_ticket` slugifies the title (lowercase, non-alphanumeric runs → `-`, trimmed, length-capped) and de-collides with `-2`, `-3`, … suffixes against (a) directories under `openspec/changes/` and (b) change ids already linked by tickets. The result flows through the existing "change id without proposal.md on disk" branch (`Ticket::new` + `OpenSpecLink { proposal: None }` ⇒ idea status, proposal gate refused until the text attaches) — reservation reuses today's semantics, adding only derivation and collision handling. An explicit id skips derivation entirely; `valid_change_id` validation is unchanged. Alternatives: the planner picks the id (needs new agent→system link-back machinery for a value the system cannot know at create time) or keep it user-required (preserves the friction this change removes).

### D3 — The link-back lives in the reconcile loop, behind an AppServices method

After the planner's step completes, the existing advance attempt hits the proposal gate and records the refusal (no delegation) — unchanged. The reconcile loop, which already re-derives work for quiet tickets, gains one rule: when the next gate is the refused proposal gate and the ticket links a change whose `proposal.md` now exists on disk, it runs a new `AppServices::attach_drafted_proposal`: read `proposal.md` plus the supplemental doc names, `attach_openspec`, `derive_ready_inputs` (the DoR inputs the drafted change now provides), advance idea → proposed as `Actor::system()`, save and publish — the status change publishes the gatekeeper trigger. Rationale: the runner has no filesystem or project access by design, and `derive_ready_inputs` is server-side; reconcile is the sanctioned "come back later" path and already holds the project path. Alternatives: runner-side attach via a new filesystem port (cannot reach `derive_ready_inputs`; broadens the runner's contract) or re-publishing the idea trigger after attaching (re-runs a full planner session per ticket).

### D4 — The planner is told where to write, not how to be found

`build_prompt` gains a `## Details and context` section (goal, constraints, acceptance from `ticket.intake`), and the idea arm of `step_ask` names the write target: draft `openspec/changes/<id>/proposal.md` (INVEST format) plus the task breakdown and supplemental docs. The planner agent definition (`crates/config/src/agents.rs`) states the same destination. The change id is already in the prompt via the `OpenSpec change: <id>` line once the link is reserved at creation. Alternative: parse the drafted path from the transcript — fragile; no structured channel exists.

### D5 — API surface

The JSON API's create endpoint gains optional intake fields (one write path through `AppServices::create_ticket`); the CLI client itself stays title + optional change id (None intake).

### D6 — Stalls stay visible, not silent failures

If the planner completes but writes nothing, the gate refusal stays recorded and the ticket waits in idea without re-invocation (the reconcile disk probe finds no `proposal.md`). Same quiet-stall semantics raw ideas have today; the drill-down shows the refusal and a human can escalate or advance manually. A *failing* planner step already escalates through the existing threshold machinery. Treating repeated draft-less completions as failures is a possible follow-up — out of scope here.

## Risks / Trade-offs

- [Slug collides with a change directory that already has a proposal.md, silently adopting its proposal] → derivation de-collides against directories *and* linked change ids before linking; explicit ids unchanged.
- [`.sqlx` offline metadata must be regenerated against a reachable Postgres] → run against the compose Postgres (or any local instance); committed metadata keeps fresh clones building with `SQLX_OFFLINE=true`.
- [The agent writes the draft outside the change directory] → prompt and agent definition pin the destination; the link-back reads only `<changes>/<id>/proposal.md`, so a misplaced draft simply never links — the ticket waits visibly rather than linking the wrong file.
- [Two tickets racing the same derived slug] → de-collision checks storage links at derive time; worst case a human renames one change id, a pre-existing hazard of create-time linking.

## Migration Plan

One additive migration (`ALTER TABLE tickets ADD COLUMN intake JSONB NULL`); no backfill (existing tickets read `None`). Rollback: drop the column. Deploy is the normal compose rebuild; server and runners restart together.

## Open Questions

None — intake shape, derivation, and link-back placement are settled; creation-form layout details are apply-phase design work.
