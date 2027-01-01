# Design

## Context

See `proposal.md` — Why. The Pong run showed that guardrail selection, honest
verification evidence, environment discovery, and role boundaries are coupled
through a few existing seams:

- `crates/config/src/memory.rs` owns schema 1 per-role project memory
  (`PROJECT_MEMORY_SCHEMA`, `read_project_memory`, `write_project_memory`,
  `SidecarSourceProvider`, git exclusion), and `crates/config/src/library.rs`
  owns the indexed piece vocabulary and library fingerprint.
- `crates/orchestrator/src/runner.rs` runs the needfulness turn, two LLM
  selection turns with selection-model switches, memory guardrails,
  attestation parsing (`parse_practice_attestations`), and task-prompt
  construction (`build_task_prompt`, `verdict_protocol_block`,
  `attestation_block`, step asks). `crates/core/src/audit.rs` defines the
  persisted `BestPracticesAudit` record carried as
  `EventKind::BestPracticesAudit`.
- `crates/core/src/ticket.rs` defines serde-backed gate inputs
  (`VerificationPlan`, `PlannedSuite`, `TestResults`, `SuiteResult`,
  `LifecycleReport`, `IntentProofResult`), persisted in nullable JSONB columns
  by migrations `0005` and `0007`. `crates/core/src/gate.rs` evaluates DoR and
  DoD from those structs; `crates/core/src/openspec_fs.rs` discovers and reads
  change artifacts.
- `crates/server/src/hosttools.rs` probes host tools, validates bare tool
  names (`validate_tool_name`), plans installs through `curated_packages` and
  `compute_plan`, and raises `host_tool_installation` escalations.
- `crates/server/src/serve.rs` exposes human ticket actions (including
  `approve`, `host-tool/approve`, `resume`) wired through `api.rs` and
  `state/mapping.rs` to the board drill-down (`app/board.rs`).
- `Dockerfile` builds a stack-agnostic runtime image whose utility copy list
  omits `tee` and `diff`; `README.md` and `openspec/config.yaml` describe the
  runtime and factory contract.

The bestpractices sidecar repository is an external source of guardrails. This
change consumes its `bundles.json` manifest and does not edit sidecar content.
The Pong run's completed proposal is archived; no Pong code is modified here.

## Goals / Non-Goals

**Goals:**
- Make guardrail application deterministic and small: one shared universal base
  plus role overlays built from sidecar `bundles.json`, with hard caps, exact
  piece validation, atomic writes, and a local on-demand lookup library.
- Keep the existing needfulness-first, gate-driven pipeline; remove selection
  turns, selection markers, and selection-model switching without changing
  task-model assignment or variants.
- Make verification evidence honest: a canonical environment preflight shared
  across roles, executable-scoped host install requests, separated host and
  browser E2E results, and a human-recorded browser sign-off/waiver gate.
- Define and prompt non-overlapping role ownership, keep prompt prefix stable,
  and make retries reuse compact context.
- Label the Lean intent proof as evidence binding and expose compact audit
  records, browser/preflight state, and proof labels in the drill-down.
- Preserve backward compatibility for persisted audit records, JSONB ticket
  inputs, legacy `selection_model` keys, and legacy intent-proof results.

**Non-Goals:**
- Editing the bestpractices sidecar repository or bundling a divergent
  guardrail corpus in Unicron.
- Proving runtime behavior or game semantics with Lean; the proof remains an
  evidence/metadata binding check.
- Installing application SDKs or browser runners into the Unicron runtime
  image; host/project environments provide them.
- Changing the database beyond adding nullable JSONB gate inputs and updating
  the sqlx offline cache.
- Re-running the Pong change or modifying Pong source/tests.

## Decisions

### Sidecar bundle manifest and loader

The sidecar publishes `bundles.json` at its repository root as selection
metadata only: `{"schema": 1, "universal": [piece-id...], "roles":
{"<role>": [piece-id...]}}`. Add a `crates/config` bundle module that
parses/validates strict JSON (supported schema, arrays for `universal` and
each role entry, non-empty string ids, exact known piece ids resolved from
`SidecarLibrary`), deduplicates ids preserving first occurrence, and applies
ancestor subsumption so an ancestor selection owns its descendant range.

Resolution preserves manifest order. Enforce caps before writing any memory:
universal ≤ 20 pieces and ≤ 8,000 chars; role ≤ 25 pieces and ≤ 10,000 chars;
combined ≤ 40 pieces and ≤ 18,000 chars. Oversized, malformed, unknown-id, or
missing manifests fail closed with the `bestpractices_bundle` failure stage
without truncating or falling back to LLM selection. Include the manifest bytes
and resolved structure in the deterministic library fingerprint so a
manifest-only change invalidates memory. The sidecar root `AGENTS.md` stays
outside the library and manifest.

### Project memory schema 2 and lookup library

Extend `crates/config/src/memory.rs`:
- `PROJECT_MEMORY_SCHEMA = 2` with a scope (`base` or `role`) and optional role
  slug in the metadata header.
- Shared base at `.unicron/memory/base.md` containing resolved universal pieces;
  role overlay at `.unicron/memory/<role>.md` containing non-base role pieces
  in manifest order. Role overlay metadata records `base_body_sha256`.
- Metadata keeps fingerprint, pieces (id, document id, char length), and body
  SHA-256. Reuse requires matching schema 2, scope/role, fingerprint, metadata,
  markers, body digest, and base-body digest.
- Build missing/stale files deterministically and write atomically via a
  same-directory temp file + rename after git exclusion; preserve existing
  valid memory on failure. Schema 1 memory is treated as stale and rebuilt.
- A valid empty bundle writes an empty body with current metadata for reuse.
- Keep symlink/escape and tracked-memory refusals, with new failure stage
  mapping to `bestpractices_bundle` / `project_memory_write` /
  `project_memory_root` / `bestpractices_refresh` as specified.

Materialize `.unicron/bestpractices/library.md` with every indexed piece
verbatim under its stable marker plus fingerprint metadata; reuse when valid
and rebuild atomically otherwise. Extend git exclusion and lifecycle internal
state checks with `/.unicron/bestpractices/`. A lookup write failure logs a
warning and does not block the prompt.

### Retire selection turns and `selection_model`

Remove `parse_document_selection` / `parse_piece_selection` usage and the
selection-turn gateway/model-switch flow from `runner.rs`. `build_task_prompt`
injects only the base + role overlay bodies and kept role piece ids under the
guardrail section, followed by the lookup-library path. Retain task model and
`#variant` handling exactly as-is.

`Config` keeps parsing legacy `selection_model` keys under `[defaults]` and
`[roles.<role>]` (serde `deny_unknown_fields` must not reject them) but ignores
them; `unicron config check` emits a warning naming the key and provenance, and
no effective selection model is reported. Remove selection-model switch paths
from runtime sessions.

### Compact compliance attestation and deterministic audit

Replace per-piece attestation in prompts with at most eight `unicron-practice:`
lines (`applied — <evidence>` or `waived — <reason>`), accepting only ids in
the step's kept set. Parse the final assistant message; record accepted
entries separately from warnings for unknown ids, duplicates, malformed lines,
and lines beyond the cap. Missing/empty report is a single missing flag, no
per-piece missing flags, and does not by itself fail an otherwise valid
verdict. Verifier QA adherence remains separate and mandatory.

Extend `crates/core/src/audit.rs` with defaulted bundle/attestation fields
(bundle manifest identity, memory paths/reused flags, kept pieces, omitted
pieces with `duplicate_subsumed`, total kept chars, compact attestations,
warnings, missing-report flag) while keeping legacy fields (`selection_model`,
budget/over-budget omissions, per-piece missing flags) deserializable. New
records omit selection/budget fields. Audit records still ride the ticket's
existing audit event trail, so no SQL schema migration is needed for them.

### Canonical environment preflight

Define `environment-preflight.json` under the linked change directory with
schema version, environment summary, probed executables (name, availability,
resolved path, version or bounded output, exact probe command, exit code), and
missing required executables. Introduce a core model/parser plus an
`openspec_fs` reader analogous to `read_verification_plan` / `read_test_results`.

The planner step ask requires writing the preflight from read-only probes in
the execution environment (no package installation or project mutation) and
citing it in verification-plan capability evidence. The runner reads the
preflight and includes a bounded summary in gatekeeper and implementation role
prompts; gatekeeper prompts consume it and run only targeted read-only probes
when the plan changed, preflight is missing/stale, or a command is not covered.

DoR consumes the preflight as a gate input: parse, non-empty summary/probes,
cover every executable named by planned suite commands, and plan capability
evidence citing the preflight. Every path deriving ready inputs attaches both
the parsed verification plan and preflight to the ticket. Persist preflight in
a nullable `environment_preflight` JSONB ticket column (migration `0011`).

### Executable-scoped, preflight-confirmed host installs

Keep `host_tool_missing` verdict parsing and the bridge marker
`UNICRON_HOST_TOOL_MISSING: <tool>` / exit 127. Tighten validation:
- `validate_tool_name` accepts a single executable basename using a strict
  identifier charset and rejects separators, paths, language names, target
  triples, version strings, and capability labels with a named error.
- `curated_packages` returns `Option`/error when the executable has no known
  mapping for the detected manager, instead of defaulting to the raw tool name
  as a package. Unsupported mappings produce manual-install guidance and no
  escalation/plan.
- Runner validation before escalation accepts a request only when the name is a
  valid executable basename and is recorded unavailable by the ticket's
  preflight or a targeted host probe. Already-available tools resolve as
  available without blocking/installing; ungrounded or non-executable requests
  fail validation with no `host_tool_installation` block or plan.
- On a validated missing-tool verdict the runner collects every executable the
  preflight identifies unavailable plus the verdict's executable, asks the host
  provisioner for each, omits tools already available or auto-installed, and
  records all unresolved tools as one summarized `host_tools` list on the
  `host_tool_installation` block. Items carry a typed install plan when a
  curated mapping exists or manual-install guidance otherwise; the block reason
  summarizes the list and requests permission to install the tools on the host.
  The approval endpoint installs every planned tool, redacts any sudo password,
  resumes only when no manual items remain, and otherwise keeps the ticket
  blocked with the remaining manual items or the failure reported.

### Honest browser and suite verification

Extend serde-backed models in `crates/core/src/ticket.rs` with defaults so
legacy rows decode:
- `VerificationPlan`: `browser_facing: Option<bool>` (missing refuses DoR),
  optional distinct `host_e2e: Option<PlannedSuite>`; `e2e` stays browser E2E.
- `TestResults`: optional `host_e2e: Option<SuiteResult>`; `e2e` is browser E2E.
- `SuiteResult`: browser engine and browser-runner evidence fields for executed
  browser E2E; executed pass still requires summary, repo evidence, output_ref.
- `Ticket`: human browser-verification decision field
  (`manual_smoke_passed` / `waived`, actor, timestamp, summary, evidence path
  or waiver reason) persisted as nullable `browser_verification` JSONB.

Gate rules in `gate.rs`: DoR enforces `browser_facing`, preflight coverage and
citation, required runnable suites, distinct host/browser E2E, optional browser
E2E acceptance only for non-browser tickets, and waiver permitting manual smoke
plan. DoD enforces separated host/browser suites, rejects host/fake-DOM
harnesses labelled browser E2E, rejects `inapplicable` browser E2E on
browser-facing tickets, and requires browser verification (executed browser E2E
or human decision) for `browser_facing: true`. Outstanding manual smoke
documentation never satisfies the gate; agents can never record the human
decision.

Add a human-only server action/endpoint (wired through `serve.rs`, `api.rs`,
and ticket state) that records `manual_smoke_passed` or `waived` with actor
identity, timestamp, non-empty summary, and repo-relative evidence path or
waiver reason, writing the audit event and exposing it in the detail DTO and
drill-down.

### Role ownership, prompt economy, and stable prefix

Planner step ask requires atomically broken-down `tasks.md` tasks annotated
with exactly one owning role and no duplicated file/surface assignment. Role
asks and seeded agent definitions state boundaries: implementer owns
core/backend/domain logic, integration glue, and unit/integration/host tests;
frontend engineer owns browser UI, accessibility, component/browser E2E tests,
and UI evidence; technical writer owns README/API/runbooks/`manual-smoke.md`
and doc config. Minimal recorded stubs are allowed for core tests; roles skip
via needfulness when another owner already completed the surface.

`build_task_prompt` ordering keeps role-invariant verdict protocol and
operating rules as the stable prefix before dynamic guardrails, preflight
summary, ticket context, and step asks. Operating rules direct batched
tool/build/test calls, bounded output, no dumping large multi-file output, no
re-reading guardrails already in the prompt, bounded lookup-library reads only
on demand, and repository evidence paths. Retry prompts include latest failure
summary and reuse valid memory/preflight without selection turns or broad
re-discovery.

### Evidence-binding proof label

Add a fixed proof kind (`evidence_binding`) to `IntentProofResult` with a
serde default that maps legacy results to the same value. Update verifier
prompt wording and Lean claim guidance to bind manifest metadata, artifact
digests, and recorded suite records only, never behavioral correctness. Update
API/DTO, drill-down proof section, README/spec language, and docs to label the
proof as evidence binding.

### Persistence and migration `0011`

`crates/core/migrations/0011_ticket_inputs.sql` adds nullable JSONB columns
`environment_preflight` and `browser_verification` to `tickets` so legacy rows
decode as `None`. Regenerate the committed sqlx offline cache. Existing JSONB
columns (`verification_plan`, `test_results`, `intent_proof`) absorb new fields
with serde defaults and no backfill. Audit records continue in the ticket event
trail; human browser decisions also record an audit event through the existing
event/actor path.

### Drill-down and runtime utilities

Update DTOs and `app/board.rs` to render verification plan (including
`browser_facing`, distinct host/browser E2E), preflight summary and blockers,
suite statuses/residual risk, human browser decision/outstanding manual smoke,
evidence-binding proof label, and compact bestpractices audit records (models,
fingerprint/manifest, memory paths and reused/rebuilt state, kept pieces,
applied/waived attestations, warnings, omitted duplicates, total chars, QA
adherence, single missing-report flag). Legacy records render safely without
budget lines or per-piece missing flags; live updates refresh the section.

Add `tee` and `diff` to the Dockerfile runtime utility copy list and update the
image-content test and README; keep `tee`/`diff` in the
`Application project toolchains stay outside the Unicron image` spec.

## Risks / Trade-offs

- [Sidecar has not yet published `bundles.json`] → Loader and tests use
  fixture manifests; the factory treats a missing manifest as a fail-closed
  `bestpractices_bundle` error until the sidecar publishes. Coordinate the
  manifest contract before enabling in production.
- [Bundle caps may omit guidance a role previously selected] → Caps are
  bounded intentionally and can be adjusted in the manifest; the lookup library
  keeps all pieces available for bounded on-demand reading without bloating
  prompts.
- [Role ownership prompts can conflict with small repos where one role owns
  multiple surfaces] → Roles may use recorded minimal boundary stubs or the
  needfulness skip path; ownership metadata is guidance plus gate checks, not a
  hard file lock.
- [Existing projects have legacy memory/audit/ticket JSON] → Schema 1 memory is
  rebuilt deterministically; legacy audit and JSONB rows decode with serde
  defaults; new fields are additive JSONB columns.
- [Browser manual sign-off depends on human action] → Browser-facing tickets
  can block awaiting a human decision; the API explicitly rejects agent-written
  sign-off/waiver and surfaces outstanding manual smoke.
- [Environment preflight can go stale between planner and verifier] → DoR
  requires coverage/citation, gatekeeper validates it, and targeted read-only
  probes refresh evidence; a discrepancy fails the verdict or updates the
  artifact rather than guessing.
- [Host package mapping coverage] → Unknown mappings are refused with manual
  guidance instead of guessing; passwordless/approval-gated installs retain
  existing bridge behavior for known mappings.

## Testing / Verification Strategy

- `crates/config`: bundle manifest parse/validation, caps, dedupe/ancestor
  resolution, fingerprint manifest sensitivity, schema 2 base/role
  read/write/reuse/stale rebuild, atomic write and git exclusion, lookup
  library reuse and failure tolerance, legacy selection_model parsing.
- `crates/core`: verification plan/preflight parsing and gate tests, host vs
  browser E2E status/evidence rules, browser human decision gate, intent-proof
  evidence-binding kind/default, audit serde legacy compatibility, migration
  compile/offline cache check.
- `crates/orchestrator`: needfulness-then-memory flow without selection turns or
  model switches, compact attestation parsing/warnings, prompt prefix/ownership/
  preflight/retry wording, host-tool-missing validation, stub gateway updated.
- `crates/server`: host tool validation/package mapping/preflight-confirmed
  requests, preflight attachment on ready-input paths, human browser decision
  endpoint/DTO/audit, board drill-down rendering for browser/preflight/audit/
  proof label, API/e2e tests.
- `Dockerfile`/docs: image-content test asserts `tee` and `diff` on PATH;
  README/config context updated.
- Run `openspec validate --strict` for the change and affected specs, `cargo
  test`, `cargo clippy`, and image/smoke checks per repo workflow.

## Migration Plan

1. Land sidecar `bundles.json` contract (external dependency) and Unicron
   loader/memory schema 2 changes together; schema 1 memory rebuilds on first
   run.
2. Add migration `0011` and update `crates/core/.sqlx` offline cache.
3. Deploy with existing tickets: JSONB defaults decode legacy rows; audit and
   intent-proof legacy records render safely; `selection_model` config remains
   parseable with warnings.
4. Rollback is additive: reverting the binary leaves extra nullable columns
   unused; no destructive schema/data migration is required.
