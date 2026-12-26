# Proposal

## Why

The board's nineteen columns cover nineteen bestpractices job roles, but twelve
of those role statuses have no agent role, no default trigger, and no successor,
so specialist work can never actually be routed through them. At the same time,
a ticket currently walks only the fixed six-step pipeline and every column's
agent does its work unconditionally, even when that role has nothing valuable
to contribute to the ticket — wasting model runs and producing irrelevant
artifacts.

## What Changes

- Give every role-lane status that lacks one its own governing agent: add twelve
  agent roles (`ux_researcher`, `product_designer`, `frontend_engineer`,
  `data_engineer`, `ai_ml_engineer`, `platform_engineer`, `security_engineer`,
  `technical_writer`, `devops_release_engineer`, `site_reliability_engineer`,
  `support_engineer`, `privacy_compliance_engineer`). Existing statuses keep
  their existing agents (`idea` → planner, `proposed` → gatekeeper, `ready`
  and `implementing` → implementer, `verifying` → verifier). `done` stays the
  terminal state and `blocked` stays the human-escalation lane; neither gets an
  autonomous agent.
- Make the board's lifecycle column order the ticket routing order: each
  non-terminal, non-blocked status advances to the next column on the board
  (`idea → ux_researcher → product_designer → proposed → ready → implementing →
  frontend_engineer → data_engineer → ai_ml_engineer → platform_engineer →
  security_engineer → technical_writer → verifying → devops_release_engineer →
  site_reliability_engineer → support_engineer → privacy_compliance_engineer →
  done`). Existing gates stay at their stage boundaries: Proposal on leaving
  `idea` (the first transition onto the chain, guarding downstream proposal
  work), Definition of Ready on `ready → implementing`, and Definition of Done
  at the final transition into `done` (with the post-Done lifecycle finalizer
  running before that final transition).
- Before doing a status agent's task work, that agent evaluates whether the
  ticket is **needed** for its role: needed means valuable outcomes will occur
  if the agent works through to conclusion of its role goal before the ticket
  hands off to the next status on the board. If needed, the agent performs its
  goal and then hands off to the next board status. If there is no value or it
  is not worth proceeding, the agent records the skip and the system moves the
  ticket to the next board status without running the role's deliverable work.
- Extend role configuration and project bootstrap to cover all sixteen agent
  roles: per-role model overrides/selections for the twelve new roles and
  sixteen installed agent definitions (existing definitions remain preserved
  unless forced).
- **BREAKING**: The previous behavior where the twelve role statuses were
  off-pipeline, invoked no agent, and had no advance action is replaced. The
  automated pipeline now traverses the full lifecycle column order with
  needfulness skips instead of jumping over specialist lanes.

## Capabilities

### New Capabilities

(none)

### Modified Capabilities

- `kanban-board`: the nineteen columns are the routing chain; role statuses no
  longer wait without an agent or lack an advance path, and each column has a
  governing agent.
- `agent-orchestration`: status entry invokes a status-governing agent for every
  non-terminal, non-blocked status; before task work the agent runs a
  needfulness evaluation; not-needed outcomes skip to the next board status;
  completion advances to the next board status, and gates/lifecycle move to the
  new stage boundaries.
- `factory-configuration`: sixteen factory roles (four existing plus twelve
  specialist roles), their per-role model configuration, and sixteen seeded
  role agent definitions in bootstrapped projects.
- `ticket-management`: draft link-back advances to the next lifecycle status
  rather than directly to `proposed`; readiness and completion gates remain at
  their stage boundaries on the expanded chain.

## Impact

- Core domain: `Status` successor/default-role mapping, `ActorRole` vocabulary,
  gate-for-transition mapping, machine advance tests, work trigger role lookup.
- Config: `Role`/`ROLES`, `RolesConfig`/`RoleConfig` parsing, model resolution,
  agent definition installation (sixteen definitions), CLI/config reporting.
- Orchestrator: per-role prompts and step asks for twelve new roles, the
  tool-free needfulness evaluation turn and parser, skip-to-next-status
  transition handling, expanded next-status advance, lifecycle finalizer moved
  before the final `done` transition, NATS role consumers for new roles.
- Server: board/detail role display, board advance target following the full
  lifecycle chain, reconcile/trigger handling for new statuses, lifecycle
  finalizer trigger timing, bootstrap expectations (sixteen agents).
- Tests: core state-machine and status tests, config role/agent tests,
  orchestrator runner/stub/e2e tests, server API/board tests, and browser E2E
  column/advance expectations.
