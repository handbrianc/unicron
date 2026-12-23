# Proposal

## Why

Two pong factory runs exposed quality gaps that let weak or unverifiable work
reach `done`: the Definition of Ready did not require a runnable verification
plan, so planned commands later could not run in the factory environment; the
Definition of Done accepted `worked == true` style test-result placeholders and
`passed: true` summaries without execution evidence, so an unverified GUI
acceptance path auto-passed; a verifier had to invent an ad-hoc `/tmp` browser
harness and leave large core dumps while repository commands failed; both
tickets reached `done` with OpenSpec changes unarchived, `openspec/specs/`
empty, no git commits, and stale project guidance; transcripts spent most of
their stored bytes on repeated boilerplate and bestpractices meta prompts while
collapsing every tool call to a placeholder with no arguments, exit status,
truncated output, or reference; and ticket context was only incidentally
present in saved prompts. These recommendations (#2–#7) close the verification,
honesty, repeatability, lifecycle, efficiency, and observability gaps without
weakening verification coverage.

## What Changes

- **Verification capability in Definition of Ready (rec #2).** Require a
  structured `verification-plan.json` in the linked OpenSpec change naming the
  exact unit/integration (and browser E2E for dashboard-facing tickets) commands,
  planned repo-relative test paths, and capability evidence proving every
  planned command is runnable in the actual execution environment; the DoR gate
  refuses missing, unrunnable, or unevidenced plans. The planner and gatekeeper
  prompts create, confirm, or correct the plan before implementation starts.
- **Failure honesty and no completion loopholes (rec #3).** Replace the bare
  boolean suite result with an explicit status (`executed`, `inapplicable`,
  `not_run`, `manual`), validated summary, repo-relative evidence paths, an
  `output_ref`, and a top-level residual-risk field. Executed suites require
  real evidence; `not_run`/`manual`/unspecified results never satisfy the DoD
  gate; `inapplicable` requires a justification and recorded residual risk and
  is rejected for browser E2E on dashboard-facing tickets; docs-only
  placeholders are no longer encouraged as `passed: true`.
- **Repeatable tests and evidence in the repository (rec #4).** Verification
  plans and recorded results may cite only project-relative repository paths
  (never `/tmp`, absolute paths, or path escapes); implementer/verifier prompts
  direct repeatable smoke/E2E tests into the repo and evidence logs under the
  change's `evidence/` directory; the gate rejects absolute/ephemeral evidence
  references.
- **Post-Done project lifecycle hygiene (rec #5).** On a verifier completion
  that would satisfy the other DoD criteria, run a project lifecycle finalizer
  before the `done` advance: archive the OpenSpec change via the project's
  OpenSpec CLI (syncing specs into `openspec/specs/`), refresh the project
  `AGENTS.md` managed implemented-changes block, remove stray ELF core dumps
  and temp debris, and commit all resulting repository changes with git. The
  lifecycle report is a DoD gate input; a failed lifecycle refuses `done` and
  surfaces through the normal failed-step escalation instead of silently
  completing with a stale repository.
- **Less boilerplate and tool churn without weaker coverage (rec #6).** Cache
  bestpractices document/piece selections per ticket context, role, status, and
  budget so retries reuse selections without rerunning selection turns; cache
  the rendered document catalog; place the role-invariant verdict protocol and
  operating rules at a stable prompt prefix; compress duplicated verifier and
  rules boilerplate; and instruct agents to batch related shell/build/test
  steps. Prompt-failure context reaches retried roles beyond the verifier.
  Verification suites and coverage requirements are not reduced.
- **Transcript observability (rec #7).** Persist structured tool calls on
  transcript entries (tool name, redacted/truncated arguments, status, exit
  status, truncated/redacted output with truncation flag and `output_ref`,
  error) in the existing JSONB transcript payload, no migration required;
  reconstruct structured tool parts in the closed-session fallback and render
  exit/truncation/reference details in the board; guarantee every snapshot of a
  real ticket transcript records an explicit ticket-context entry (title,
  intake, linked change, proposal/current-state excerpts).

## Capabilities

### New Capabilities

None — the changes extend existing capabilities.

### Modified Capabilities

- `ticket-management`: DoR gains the runnable verification-plan criterion;
  DoD gains honest suite-status/evidence/residual-risk rules, repo-relative
  evidence requirements, and the completed project-lifecycle criterion.
- `agent-orchestration`: role prompts add verification planning, repeatable
  in-repo evidence, failure-honesty wording, repo-relative evidence rules, and
  retry context for all roles; selection results are cached with audit reuse;
  prompt order/boilerplate is reduced; the runner gains the project-lifecycle
  port and records lifecycle failures as failed steps.
- `intent-proof`: proof evidence counts a required suite only when its
  recorded status honestly satisfies the suite criterion (executed pass or
  justified inapplicable), never `not_run`/`manual`.
- `session-linkage`: durable transcript entries carry structured tool-call
  observability fields (name, args, status, exit, truncated/redacted output,
  `output_ref`, error), snapshots include ticket context explicitly, and the
  fallback/board render them.
- `kanban-board`: the drill-down renders verification-plan/lifecycle summary
  and suite status/residual-risk evidence, and tool parts show exit status,
  truncation, and output references.

## Impact

- Rust crates: `core` (ticket/gate/test-results/verification-plan/lifecycle
  types, gate rules, OpenSpec artifact reader, transcript entry fields and
  redaction/truncation helpers, intent-proof suite satisfaction, migration 0007
  plus sqlx offline cache), `orchestrator` (runner prompts, selection cache,
  lifecycle port and DoD pre-check, gateway transcript mapping), `config`
  (catalog caching and agent prompt/definition updates), `server` (project
  lifecycle finalizer, snapshot tool/context capture, DTOs/board rendering,
  stub OpenCode/e2e fixtures, API tests).
- Data compatibility: migration 0007 adds nullable JSONB columns
  `tickets.verification_plan` and `tickets.lifecycle`; transcript tool fields
  are optional serde-defaulted JSONB payloads so existing rows decode
  unchanged; existing test-results without status/evidence fail closed until
  the verifier records the new honest shape.
- OpenSpec: delta specs sync into main specs on archive. Runtime behavior
  requires the project environment's `openspec` and `git` executables for
  lifecycle finalization (already required by project bootstrap).
- Non-goal: recommendation #1 (fixing the factory image/bootstrap toolchain or
  browser provisioning) is explicitly out of scope; this change makes missing
  capability visible and refuses completion instead of hiding it.
