# Design

## Context

The investigation observed one project-wide `tokio::sync::Mutex` per project
(`ProjectStepLocks::try_lock_project`), a NATS queue that acked triggers at
receive time before `process_trigger` checked the lock, and a reconcile loop
that republished every quiet ticket every 2 s. It also observed repeated
per-session prompt context and repeated planner reads of project files,
sibling artifacts, and environment probes.

## Goals / Non-Goals

**Goals**
- Keep project mutation safe while allowing safe artifact-only concurrency.
- Never drop a received trigger just because another step holds the project.
- Bound and slow reconcile re-derivation so queue traffic stays proportional
  to real retryable work.
- Send ticket context once per role session and reuse shared project context.
- Make per-step/queue timing observable through persisted audits and HTTP.

**Non-Goals**
- Reusing one OpenCode session across all stages of a ticket; role separation,
  model/agent switching, permission boundaries, transcript attribution, and
  context-window growth make that unsafe (separate sessions per role step
  remain).
- Changing project source code, LLM provider/model choice, or adding a DB
  migration.

## Decisions

### 1. Project step lock: shared artifact lane, exclusive mutation lane

`ProjectStepLocks` maps canonical project roots to an `Arc<tokio::sync::RwLock<()>>`
(or keeps an exclusive `Mutex` with a separate artifact lane). Planning/design
roles (`planner`, `ux_researcher`, `product_designer`, `gatekeeper`) write only
their own linked change directory and acquire a shared read guard. Mutating
roles (`implementer`, `verifier`, `frontend_engineer`, `data_engineer`,
`ai_ml_engineer`, `platform_engineer`, `security_engineer`,
`technical_writer`, `devops_release_engineer`, `site_reliability_engineer`,
`support_engineer`, `privacy_compliance_engineer`) and all post-step
apply/lifecycle/commit work acquire an exclusive write guard. Tokio's
RwLock queue is fair: a waiting writer blocks new readers, so the endless
planner stream cannot starve downstream mutating work. `.unicron` memory /
lookup materialization writes are serialized with a small per-project memory
mutex shared by artifact roles (atomic writes remain as a safety net).

`process_trigger` awaits the appropriate guard instead of dropping on busy.
While waiting, a trigger is simply pending in the runner; after acquisition it
re-checks ticke status as usual. Shutdown cancellation drops the wait safely.
The stale-ticket check and rechecks still protect against ticket changes
during the wait.

### 2. Reconcile throttle and NATS retention

`SessionRegistry` owns a lightweight `ReconcileThrottle` (in-memory, keyed by
`(ticket_id, status)` and last `updated_at`). `reconcile_once` asks whether the
ticket is due before publishing and records the publish afterwards. First
publish is immediate (preserving recovery on the first tick); subsequent
republishes back off exponentially: base 15 s, doubling to a 10-minute cap,
plus deterministic jitter derived from ticket id/status/attempts to spread a
large PRD backlog. A changed ticket `updated_at` or status resets the schedule.
If the reconcile interval is zero (test harness "no debounce"), due checks pass
immediately.

Default reconcile cadence becomes 5 s (`UNICRON_RECONCILE_MS` still wins; the
Compose default is raised from 1 s to 5 s). `NatsWorkQueue` creates the stream
with bounded retention (256 MiB, 500k messages, 24 h max age) and updates an
existing stream's unbounded limits in place, so old accumulated traffic is
trimmed rather than growing forever. Pending triggers remain re-derivable from
ticket status per design D8.

### 3. Context delivered once per role session

Because the same OpenCode session already receives the tool-free needfulness
turn, the full ticket context (intro, deduplicated intake, proposal,
supplemental docs, current-state doc, PRD excerpt) and the step ask are placed
in the needfulness prompt once. The follow-up task prompt keeps the stable
static prefix (verdict protocol, operating rules) plus guardrails, preflight
summary, failure/retry context, role-specific instructions, and a compact
reference to the ticket context/step above. The old rule requiring full ticket
context in the task prompt is updated because selection prompts no longer
carry ticket artifacts; context still exists in the session once.

Planner prompts additionally carry a shared project environment-preflight
summary when available and a bounded PRD source excerpt from intake. The
planner step ask tells it to copy/adapt the shared preflight into the change's
`environment-preflight.json` and only run targeted probes when required. After
a planner completion, the runner best-effort writes the change preflight to
`.unicron/environment-preflight.json` (atomic write) for subsequent tickets.
Operating rules forbid scanning sibling changes for style or reading the full
PRD manifest/source; the supplied excerpt and shapes are authoritative.

### 4. PRD excerpt promotion

Add an optional serde-defaulted `source_excerpt` field to `Intake` (stored in
the existing intake JSONB, no migration). During PRD promotion, build a
bounded excerpt from the manifest's intents: covered intent statements plus
nearby intents from the same source locator, formatted as
`filename:locator — statement`, capped (e.g. 1,200 chars). This keeps exact
requirement context available to the planner without per-ticket file reads.

### 5. Observability

Extend `BestPracticesAudit` with defaulted timing fields: step duration, queue
wait, and turn-latency summary (turn count/median/p90/max gaps computed from
task transcript timestamps). Persisted in the audit event JSON and exposed via
the existing ticket detail/audit mapping (serde-compatible for legacy rows).

`GET /api/metrics` returns active project, generated timestamp, ticket total and
counts by status, oldest non-terminal ticket age per status, and optional NATS
stream/consumer queue metrics. `TriggerSink` gains a defaulted async
`queue_metrics` method; the NATS sink implements it with JetStream stream and
consumer info calls. The in-memory stack reports queue as null.

### 6. Session-per-ticket across all stages: not implemented

A single OpenCode session per ticket across all roles is rejected: sessions
are created with a role agent and task model, switching agents/models mid-run
and relaxing permissions risks role-boundary contamination (especially
verifier independence), the session/transcript linkage schema assumes one role
per session, title-based mirroring binds role-ticket pairs, and a multi-stage
transcript accumulates history/compaction risk. Keep one session per role step
with shared project context artifacts and prompt economy instead.

## Risks / Trade-offs

- Shared artifact concurrency relies on roles only writing their own change
  directory; prompt asks continue to state that boundary, and memory writes
  are mutex-serialized.
- In-memory reconcile throttle resets on process restart; first post-restart
  tick may republish one trigger per eligible ticket, bounded by stream limits.
- Existing tests that assumed axing/dropping a busy trigger must be updated to
  queued-wait semantics; tests using zero reconcile interval retain immediate
  publishing.
- Trimming stream retention may discard very old pending triggers; status-based
  reconcile re-derives them.
