# Design

## Context

- `crates/core/src/prd_discovery.rs` extracts document intents, drafts atomic
  idea candidates, verifies coverage, and stores manifests. The previous
  `implementation_band` ordered candidates by the earliest match of broad
  keyword lists anywhere in the statement, which misclassified incidental
  fragments and reversed the PRD's natural dependency order.
- `crates/server/src/state/mod.rs` owns ticket creation, promotion
  (`prd_discovery_promote`), save/publish (`save_and_publish_locked`), project
  binding, and the work admission used by the orchestrator `WorkGate`
  (`admit_ticket_project_bootstrapped`).
- `crates/server/src/real.rs` runs the reconcile loop; each pass re-derives
  status triggers for quiet tickets and is the retry mechanism.
- `crates/orchestrator/src/runner.rs` consumes role triggers concurrently
  across workers and calls the server `WorkGate` before opening a session;
  trigger reception acknowledges immediately.
- `crates/core/src/ticket.rs` + `crates/core/src/pg/ticket_repo.rs` persist
  the ticket aggregate; migrations previously ended at `0012`.

## Decisions

- **D1 — Evaluated work order is deterministic and derived, not mutable.**
  `evaluate_work_order(&PrdDiscoveryManifest)` sorts candidates by:
  1. explicit phase/step/milestone label on the statement (`phase_sort_key`),
  2. dependency stage inferred from the title plus the requirement subject
     cell (first 16 tokens, excluding ID/priority/acceptance columns):
     `foundation` (scaffolds, toolchains, data models/schemas, legal/IP/privacy
     constraints), `core` (simulation, rules, mechanics, input, timing),
     `experience` (rendering, visual/audio assets, operator options), `delivery`
     (WASM/browser/LAN/host packaging, performance/compatibility),
     `verification` (test plans, acceptance criteria, traceability),
     `documentation` (docs, READMEs, glossaries, appendices), and
  3. source order of covered document intents, then manifest idea id/index.
  Stage classification uses whole-word phrase matching with minimum evidence
  score 2, so incidental words in acceptance text or cross-references cannot
  reorder candidates. No manifest rewrite is needed: older verified manifests
  evaluate against their stored document intents/titles exactly like new ones.
- **D2 — Manifest drafting sorts before assigning ids.** New drafts sort
  groups by `(phase, stage, source order)` and only then assign `idea-N` ids
  and titles; ids remain a stable atomic partition of covered intents.
- **D3 — Persisted project work order.** Add `Ticket.work_order: Option<u64>`
  and migration `0014` (`tickets.work_order BIGINT`, indexed). New tickets get
  `max(existing project work_order) + 1`; PRD promotion iterates evaluated
  work order so a full discovery assigns sequential ranks in that exact order.
  Execution key: `(work_order.unwrap_or(0), created_at nanos, id)`, so legacy
  rows (None) sort first by creation time and ranked tickets follow in rank
  order. `TicketSummary` exposes the rank.
- **D4 — Controlled auto-promotion.** `AppServices::auto_promote_prd_discoveries`
  runs at the end of each reconcile pass. It requires an active bound project,
  defers when any role consumer pending count is at or above
  `RECONCILE_ROLE_PENDING_LIMIT` (8), and refills only while the active project
  has at most `PRD_AUTO_REFILL_BELOW` (8) unfinished (`status != Done`) tickets.
  When admissible it selects the first unpromoted candidates in evaluated work
  order for the first verified discovery with unpromoted candidates, capped at
  `PRD_AUTO_PROMOTE_BATCH` (32, matching `MAX_PRD_PROMOTE_IDEAS`), and calls the
  same promotion path as the manual endpoint (idempotent, proof-gated). This
  bounds board/queue growth while allowing a full discovery to drain without
  operator action.
- **D5 — Publish-time order gate.** `AppServices::publish_status_trigger` is
  async and suppresses a status trigger unless the ticket is the earliest
  unfinished ticket in its project (`status != Done`). This covers ticket
  creation/promotion, human status transitions, reconcile publishes, and
  auto-approve paths. When a transition enters `Done` through
  `save_and_publish_locked`, the server immediately publishes the next earliest
  unfinished ticket's trigger.
- **D6 — Admission-time enforcement (backstop).**
  `AppServices::admit_ticket_project_bootstrapped` (the server `WorkGate`)
  holds the project binding lock, checks active-project/bootstrap, refuses any
  ticket that is not the earliest unfinished ticket with `out_of_order`, and
  refuses a duplicate in-flight step when a session for the status role opened
  after the ticket's last save (`step_in_flight`). Runner direct
  delegation/retry publishes therefore cannot bypass ordering, and concurrent
  role workers cannot start a later ticket or duplicate the same earliest step.
  Manual `open_session` also refuses out-of-order tickets.
- **D7 — Reconcile only works the earliest ticket.** Each reconcile pass builds
  the earliest unfinished key per project from the loaded ticket list and skips
  every other ticket before auto-approval, gate refresh, or trigger
  derivation. Later tickets are untouched until earlier ones reach `Done`.
  The existing per-role pending guard and throttle remain for the earliest
  ticket.
- **D8 — Blocked earliest ticket pauses the project.** `Done` is the only
  finished status. `Blocked` remains unfinished, so a blocked earliest ticket
  stalls the queue until a human resumes/approves/installs the requested tool;
  this is the strict interpretation of exact order. Resume publishes only when
  the resumed ticket is earliest.

## Risks / Trade-Trades

- Stage lexicons are heuristics; ambiguous titles fall back to core stage and
  source order, which keeps the PRD's own section order authoritative unless a
  strong signal indicates otherwise. Evaluated output is deterministic and
  inspectable through rank/stage/rationale.
- Manual subset promotion can create later-ranked tickets before earlier
  candidates; later promotions get subsequent sequence numbers, so work order
  is the exact persisted promotion/evaluation sequence for created tickets.
- A human-blocked earliest ticket pauses all later tickets by design; the board
  must make the blocking ticket obvious to the operator.
- Concurrent ticket creations could tie work_order values; execution order
  still breaks ties deterministically by creation time and id.

## Migration / Compatibility

- Additive Postgres migration only; `work_order` nullable, older rows read as
  `None`. Serialized tickets default `work_order` for legacy payloads.
- Existing verified manifests are evaluated on read/promotion without
  rewriting idea ids or proof inputs; Lean coverage proofs remain valid.
- In-memory stack mirrors the same fields/ordering semantics.
