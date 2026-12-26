# Design

## Context

See `proposal.md` — Why. The current codebase has a 19-status board
(`Status::ALL`) whose twelve specialist statuses return `None` from
`next_pipeline()` and `default_role()`; only four agent roles exist
(`planner`, `implementer`, `verifier`, `gatekeeper`) and only those four are
declared in `unicron_config::Role` / `ROLES`, installed as
`.opencode/agents/<role>.md`, and given NATS durable consumers. The runner
walks the six-step chain and judges each step only by its task verdict; a role
never asks whether the ticket merits its work. `gate_for` maps the three gates
to `idea→proposed`, `ready→implementing`, and `verifying→done`, and the
post-Done lifecycle finalizer and Definition-of-Done refusal handling are
hard-wired to the verifier's completion in `verifying`.

## Goals / Non-Goals

**Goals:**

- Every non-terminal, non-blocked status has a governing agent role with a
  configured model, installed agent definition, work trigger consumer, prompt
  step ask, and step action.
- Tickets route through the full board lifecycle column order; each status
  agent evaluates needfulness and may skip its deliverable work while still
  handing off to the next status.
- Gates, approval escalation, failing-test escalation, and the post-Done
  lifecycle finalizer keep their meaning at the new stage boundaries.
- Existing hand-tuned agent definitions, project contents, and audit data stay
  intact; bootstrap backfills missing specialist definitions.

**Non-Goals:**

- No autonomous agent for `blocked` (human escalation) or `done` (terminal).
- No change to gate rules (`check_proposal_present`, `check_definition_of_ready`,
  `check_definition_of_done`), escalation cases, or the Definition of Ready /
  Done criteria themselves.
- No per-status human assignment UI or role-management UI beyond the existing
  role model configuration.
- No schema redesign: only CHECK-constraint widening in migration `0009`.

## Decisions

### D1 — Sixteen agent roles named by status slug

Add twelve `ActorRole` variants whose serde/`as_str` spellings are the status
slugs: `ux_researcher`, `product_designer`, `frontend_engineer`,
`data_engineer`, `ai_ml_engineer`, `platform_engineer`, `security_engineer`,
`technical_writer`, `devops_release_engineer`, `site_reliability_engineer`,
`support_engineer`, `privacy_compliance_engineer`. `Status::default_role`
returns: planner for `idea`, gatekeeper for `proposed`, implementer for `ready`
and `implementing`, verifier for `verifying`, the matching specialist role for
each specialist status, and `None` for `done` and `blocked`.

Mirror the twelve variants in `unicron_config::Role`/`ROLES` (sixteen roles,
lifecycle order) and in `RolesConfig` as twelve new optional `RoleConfig`
fields (`ux_researcher`, … `privacy_compliance_engineer`) with
`#[serde(skip_serializing_if = "Option::is_none")]`. `Config`'s role accessor/
`effective_model`/`selection_model`/provenance loops over `ROLES`, so every
role automatically falls back to `[defaults] model`/`selection_model` and
reports provenance. `RoleModels::from_config` resolves all sixteen up front;
`config_role(ActorRole)` maps each new actor role to its config role. NATS
consumer creation in `real.rs` already loops `ROLES`, so sixteen durable
consumers are created; `WorkTrigger::for_status` uses `Status::default_role`,
so no queue-subject changes are needed beyond the new role names.

`unicron_config::agents.rs` grows `AGENT_DEFINITIONS` from 4 to 16 entries.
The four existing definitions stay byte-for-byte; each new definition carries
the existing restricted frontmatter (deny `generate_image`, `generate_video`,
`browser`, `question`, `subagent`) and a concise role duty body derived from
the bestpractices role-foundations volume (mission, responsibilities,
artifacts, ground rules). `install_agent_definitions` remains idempotent and
never overwrites existing files unless `force`, satisfying "if one already
doesn't exist".

### D2 — Board lifecycle order is the routing chain

Replace `Status::next_pipeline` with `Status::next_status` (and update every
call site: core machine/ports/memory, orchestrator runner, server real/
state mapping, tests). `next_status` returns the next entry in `Status::ALL`
skipping `Blocked`, with `Done` and `Blocked` returning `None`:

`idea → ux_researcher → product_designer → proposed → ready → implementing →
frontend_engineer → data_engineer → ai_ml_engineer → platform_engineer →
security_engineer → technical_writer → verifying → devops_release_engineer →
site_reliability_engineer → support_engineer → privacy_compliance_engineer →
done`.

`can_advance_to(to)` compares against `next_status()`. `machine::gate_for`
keeps its signature and maps the three stage boundaries:

- `(Status::Idea, Status::UxResearcher)` → `GateKind::Proposal`
- `(Status::Ready, Status::Implementing)` → `GateKind::DefinitionOfReady`
- `(Status::PrivacyComplianceEngineer, Status::Done)` → `GateKind::DefinitionOfDone`

Placing the Proposal gate on leaving `idea` (the first transition on the chain)
preserves the existing planner contract: a planner that reports `ok` without
attaching a draft cannot leave `idea`; the gate refuses, the ticket waits in
`idea` with the refusal recorded, and reconcile does not re-invoke the planner.
The Ready pre-step DoR advance in `process_trigger` stays unchanged: the
implementer step still runs once (after the gate moves Ready→Implementing) and
on completion/skip advances Implementing→FrontendEngineer. `next_status` is
reported by the board's advance mapping; `dto::PIPELINE` becomes the
non-blocked 18-status lifecycle chain and its lockstep test walks
`next_status()` from `idea` to `done`.

### D3 — Needfulness evaluation as a task-verdict variant

Rather than adding another tool-free turn (which would double prompt/parser
churn and let an agent decide before seeing selected bestpractices context),
needfulness is evaluated in the task turn and signalled by a new verdict
variant. Add `Verdict::NotNeeded { reason }` parsed from
`unicron-verdict: not-needed: <reason>` (new `NOT_NEEDED` spelling handled in
`parse_verdict_line`; backtick normalization applies). Every task prompt gains a
needfulness block stating: needed means valuable outcomes will occur if the
agent works through to conclusion of its role goal before the ticket hands off
to the next status on the board; the agent must decide before doing work; if
not needed it must not modify files and must end with
`unicron-verdict: not-needed: <reason>`; if needed it performs the role goal
and uses the existing verdict lines (`ok`, `failed`, `failing-tests`,
`contradictory-requirements`). The block sits with the role-specific dynamic
sections after the static protocol/operating-rules prefix.

Runner/outcome changes:

- Add `OutcomeKind::Skipped { reason: String }` and
  `RoleOutcome::skipped(session_id, reason)`. `EscalationEngine::apply` treats
  `Skipped` as non-failure (no `record_failure`; no escalation) — though a
  verifier skip has already cleared gate inputs so the final DoD fails closed.
- `BestPracticesAudit` gains
  `#[serde(default)] needed: Option<bool>` and
  `#[serde(default, skip_serializing_if = "Option::is_none")] needfulness_reason:
  Option<String>`, and `StepOutcome::Skipped`. `run_step_admitted` sets
  `audit.needed = Some(true)` for completed/failed verdicts once the task
  verdict is parsed and `Some(false)` plus the reason for a not-needed verdict;
  early infrastructure failures leave `None`. `attach_step_audit` maps Skipped
  to `StepOutcome::Skipped`. The server DTO `BestPracticesAuditInfo` and board
  audit section expose the decision/reason; serde defaults keep legacy rows
  decoding.
- Add `ActionOutcome::Skipped` and `step_action` arms for all sixteen agent
  roles (each role's action label; e.g. planner "draft proposal", implementer
  "implement change", verifier "verify implementation", gatekeeper "review
  readiness", specialist roles their role action). For a skipped outcome
  record `AgentAction` with `ActionOutcome::Skipped` and the audit event.
- `apply_step_outcome_inner` treats `Completed | Skipped` as "successful
  handoff": record AgentAction/audit, run verifier artifact attach (test
  results + intent proof refresh on verifier completed/skipped step at
  `verifying`, clearing stale inputs when files are absent), then attempt to
  advance to `next_status()` using `machine::advance`.
- A skipped step that would cross an unmet gate is refused exactly like a
  completed step (ticket stays, gate refusal recorded). A planner skip at
  `idea` therefore cannot bypass the Proposal gate.
- Keep planner change-id attachment only for `Verdict::Completed { change_id }`
  (not-needed carries only a reason); the planner's draft link-back requirement
  holds for completed steps.

### D4 — Final-status gate, lifecycle, and refusal handling

The Definition of Done gate now guards `privacy_compliance_engineer → done`.
Generalize the runner's hard-wired verifier blocks in
`apply_step_outcome_inner` to the final non-terminal status:

- Define a helper `is_final_status(status)` (`next_status() == Some(Done)`,
  i.e. `PrivacyComplianceEngineer`).
- The lifecycle-finalizer block runs when the step outcome is
  `Completed | Skipped` at the final status and
  `check_definition_of_done_without_lifecycle(ticket).approved`: call the
  `ProjectLifecycle` port once (checkpoint/reuse keyed by project root +
  change id), record `LifecycleReport`, and rebase test-result paths after a
  possible archive move. Failure to configure/mount/complete records a failed
  lifecycle report as before.
- The DoD-refusal special branch generalizes from `role == Verifier` to the
  final-status advance attempt: when `machine::advance(..., Done, ...)` returns
  `GateRefused { gate: DefinitionOfDone, unmet_criteria }`, record the current
  status agent's `AgentAction` as `Failed`, build a failed `RoleOutcome` with
  the unmet criteria as summary/evidence, and feed the escalation engine. This
  bounds retries via the consecutive-failure threshold and lets reconcile
  re-derive the final status trigger (refused DoD never waits for human input,
  unchanged in `refused_gate_waits`).
- Verifier artifact attach and intent proof verification stay on the verifier
  step at `verifying`; the real record-test-results/proof checks remain
  unchanged. Failing tests still escalate through the engine's completed-step
  detector in `verifying`.

### D5 — Specialist prompts and deliverables

`step_ask(status, role, change_id)` gains arms for all twelve specialist
statuses describing each role's concrete deliverable for the ticket, with
artifacts recorded inside the linked OpenSpec change directory (or repository
docs/evidence) and a repo-relative path discipline (no `/tmp`). Each ask is
paired with the needfulness block and the normal verdict protocol. `push_role_
version_guidance` treats every role except planner/human/system as a downstream
role using pinned versions; verifier-only and gatekeeper-only blocks stay
scoped to those roles/statuses. The twelve agent definition bodies carry the
role mission, responsibilities, owned artifacts, and ground rules from the
bestpractices role-foundations guidance; unicron does not duplicate the
sidecar's full practice text, which still reaches each step through the
selected bestpractices pieces.

### D6 — Persistence migration `0009_status_agent_roles.sql`

No ticket-status constraint change is needed (already all 19). Widen the role
CHECK constraints on `ticket_events.role` and `sessions.role` to include the
twelve new role slugs (alongside the existing four + human + system), and widen
`ticket_events.outcome` to include `'skipped'`. Existing rows are untouched.
`pg::role_from_str`/`outcome_name` and the round-trip tests cover the expanded
vocabulary.

### D7 — Bootstrap backfills all sixteen agent definitions

Add a role-agents bootstrap marker that checks all sixteen
`.opencode/agents/<role>.md` files exist (names from `unicron_config::ROLES`),
and call `unicron_config::install_agent_definitions(project, false)` as the
first bootstrap step in `SystemProjectBootstrapper::ensure` (new
`BootstrapStep::RoleAgents` + label, included in `project_is_bootstrapped` and
creation-step reporting). Because `install_agent_definitions` skips existing
files, hand-tuned definitions survive and only missing specialist definitions
are backfilled before ticket work. Project creation/activation keep their
explicit install calls (idempotent), and `unicron init` already installs.
Bootstrap tests get fixtures seeded with the definitions they expect or assert
the new step.

### D8 — Server/board/CLI propagation

- `dto::PIPELINE` → lifecycle chain (18 entries, excluding `blocked`);
  board advance control targets `Status::next_status` instead of adjacent
  pipeline constant; tests assert the chain and that blocked/done offer no
  advance.
- `role_slug`/`parse_role` derive from `ActorRole::ALL`, so new roles flow
  through sessions, transcripts, audit DTOs, and relay automatically; any
  exhaustive `match` on `ActorRole`/`ActionOutcome`/`StepOutcome` gains arms.
- Audit drill-down renders needfulness decision/reason and the `skipped`
  outcome label.
- Reconcile's `next_pipeline` and gate-wait logic switch to `next_status`;
  check `gate_for` in `real.rs` so the Proposal gate refusal at
  `idea→ux_researcher` still triggers the planner drafted-proposal link-back
  path, and the DoD refusal at `privacy_compliance_engineer→done` remains
  non-waiting.

### D9 — Post-verification roles preserve verified behavior

Statuses after `verifying` (`devops_release_engineer`,
`site_reliability_engineer`, `support_engineer`,
`privacy_compliance_engineer`) produce records, specifications, plans,
documentation, and evidence artifacts only. Their step asks and installed
agent definitions forbid modifying application implementation, tests, runtime
configuration, or verification artifacts after verification. The runner
snapshots protected project files before and after a post-verification step;
on a completed or skipped outcome, any added, modified, or removed protected
file converts the outcome to a failed step (`failure_stage =
post_verification_change`) with the changed paths as evidence, so the step
does not advance and the failure counts toward escalation. Allowed changes are
markdown documentation and artifacts under the ticket's linked change
directory except the protected verification inputs (`test-results.json`,
`intent-proof.json`, `verification-plan.json`, `proofs/`,
`evidence/built_code.rs`, `evidence/test_code.rs`).

### D10 — Final-status handoff refreshes verification inputs

Because the final status retries and human resumes happen after post-
verification work, a completed or skipped final-status step refreshes the
ticket's `TestResults` from `openspec/changes/<id>/test-results.json`
(attaching valid results and clearing stale results when missing/malformed)
and re-verifies the change's Lean intent proof against the ticket's project
root before running the lifecycle finalizer and the Definition of Done gate.
Repaired artifacts therefore unblock retries/resumes without re-running the
verifier status, while missing or invalid inputs fail closed.

## Risks / Trade-offs

- [Existing projects gain new auto-invoked agents] → Backfill installs
  definitions before ticket work; non-terminal specialist-status tickets will be
  evaluated on next reconcile; this is the intended behavior and the needfulness
  check lets agents skip cheaply.
- [Needfulness decided after selection turns] → Agents with a loaded sidecar
  still pay for document/piece selection before a not-needed verdict. Accepted
  to keep one verdict protocol and bounded churn; a future change can add a
  tool-free pre-check turn.
- [Longer pipeline for every ticket] → Up to twelve additional model steps per
  ticket, mitigated by not-needed skips and by existing selection cache; agents
  can skip irrelevant roles without writing artifacts.
- [Test surface] → Runner mocks/tests assume six-step chain and verifier-owned
  DoD/lifecycle; many fixtures need updated status walks and the new
  `not-needed` verdict variants. Mitigation: keep gate rules and outcome APIs
  stable, add focused tests for skip/gate/lifecycle behaviors, update fixtures
  mechanically.
- [Migration rollback] → 0009 only widens CHECK constraints; if new-role rows
  exist, downgrading the constraint would fail. Mitigation: rollback code
  without shrinking constraints, or clean/translate new-role rows before
  rollback.

## Migration Plan

1. Deploy migration `0009` (additive CHECK widening; no data rewrite).
2. Ship code/config/prompts/agent definitions; existing projects backfill
   missing agent definitions on activation and before ticket work
   automatically.
3. Existing non-terminal tickets in specialist statuses begin their status
   agent's needfulness evaluation on the next reconcile pass; `blocked`/`done`
   tickets are unaffected.
4. Rollback: revert the code to the previous release (old code never writes new
   role/outcome values); keep the widened constraints, or if shrinking is
   required, first ensure no ticket events/sessions reference the new roles or
   `skipped` outcome.
