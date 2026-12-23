# Design

## Context

See `proposal.md` for the motivating pong-run findings. Current code facts:

- `check_definition_of_ready` (`crates/core/src/gate.rs`) checks only proposal
  link, human approval, atomicity, and current-state doc; `apply_change_artifacts`
  (`crates/core/src/openspec_fs.rs`) derives atomicity and current-state doc
  from `tasks.md`/`checklist.md` and `design.md`.
- `SuiteResult { passed, summary, output_ref }` (`crates/core/src/ticket.rs`)
  lets any `passed: true` summary satisfy DoD; the verifier prompt explicitly
  steers docs-only/inapplicable suites to `passed: true`; `output_ref` is not
  validated; `intent_proof` evidence encodes only the `passed` bool.
- `Ticket` persistence stores structured gate inputs as nullable JSONB columns
  (`crates/core/src/pg/ticket_repo.rs`, migrations 0001–0006, committed
  `.sqlx` offline cache).
- Runtime has no post-Done project lifecycle: only transcript finalization on
  `done`/`blocked`; project bootstrap only does `git init` and `openspec init`;
  no git commit, archive, guidance refresh, or artifact cleanup exists.
- Durable transcript snapshots (`crates/server/src/state/mapping.rs::store_entry`)
  reduce assistant `ToolPart`/`ShellMessage` data to `[tool <name> — <status>]`
  placeholder lines, drop args/output/exit, and the fallback serves flat text;
  the SSE mirror ignores typed tool events; snapshot is authoritative.
- Runner selection runs two tool-free LLM turns per role step with no reuse
  cache; each step re-renders catalogs; prompts place dynamic content before
  static rules and repeat long verifier boilerplate.

## Goals / Non-Goals

**Goals**

- Refuse `ready` until verification commands and capability are planned and
  confirmed runnable in the actual environment.
- Make suite/test/lifecycle evidence honest, explicit, repo-relative, and
  enforced by gates; close docs-only placeholder and unverified-GUI loopholes.
- Make `done` mean the project repo is clean and coherent: archived OpenSpec
  change, synced specs, refreshed guidance block, no stray core dumps, committed.
- Reduce repeated selection turns/prompt boilerplate/tool churn without
  dropping any verification requirement.
- Persist per-tool observability (name, args, status, exit, truncated/redacted
  output, `output_ref`, error) and explicit ticket context in saved transcripts,
  readable in the closed-session fallback and UI.

**Non-Goals**

- Recommendation #1: provisioning project toolchains/browsers in the factory
  image or changing bootstrap to install project SDKs. Missing capability must
  fail visibly via the DoR verification plan instead.
- Adding a general secrets vault, blob store, or external log service.
- Replacing the OpenSpec CLI or implementing delta-spec merging in Rust.
- Requiring every project to have a remote or automatically opening project
  PRs; lifecycle commits locally and records branch/commit metadata.
- Turning bestpractices attestation flags into verdict semantics.

## Decisions

### D1 — Verification plan artifact and DoR gate criterion

Add `VerificationPlan { unit, integration, e2e, environment }` and
`PlannedSuite { command, runnable, evidence, test_paths }` to core ticket types,
persisted via new nullable JSONB column `tickets.verification_plan` (migration
0007, serde-defaulted `Ticket.verification_plan`). The change directory carries
`verification-plan.json`, read by `openspec_fs::read_verification_plan` (invalid
change id refusal, malformed JSON = None) and attached into ticket gate inputs
by both `apply_change_artifacts` and the server's `derive_ready_inputs`.

DoR adds a criterion: the plan exists, names non-empty commands and at least
one repo-relative planned test path per required suite (unit+integration, plus
e2e when dashboard-facing), marks each required suite `runnable: true`, and
records non-empty capability `evidence`; plan `environment` is non-empty.
`runnable: false` is an explicit honest refusal naming the suite and reason, not
a pass. Prompt wording (planner idea ask, gatekeeper proposed ask, implementer
ready ask, planner pin block) creates/confirms/corrects the plan; a gatekeeper
who cannot establish runnability either supplies a runnable alternative or ends
with `failed` naming the blocker (counting toward escalation).

### D2 — Honest suite statuses, evidence, residual risk

Extend `SuiteResult` with `#[serde(default)] status: SuiteStatus`
(`Executed`, `Inapplicable`, `NotRun`, `Manual`, `Unspecified`), `evidence:
Vec<String>` (repo-relative paths of test files/logs), and `residual_risk:
Option<String>`; `TestResults` gains `residual_risk: Option<String>`. Path
safety helper `is_repo_relative_path` rejects absolute paths, `..`, URL-like
refs, and `tmp/` prefixes; it governs plan `test_paths`, suite `evidence`, and
`output_ref` wherever the gate reads them.

DoD validation per required suite:

- `Executed`: `passed == true`, non-empty summary, non-empty repo-relative
  evidence list, repo-relative non-empty `output_ref`;
- `Inapplicable`: non-empty justification summary, allowed only for non-e2e
  required suites, and only when `test_results.residual_risk` is non-empty;
  dashboard-facing e2e refuses `Inapplicable` outright;
- `NotRun`/`Manual`/`Unspecified`: refuse (manual/not-run need human
  escalation; they cannot satisfy automated DoD).

`SuiteResult::satisfies_required()` returns true only for `Executed && passed`
or a justified `Inapplicable`; intent-proof evidence generation uses this
instead of the raw bool so a `not_run` suite cannot satisfy a claim's
`required_suites`. Verifier prompt replaces the docs-only `passed: true`
instruction with explicit status/evidence/output_ref/residual-risk wording and
instructs repeatable tests and evidence into repository paths under
`openspec/changes/<id>/evidence/`, never `/tmp`; an applicable suite that
cannot run yields `not_run` plus a `failed` verdict. Implementer prompt requires
repeatable smoke/E2E tests in the planned repo paths. `read_test_results` stays
fail-closed (malformed → None) and gate reports exact unmet criteria.

### D3 — Post-Done project lifecycle as a gate input with a runner port

Add `LifecycleReport` to core ticket types and nullable JSONB column
`tickets.lifecycle` (migration 0007): fields `change_id`, `completed`,
`archived`, `archive_path`, `specs_synced`, `committed`, `commit_sha`, `branch`,
`cleaned`, `guidance_updated`, `error`, `at`. DoD adds a final criterion: the
ticket's lifecycle report exists and `completed == true` (naming the error when
failed).

Add orchestrator trait `ProjectLifecycle` (boxed future like `TranscriptFinalizer`)
and `RunnerOptions.lifecycle: Option<Arc<dyn ProjectLifecycle>>`; method
`finalize_done(ticket, project_root) -> Result<LifecycleReport, String>`.
In `apply_step_outcome` for a completed verifying verifier step, when all DoD
inputs except lifecycle pass (new gate helper
`check_definition_of_done_without_lifecycle`), the runner invokes lifecycle and
records either the report or a failed report (`completed=false`, error) on the
ticket before the advance attempt. If lifecycle fails, DoD refuses, the
existing verifier-ok/DoD-refused path records a failed step and escalates.

Server implements `SystemProjectLifecycle` (`crates/server/src/lifecycle.rs`,
injectable binaries/timeouts like bootstrap) with idempotent steps:

1. Cleanup: recursively remove only verified ELF core-dump files (`core`,
   `core.*`, ELF type `ET_CORE`) under the project root, skipping `.git`,
   `node_modules`, `target`; never delete `openspec/` proof/evidence.
2. Archive/sync: run `openspec archive <change-id> --yes --json` in the project
   root with timeout; verify an archived change directory matching
   `openspec/changes/archive/*<change-id>*` and collect spec directory names
   from `openspec/specs/`. On CLI error/timeout fail the report (done refused).
3. Guidance refresh: update a managed block in project `AGENTS.md`
   (`<!-- unicron:lifecycle:start -->` … `end`) adding `- <change-id>:
   <title>` (preserving existing entries, creating file/block if missing) so
   project guidance stays current without overwriting human content.
4. Commit: `git add -A` and, when changes are staged, commit with explicit
   `-c user.name=Unicron -c user.email=unicron@localhost` identity, message
   `unicron: complete <change-id>`; capture branch and commit sha. Missing git
   repo fails the report; nothing-to-commit is a successful no-op.

Real wiring constructs this in `crates/server/src/real.rs`. Tests inject fakes
into runner/server; lifecycle module tests exercise tempdirs with fake shell
scripts/real git.

### D4 — Prompt hardening and retry context

Update `step_ask` and task prompts: verification plan creation/confirmation;
repeatable in-repo tests/evidence; honest suite statuses; lifecycle is handled
by Unicron, not agents. Failure history is injected for retried roles beyond
the verifier (generic "previous attempt failed" section when the latest
`failure_history` exists for non-verifier roles/statuses; verifier keeps the
existing wording). The planner/gatekeeper wording makes missing environment
capability an explicit blocked/failed outcome rather than a silent pass.

### D5 — Prompt/cache/tool-churn reduction without reducing coverage

Add bestpractices selection cache on `RoleRunner` (interior `Mutex<HashMap>`)
keyed by ticket id, role, status, change id, a fingerprint of ticket context
(title/intake/proposal/supplemental/current-state), and piece budget; library
and budget fixed per runner. Successful selections store selected document ids
and requested piece ids; a cache hit skips both tool-free selection turns and
selection model switches, resolves pieces again against the immutable library,
fills the same audit fields, sets `selection_ran=false` and
`selection_skipped_reason="selection reused from a previous step"` plus new
`selection_reused: true` audit flag (serde defaulted, DTO mapped), and builds
the task prompt with full ticket context (`reuse_selection_context=false`).
Cache invalidation is implicit through the context/status key.

`SidecarLibrary` precomputes its document catalog at construction so
`document_catalog()` returns the cached text; selection prompts/catalogs remain
otherwise unchanged. Reorder task prompt so role-invariant verdict protocol and
operating rules form a stable leading prefix before dynamic bestpractices
pieces/ticket context/step ask/role-specific blocks; extract shared static
blocks into helpers; compress verifier artifact and rules wording while keeping
every required path, schema, Lean restriction, verdict, and QA instruction.
Add an operating rule to batch related shell/build/test actions into fewer tool
calls and never use `/tmp` for harnesses/evidence. No role denies are loosened
and selection turns remain tool-free; suite coverage requirements unchanged.

### D6 — Transcript tool observability and ticket context

Add optional `tools: Vec<TranscriptToolCall>` on `TranscriptEntry` (serde
default/skip-empty) plus `TranscriptToolCall { id, name, status, input,
output, output_truncated, output_ref, exit, error }`. Core provides
`redact_sensitive` (bearer/authorization headers, `KEY|TOKEN|SECRET|PASSWORD`
assignments, common token prefixes like `sk-`, `ghp_`, `github_pat_`, AWS
`AKIA`, URL userinfo) and `sanitize_tool_text(text, limit)` returning redacted,
middle-truncated text plus `truncated` flag. Limits: input 4000 chars, output
8000, error 4000.

Server `store_entry` maps assistant `ToolPart` state to a tool call (args from
input pretty JSON, status label, output from content text, error from
`StructuredError`, exit from metadata keys if present, `output_ref =
opencode://message/<message_id>/tool/<tool_id>`), and `ShellMessage` to a
shell tool call (name `shell`, input command, status from `ShellStatus`, exit
from `shell.exit`, output from `shell.output.output`, truncated flag honoring
both our cap and OpenCode's `truncated`, ref
`opencode://message/<message_id>/shell/<shell_id>`). Assistant/shell
plain-text `content` remains compatible placeholder/bounded text. Gateway
message mapping (`crates/orchestrator/src/gateway.rs`) uses the same helper to
populate tool calls for its transcript reads. `TranscriptPart::Tool` gains
optional `exit`, `truncated`, `output_ref`; `stored_transcript_message`
reconstructs structured tool parts from `entry.tools`; board `part_view`
renders exit/truncation/reference details. Live transcript paths keep working;
fallback now carries structured, redacted, bounded tool detail.

Ticket context: in `snapshot_session_transcript_locked`, resolve the session's
ticket via registry/session record; when the ticket has meaningful context
(intake, linked proposal, or current-state doc), prepend/ensure one
`TranscriptEntry { speaker: "context", content: bounded ticket summary ... }`
(title, status, change id, intake, proposal/current-state excerpts, bounded
~4000 chars) sorted at the earliest timestamp/opened-at. Snapshot tests update
for tickets carrying context; raw test tickets without context keep existing
entry lists. Fallback drops blank rows as before and renders tools when
content is empty but tools exist.

### D7 — Persistence, DTOs, and UI

Migration `0007_ticket_verification_lifecycle.sql` adds nullable JSONB columns
`tickets.verification_plan` and `tickets.lifecycle`; `PgTicketRepository`
binds/loads them, `Ticket::reassemble` accepts them, `.sqlx` offline cache is
regenerated from the local Postgres. `TicketDetail` DTO adds
`verification_plan`, `lifecycle`, suite `status`/`evidence`/`residual_risk`,
`test_results.residual_risk`, and audit `selection_reused`; board renders a
compact verification plan/lifecycle section and richer suite rows.

## Risks / Trade-offs

- Strict DoR/DoD may block tickets until plans/evidence are complete; this is
  intentional honesty and refusal criteria name exactly what is missing, with
  retries/escalation paths preserved.
- Lifecycle running `openspec archive` depends on the CLI's validation; a
  project with broken deltas will be refused at Done instead of silently
  leaving changes unarchived. Tests inject binaries and use generous timeouts.
- Selection cache key includes ticket context/status/role/budget, so content
  changes invalidate; within one runner lifetime memory is bounded by steps run.
- Redaction heuristics are conservative and covered by unit tests; full-fidelity
  output remains available from OpenCode via `output_ref` while retained.
- Existing test-results JSON without status/evidence fails closed; prompts
  direct agents to the new shape and existing fixtures/stub are updated.
