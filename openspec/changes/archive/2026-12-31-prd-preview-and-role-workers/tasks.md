# Tasks

## 1. PRD discovery guardrails and preview promotion

- [x] 1.1 Add `MAX_PRD_IDEA_CANDIDATES=512`, `MAX_PRD_PROMOTE_IDEAS=32`, and
  `PrdError::TooManyIdeas` with limit-naming refusal in `prepare_discovery`,
  manifest validation, and coverage gaps.
- [x] 1.2 Reject non-deliverable Markdown table rows (definitions/glossary/
  `TC-` rows and rows lacking an uppercase normative modal) and
  `Scenario:`/`Given`/`When`/`Then` scenario fragments in `is_tangible_outcome`.
- [x] 1.3 Deduplicate drafted ideas by canonical case/punctuation/whitespace-
  insensitive statement tokens, merging `covers`, and compare canonical keys in
  coverage validation and Lean statement evidence.
- [x] 1.4 Make `AppServices::prd_discovery` preview-only: verify/store the
  manifest with no tickets or triggers.
- [x] 1.5 Add `AppServices::prd_discovery_promote` and
  `POST /api/prd/discovery/{id}/promote` accepting `{"idea_ids":[...]}`:
  bound project, verified-proof gate, non-empty/known selection validation,
  32-per-request cap, manifest-order promotion, incremental manifest writes,
  and idempotent skip of already-promoted candidates.
- [x] 1.6 Update and add core/server tests for filtering, caps, dedupe,
  preview-only upload, subset promotion, invalid selection, verified-proof
  gate, idempotent re-promote, and detail output.

## 2. Board selection UI

- [x] 2.1 Update PRD discovery panel copy for preview then selection flow and
  remove board refetch after upload.
- [x] 2.2 Render idea candidate checkboxes with promoted state/ticket ids,
  selection count/32-per-request enforcement, and a Promote selected action
  wired to the promotion endpoint; update SSR/unit tests and styles.

## 3. Per-role worker concurrency

- [x] 3.1 Add `UNICRON_ROLE_WORKERS` parsing/resolution (`RoleWorkers`,
  `role_workers`) with defaults planner 3/others 1, bounds planner 1..=4 and
  others 1..=8, named errors, and legacy `UNICRON_PLANNER_WORKERS` precedence.
- [x] 3.2 Spawn resolved per-role worker counts in `crates/server/src/real.rs`
  sharing project step locks; update module comments and exports.
- [x] 3.3 Add config unit tests for defaults, overrides, malformed/duplicate/
  unknown/out-of-range values, and legacy precedence.

## 4. Deployment, docs, validation

- [x] 4.1 Update README, OpenSpec specs/context, Compose env pass-through for
  worker knobs and Postgres pool size, and local `.env` tuning.
- [x] 4.2 Back up Postgres tables and project OpenSpec state; disable
  `auto_approve_proposals`; prune stale `idea` tickets and orphan change
  directories; reset the stale NATS work queue.
- [x] 4.3 Run core/config/server PRD tests and formatting; rebuild and restart
  the Compose app; verify per-role worker counts, empty stale queue, and
  preview/promotion behavior.
