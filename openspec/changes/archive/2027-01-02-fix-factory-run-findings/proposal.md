# Proposal — fix-factory-run-findings

## Why

The latest Pac-Man factory run exposed seven reliability, throughput, and
observability defects: a valid multi-claim intent proof was rejected on a
duplicate `outcome_id`; the ticket then spun empty final-status privacy steps
until blocked; strict single-ticket execution serialized the board; every role
step opened a new OpenCode session; skipped/retried work repeated project-wide
audits and checkpoints; ticket detail had no changed-files or diff view; the
host terminal was disabled by default; and PRD promotion produced granular,
partially duplicated idea tickets. These fixes make the factory's proofs,
scheduling, sessions, evidence, terminal default, and PRD export usable for
normal long-running projects.

## What Changes

- **Intent proof**: allow multiple claims to share one `outcome_id` while
  keeping claim `id`, `theorem`, and normalized safe id unique; update verifier
  prompt, spec, and regression tests.
- **Final-status remediation and lifecycle scope**: precheck test-results and
  proof inputs before opening a final-status session, so a failing proof
  records a DoD refusal without looping empty privacy sessions; lifecycle
  requires the ticket's linked-change proof and records unrelated archived
  proof failures as advisory; cache unchanged proof verification results.
- **Controlled active-ticket concurrency**: add environment-only
  `UNICRON_ACTIVE_TICKETS` (default 3, range 1..=8); admit up to the active
  window of unfinished, non-blocked tickets in work order, excluding `Done` and
  `Blocked` from stalling later tickets; wake and reconcile the window. Mutating
  role steps remain project-serialized until per-ticket worktree isolation is
  introduced separately.
- **Per-ticket role session reuse**: reuse one open OpenCode session per
  `(ticket, role)` across retries and status reappearance, tracked with a
  per-step activity marker; open fresh sessions for closed/model-changed/remote-
  gone sessions and finalize once at terminal status.
- **Duplicate-work reductions**: cache parsed bestpractices sidecar
  library/bundles by source fingerprint and cache proof verification results;
  avoid empty final-status privacy sessions and reuse role sessions across
  retries.
- **Ticket changed files and diff UI**: record per-ticket baseline/head commit
  provenance; expose path-confined, size-limited ticket changed-files and
  line-numbered diff APIs; add a changed-files section and side-by-side diff
  viewer to the ticket drill-down.
- **Terminal default opt-in**: make `UNICRON_TERMINAL` default enabled when
  unset/blank while explicit false/off disables it; add a persisted UI opt-out
  (`factory_state.terminal_opt_out`) with environment precedence, immediate
  endpoint enforcement, exposure warnings, and updated security docs/tests.
- **Grouped PRD promotion**: add a deterministic grouping layer above atomic
  ideas for promotion so related requirements become one broader ticket while
  every intent remains covered and the atomic Lean proof stays intact; filter
  glossary/RFC-2119 boilerplate via versioned extraction; expose groups in the
  PRD API/UI and keep idempotent promotion within the 32-idea batch bound.

## Capabilities

### Modified Capabilities

- `intent-proof`: multiple claims may share one outcome id.
- `agent-orchestration`: active-ticket window, final-status precheck, linked-
  proof lifecycle scope, proof caching, per-ticket session reuse, bounded
  reconcile backoff.
- `factory-configuration`: `UNICRON_ACTIVE_TICKETS` runtime knob, sidecar/memory
  cache behavior, terminal default/precedence.
- `host-shell-terminal`: default-enabled terminal, persisted UI opt-out,
  environment precedence, exposure warning behavior.
- `prd-discovery`: grouped promotion over atomic ideas, versioned extraction
  filtering, group-aware auto-promotion and API.
- `ticket-management`: active-window funding/order semantics, linked-proof
  lifecycle completion, ticket baseline/commit provenance, terminal setting.
- `session-linkage`: ticket+role session reuse, per-step marker, snapshot and
  finalization semantics.
- `kanban-board`: changed-files list and side-by-side diff drill-down, terminal
  opt-out control, grouped PRD candidate presentation, active-window copy.
- `project-memory`: cached sidecar library/bundle parsing with source digest
  and remote HEAD invalidation.

## Impact

- Code: `crates/core` (intent proof, ticket/lifecycle, PRD grouping/extraction,
  session store, ports, Postgres repositories, migrations `0015`/`0016`),
  `crates/config` (runtime knobs, terminal parsing, sidecar/memory cache),
  `crates/orchestrator` (runner precheck, session reuse, prompts, checkpoints),
  `crates/server` (state/reconcile/admission/wake, lifecycle, changes API,
  DTOs, settings, board UI, PRD promotion/API).
- Data: additive migrations for session step marker and terminal opt-out;
  existing tickets and verified PRD manifests stay readable/verifiable.
- Docs/config: `README.md`, `openspec/config.yaml`, affected specs, Compose
  environment comments/defaults, `docker-compose.yml`.
- Tests: core unit/Postgres tests, orchestrator runner/session tests, server
  API/settings/PRD/lifecycle/changes/terminal tests, board SSR tests, and
  Playwright coverage for changed-files diff and terminal default/opt-out.
- No new third-party dependencies.
