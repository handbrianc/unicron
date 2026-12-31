# Design

## Context

Measured live stack after the prior throughput change:

- One `RoleRunner` task per role consumes its durable NATS consumer
  sequentially. Planner steps measured 608.8s, 830.1s, and 610.0s for 3
  completions in ~43 minutes; planner queue wait reached 1,438,951 ms and max
  model turn gaps reached 593,893 ms.
- Reconcile suppresses in-flight steps only via sessions opened after the
  ticket's last save. A trigger pulled by the planner runner that is still
  queued behind other work has no session yet, so every backoff tick
  republished it again; the planner consumer accumulated 17,950 pending
  triggers.
- The live project had 1,600 tickets: 1,597 `idea`, 1 `ready`, 1
  `product_designer`, 1 `blocked`. PRD extraction promoted intents that are
  descriptive/metadata/experiential and cannot produce a tangible artifact.
- The model string already supports OpenCode V2 variants via `#<variant>`
  (`litellm/deepseek-ai/DeepSeek-V4-Flash#low`), and session/audit records
  report the variant as effort. The deployment was running without a planner
  variant.

The prior change already introduced a shared/exclusive `ProjectStepLocks`
(RwLock) where planner/artifact roles take a shared read lock and mutating
roles take an exclusive write lock, plus a per-project memory mutex. The
server clones one `RunnerOptions` across all role runners, so its
`Arc<ProjectStepLocks>` is already shared.

## Goals / Non-Goals

**Goals**
- Bounded planner concurrency that cannot explode load or race artifact writes.
- Reconcile stops adding duplicate queued triggers while keeping recovery when
  a trigger is genuinely lost.
- Planner model runs at lower reasoning effort with explicit configuration,
  and the effort is observable.
- PRD discovery creates idea tickets only for intents yielding tangible
  outcomes, without breaking Lean coverage proof consistency.

**Non-Goals**
- Reusing one OpenCode session across ticket stages.
- Changing project application source, adding a DB migration, or relaxing
  role boundaries.
- Retiring or bulk-deleting the existing idea ticket backlog automatically.

## Decisions

### 1. Bounded planner concurrency

Add an environment-only knob `UNICRON_PLANNER_WORKERS` (default 3, bounded
1..=4; invalid/zero/over-limit refuses startup naming the variable). In
`real::start`, connect the planner durable consumer once and spawn `N` planner
`RoleRunner` workers cloning the same `NatsWorkQueue` (same durable consumer,
concurrent JetStream pull batches) and cloning `RunnerOptions` (same
`Arc<ProjectStepLocks>`, repo/gateway/fanout handles). All other roles keep
one worker. Each worker still processes its pulled trigger serially, so the
number of concurrently active planner sessions is bounded by the knob.

Safety comes from the existing shared project step lock: planner workers hold
the shared artifact lock, mutating roles take the exclusive lock, and
`.unicron` memory writes use the per-project memory mutex. Tokio's fair RwLock
prevents planner readers from starving a waiting writer. Trigger status is
rechecked after lock acquisition as before.

### 2. Reconcile duplicate suppression and backoff

- Raise `RECONCILE_MAX_DELAY_SECONDS` from 600 (10 min) to 21,600 (6 hours),
  retaining base 15 s, doubling, deterministic jitter, and reset on status or
  `updated_at` change.
- Extend `ReconcileThrottle` with a pending-queued deadline recorded on the
  first publish for an unchanged ticket/status (`RECONCILE_QUEUED_TRIGGER_TTL`
  ~15 minutes). An unchanged ticket is not due again until both the backoff
  deadline and the queued deadline pass; later attempts use ordinary
  exponential backoff. A changed status/updated_at resets both.
- In `reconcile_once`, fetch queue metrics once per pass from the configured
  trigger sink (via `TriggerSink::queue_metrics`) and build per-role pending
  counts. Maintain a local pending count within the pass for triggers
  published by reconcile. Before publishing, skip when that role's pending
  count is at or above `RECONCILE_ROLE_PENDING_LIMIT` (small bound, e.g. 8),
  so reconcile cannot add more triggers to a role consumer with a large
  backlog and a single pass cannot flood a quiet role. If metrics are
  unavailable/None (in-memory harness or transient error), the guard is
  disabled and backoff/pending marker still protect.
- Existing in-flight session detection and zero-interval test behavior remain.

### 3. Planner low-effort configuration

Add `ENV_PLANNER_MODEL = "UNICRON_PLANNER_MODEL"` as an environment override
applied to `roles.planner.model` during config loading (empty means unset;
validation uses the existing model validator). Role-scoped override keeps
other roles on `[defaults]` / `UNICRON_DEFAULT_MODEL`. `RoleModels` resolves
the effective model unchanged, and the runner already maps `#low` to
`audit.task_effort = "low"` and sends it as the OpenCode `ModelRef.variant`.

Deployment configuration:
- Baked `unicron.toml` in `Dockerfile` adds `[roles.planner] model =
  "opencode/deepseek-v4.1-flash-free#low"` so the default Compose stack runs
  planner at low effort.
- `docker-compose.yml` passes `UNICRON_PLANNER_MODEL` through to the app
  service (empty default), allowing a deployment-level planner model such as
  `litellm/deepseek-ai/DeepSeek-V4-Flash#low` while other roles keep the
  instance default.
- Local deployment `.env` / `unicron.toml` (untracked) are updated for the
  running stack to set the planner model to the low variant.

### 4. PRD tangible-outcome intent rule

Add a deterministic `is_tangible_outcome(statement) -> bool` classifier and
tangible extraction helper in `prd_discovery.rs`. Eligible intents must imply
at least one tangible deliverable: application/source code, test code/QA
artifacts, documentation explicitly requested as a deliverable, application
assets (sprites/images/audio/fonts/textures/media/copy), configuration/build
scripts, schemas, APIs/endpoints/CLI, UI screens/layouts, or data/log/report
artifacts. Reject metadata/navigation/table headers/TOC, document-meta prose,
purely descriptive narrative/lore/copular statements, and aspirational or
experiential outcomes (e.g. "be fun", "feel immersive") when no concrete
action or artifact is requested.

Pipeline placement:
- `prepare_discovery` filters each source's extracted intents to tangible
  intents, renumbers retained intents contiguously per source, and stores only
  retained intents. Sources with no tangible intents remain recorded; if all
  sources yield none, refuse with a named `NoTangibleIntents` error before
  storing a manifest or creating tickets.
- `draft_atomic_ideas` defensively ignores non-tangible statements.
- `validate_sources_and_intents` re-extracts from actual bytes with the same
  tangible filter, so manifest verification and Lean proof evidence operate on
  the retained tangible intents; all existing Lean coverage theorems apply
  unchanged and every retained intent is covered exactly once.
- `MAX_PRD_DOCUMENT_INTENTS` still bounds the retained intent set (and raw
  extraction is bounded by existing upload limits).

## Risks / Trade-offs

- Deterministic heuristics can misclassify borderline prose. The rule is
  explicit and covered by focused accept/reject tests; fail-closed refusal when
  no tangible intent exists prevents empty-ticket runs.
- Raising the backoff cap slows recovery from a genuinely lost trigger;
  the queued marker expires in ~15 minutes and direct status saves still
  trigger immediately, so recovery remains bounded.
- Queue metrics fetch per reconcile pass adds one JetStream info query set per
  5 s; acceptable relative to flood prevention and same data `/api/metrics`
  already reads.
- Planner concurrency increases concurrent LLM calls up to the bound; the hard
  maximum 4 and shared lock keep project mutations and `.unicron` writes safe.
