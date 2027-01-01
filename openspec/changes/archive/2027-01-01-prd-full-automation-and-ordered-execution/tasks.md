# Tasks

## 1. Deterministic work-order evaluation

- [x] 1.1 Replace the broad implementation-band heuristic with a deterministic
  stage/phase/source-order evaluator (`evaluate_work_order`, `IdeaWorkOrder`)
  using whole-word title + requirement-subject phrase matching, excluding
  acceptance/ID/priority columns and incidental cross-references.
- [x] 1.2 Sort newly drafted candidates by evaluated order before assigning
  `idea-N` ids; keep ids/titles stable.
- [x] 1.3 Expose per-idea `work_order`, `work_stage`, and `work_rationale` on
  the PRD discovery API and return ideas in evaluated order, including existing
  verified manifests.
- [x] 1.4 Add core unit tests covering foundation/core before presentation,
  delivery, verification, documentation; explicit phase precedence; source
  order tie-breaking; deterministic evaluation of an existing manifest.

## 2. Persisted project work order

- [x] 2.1 Add `Ticket.work_order: Option<u64>` with serde default and
  execution-order key; add migration `0014_ticket_work_order.sql` with index.
- [x] 2.2 Add `work_order` to Postgres ticket insert/select/row mapping and
  expose it on `TicketSummary`.
- [x] 2.3 Assign sequential project work orders on ticket creation; promote
  PRD candidates in evaluated work order so promotion ranks match the
  evaluation order.

## 3. Controlled automatic PRD promotion

- [x] 3.1 Add queue-aware, backlog-bounded `auto_promote_prd_discoveries`:
  batch cap 32, refill low-water 8 unfinished tickets, skip when role broker
  pending backlog is at the reconcile guard (8), scan verified manifests
  deterministically, and reuse proof-gated idempotent promotion.
- [x] 3.2 Invoke automatic promotion at the end of `reconcile_once` so verified
  discoveries process without operator action while keeping board/queue load
  bounded.
- [x] 3.3 Add server integration tests for full-discovery auto-promotion in
  batches, admission pause above the low-water mark, queue backlog deferral,
  and idempotent continuation.

## 4. Strict exact-order execution

- [x] 4.1 Make status trigger publication order-aware (earliest unfinished
  ticket in its project only), wake the next ticket on `Done`, and suppress
  ineligible triggers across creation, promotion, transitions, and reconcile.
- [x] 4.2 Refuse out-of-order tickets in the server `WorkGate` admission as
  `out_of_order` and duplicate in-flight steps as `step_in_flight`; enforce
  ordering on manual `open_session`; map new errors to HTTP conflict.
- [x] 4.3 Restrict reconcile passes to the earliest unfinished ticket per
  active project so later tickets are not auto-approved/advanced out of order;
  keep blocked earliest tickets as a pause.
- [x] 4.4 Add server/orchestrator tests for strict ordering: only earliest
  trigger published, later ticket admission refused, duplicate in-flight step
  refused, finish wakes next ticket, blocked earliest pauses until resume, and
  reconcile processes only earliest.

## 5. Board presentation, docs, validation

- [x] 5.1 Update PRD discovery panel to show work order/stage and automatic
  promotion progress/status copy; show ticket work order on cards; update SSR
  tests and CSS.
- [x] 5.2 Update OpenSpec specs, project context, and change artifacts.
- [x] 5.3 Run `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`,
  and full `cargo test --workspace`; validate and archive the change.
