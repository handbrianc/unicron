# Proposal

## Why

A completed HelloWorld run exposed avoidable audit and assurance gaps: the UI
did not show model or effort, selected best-practice pieces had no structured
application evidence, full transcripts lived only in the app container's
writable layer while the Postgres fallback held only summary rows, sessions
stayed open after `done`, the deployed image did not match the checked-out
source, and the repository had no CI checks. The run's code outcome was sound,
but a reviewer could not reliably see how it was produced or trust its record
later.

## What Changes

- Consolidate the open PRs #44–#48 branch work into this change branch so the
  prompt, model/effort, non-root mount, and intent-proof fixes can land through
  one reviewed PR.
- Show each session's task model and effort level in the ticket session list,
  preserve closed-session state across restarts, and keep model-switch and
  selection/task model effort visible in transcripts and audit records.
- Make transcripts durable and complete: persist OpenCode data and cache in
  Compose named volumes; automatically snapshot transcripts after every role
  step and finalize (snapshot then close) sessions when a ticket reaches
  `done` or `blocked`; store prompts, assistant text, model/effort switches,
  tool/action summaries, and run markers in the fallback; keep raw reasoning
  live-only; paginate and chronologically sort live reads; return
  chronological fallback data if OpenCode returns an empty closed-session
  response.
- Normalize transcript presentation: render known message kinds, suppress
  blank/unrenderable rows, and present the system prompt as a collapsed
  detail rather than an empty row.
- Add structured best-practice auditing: the runner records selected documents,
  requested/kept/omitted piece IDs, budget usage, and selection/task models;
  role prompts require per-piece application-or-N/A evidence lines; verifier
  steps record per-item QA checklist attestations; missing attestations are
  flagged; the ticket drill-down renders the audit records.
- Add build provenance and CI: pass revision/source/version/timestamp build
  args into OCI image labels, add a GitHub Actions workflow validating Rust
  quality, hydrate compilation, OpenSpec validation, Playwright tests, and
  image labels, and correct stale README claims about shipped toolchains.
- Update OpenSpec context and add focused unit, integration, API, browser E2E,
  and Compose checks for all new behavior.

## Capabilities

### New Capabilities

- `ci-gates`: Repository CI validates formatting, linting, workspace and
  hydrate compilation, tests, OpenSpec specs, dashboard browser behavior, and
  container image provenance metadata.

### Modified Capabilities

- `session-linkage`: Session visibility gains task model/effort and persisted
  closed state; transcripts gain automatic snapshot/finalization, durable
  fallback contents, chronological delivery, and blank-row elimination.
- `agent-orchestration`: Role steps gain structured best-practice selection
  and application audit records, with verifier QA adherence attestations.
- `kanban-board`: Ticket drill-downs gain session model/effort badges and a
  best-practices audit section; transcript rendering shows system prompts
  collapsed and handles chronological messages cleanly.
- `factory-configuration`: Compose gains durable OpenCode data/cache volumes
  for the app service, and runtime images gain OCI provenance labels/build
  arguments; README deployment guidance is corrected.

## Impact

- Rust crates: `core` (session/transcript types, best-practice audit event and
  parsers), `opencode-client` if message-kind helpers are needed,
  `orchestrator` (runner prompts, attestation parsing, finalizer port, mirror
  tests), and `server` (transcript projection, snapshot/finalization, DTOs,
  board UI, CSS, API tests).
- Web UI: session list, transcript pane, ticket drill-down best-practices
  section, and new selectors/styles; existing documented transcript selectors
  remain stable.
- Deployment: `Dockerfile`, `docker-compose.yml`, `README.md`,
  `.github/workflows/ci.yml`, and e2e fixtures/stubs as needed.
- Data compatibility: no SQL schema migration is required; new audit data is
  stored as JSONB ticket events, session/transcript structs remain
  serde-compatible with defaults, and existing OpenCode transcript history is
  readable. Existing ticket events and transcripts without audit metadata read
  as empty/absent.
- Consolidates open PR branches #44–#48 (`change/guide-intent-proof-artifacts`
  chain, `change/show-transcript-model-effort`, and
  `change/non-root-project-mounts`) into the change branch; those PRs remain
  separate until this PR is reviewed.
