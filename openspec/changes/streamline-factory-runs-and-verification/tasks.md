# Tasks

## 1. Sidecar bundle manifest and library fingerprint

- [x] 1.1 Add a `crates/config` bundle module that parses strict JSON `bundles.json` with schema version 1, `universal` array, and `roles` map of role slugs to piece-id arrays.
- [x] 1.2 Validate manifest entries against `SidecarLibrary`: reject empty/non-string ids, unknown piece ids, malformed JSON, unsupported schema, non-array entries, missing manifest, and invalid role entries with named errors.
- [x] 1.3 Deduplicate repeated ids preserving first occurrence in every bundle.
- [x] 1.4 Apply ancestor subsumption within resolved bundles so selecting an ancestor piece subsumes its descendants and preserves manifest order.
- [x] 1.5 Include manifest bytes and resolved bundle structure in the deterministic `SidecarLibrary` fingerprint so manifest-only changes alter it.
- [x] 1.6 Enforce bundle caps before any memory write: universal ≤ 20 pieces and ≤ 8,000 chars; role ≤ 25 pieces and ≤ 10,000 chars; combined ≤ 40 pieces and ≤ 18,000 chars; fail closed without truncation.
- [x] 1.7 Extend `SidecarSourceProvider` to load and validate `bundles.json` for local and remote sidecar sources alongside the library.
- [x] 1.8 Add config unit tests for valid manifest loading, unknown ids, malformed/missing manifest, unsupported schema, duplicate/ancestor resolution, caps, and fingerprint invalidation.

## 2. Project memory schema 2 and lookup library

- [x] 2.1 Change project memory schema to version 2 with metadata scope (`base` or `role`), role slug for role overlays, fingerprint, pieces, body SHA-256, and `base_body_sha256` on role overlays.
- [x] 2.2 Render the shared base file at `.unicron/memory/base.md` from resolved universal pieces in manifest order.
- [x] 2.3 Render role overlays at `.unicron/memory/<role>.md` from non-base role pieces in manifest order, with stable piece markers and verbatim bodies.
- [x] 2.4 Implement schema 2 reuse rules: matching scope/role/fingerprint/metadata/markers/body digest and base-body digest; treat schema 1, stale, missing, mismatched, or corrupt files as stale.
- [x] 2.5 Implement deterministic build and atomic same-directory temp-file-then-rename writes after git exclusion; share valid base across roles and rebuild only stale role overlays.
- [x] 2.6 Handle valid empty universal or role bundles by writing an empty-body metadata file for reuse.
- [x] 2.7 Preserve symlink/escape and tracked-memory refusals and map write/root failures to the named failure stages.
- [x] 2.8 Materialize `.unicron/bestpractices/library.md` with all indexed pieces verbatim, stable markers, metadata header, and current fingerprint; reuse when valid, rebuild atomically otherwise.
- [x] 2.9 Extend `.git/info/exclude` handling with `/.unicron/bestpractices/` idempotently; make lifecycle commits exclude it and refuse tracked lookup files; make post-verification snapshots/cleanup skip `.unicron` internals.
- [x] 2.10 Log a warning and continue delivering the task prompt when lookup library materialization fails.
- [x] 2.11 Update/add `crates/config` memory tests for schema 2 reuse/rebuild, base sharing, empty bundles, atomic write failure, git exclusion, and lookup reuse/write failure.

## 3. Deterministic runner memory flow

- [x] 3.1 Remove document-selection and piece-selection prompt/parse paths and selection markers from the runner memory flow.
- [x] 3.2 Remove selection-model switching; run the entire role step on the configured task model.
- [x] 3.3 Resolve the library, validate bundles, and reuse/build base + role memory after the needfulness `needed` decision without any LLM selection turn.
- [x] 3.4 Skip memory application with a recorded skip reason when no library is configured or the library is empty, keeping the needfulness-first path.
- [x] 3.5 Inject base + role overlay bodies and role kept piece ids under the guardrail section in the task prompt, plus the lookup library path for optional bounded reading.
- [x] 3.6 Fail the step with `bestpractices_bundle`, `project_memory_write`, `project_memory_root`, or `bestpractices_refresh` as appropriate, delivering no task prompt and preserving valid memory.
- [x] 3.7 Ensure sidecar root `AGENTS.md` and fixed sidecar baseline text are never injected.
- [x] 3.8 Update orchestrator tests and stub gateway fixtures to cover deterministic build/reuse, no selection turns/model switches, empty library, invalid/oversized bundle, write failure, and rootless failure.

## 4. Compact bestpractices attestation and audit

- [x] 4.1 Replace per-piece attestation prompt requirements with at most eight `unicron-practice:` lines using `applied — <evidence>` or `waived — <reason>` naming kept piece ids.
- [x] 4.2 Parse compact attestation lines from the final assistant message, accepting only ids present in the step's kept set.
- [x] 4.3 Record unknown ids, duplicate ids, malformed lines, and lines beyond the cap as audit warnings without accepting them as attestations and without changing a valid verdict.
- [x] 4.4 Flag a missing/empty compact report once without per-piece missing flags and without failing an otherwise valid verdict.
- [x] 4.5 Keep verifier QA adherence parsing and recorded result separate and mandatory for verifier steps.
- [x] 4.6 Extend `BestPracticesAudit` in `crates/core/src/audit.rs` with defaulted bundle manifest identity, base/role memory paths and reused/built flags, kept pieces, omitted pieces (`duplicate_subsumed`), total kept chars, accepted compact attestations, compact warnings, and missing-report flag.
- [x] 4.7 Keep legacy audit fields (`selection_model`, budget, over-budget omissions, per-piece missing flags) deserializable and ensure new records omit selection/budget fields.
- [x] 4.8 Add orchestrator/core tests for compact attestations, unknown/duplicate/malformed/over-limit warnings, missing report, no kept pieces, and legacy audit decoding.

## 5. Configuration selection-model retirement

- [x] 5.1 Keep legacy `selection_model` keys under `[defaults]` and `[roles.<role>]` parseable but ignored in `crates/config` config parsing.
- [x] 5.2 Make `unicron config check` warn for each ignored `selection_model` key naming the key and provenance, and report no effective selection model.
- [x] 5.3 Update config tests/fixtures covering legacy key acceptance, warning text/provenance, no effective selection model, task model assignment, variants, validation, and fallback.

## 6. Canonical environment preflight

- [x] 6.1 Define the `environment-preflight.json` model and parser in `crates/core`: schema, non-empty environment summary, probed executable entries (name, availability, path, version/bounded output, probe command, exit code), and missing required executables.
- [x] 6.2 Add an `openspec_fs` preflight reader analogous to `read_verification_plan`/`read_test_results` that resolves and rebases change artifacts.
- [x] 6.3 Update planner step asks to require writing `environment-preflight.json` via read-only probes in the execution environment with no package installs or project mutation, and to cite it in verification-plan capability evidence.
- [x] 6.4 Update gatekeeper and implementation role prompts to include a bounded canonical preflight summary and direct roles to consume it instead of broad re-discovery.
- [x] 6.5 Allow gatekeeper targeted read-only revalidation only when the plan changed, preflight is missing/stale, or a recorded probe does not match a planned command, recording refreshed evidence.
- [x] 6.6 Implement DoR preflight gate input validation: parse, non-empty summary/probes, coverage of every planned suite executable, and capability evidence citing the preflight.
- [x] 6.7 Update every ready-input derivation path to attach the parsed preflight alongside the verification plan to the ticket.
- [x] 6.8 Add tests for valid preflight, missing/malformed preflight, missing planned executable, plan blocker agreement, and prompt summary consumption.

## 7. Executable-scoped host install requests

- [x] 7.1 Tighten tool name validation to a single safe executable basename with a strict identifier charset, rejecting path separators, paths, language names, target triples, version strings, and capability labels with named errors.
- [x] 7.2 Change curated package mapping to return an explicit "no known mapping" result instead of defaulting to the raw tool name; refuse unsupported executables with manual-install guidance and no install plan/escalation.
- [x] 7.3 Validate role `host-tool-missing` requests in the runner against executable-name rules and preflight/probe evidence: require the preflight to record the executable unavailable or a targeted host probe to confirm absence.
- [x] 7.4 Resolve already-available executables as available without blocking, install escalation, or package commands.
- [x] 7.5 Reject non-executable capability names, target triples (for example `wasm32-unknown-unknown`), versions, and ungrounded requests with failed validation and no `host_tool_installation` block or plan.
- [x] 7.6 Preserve `UNICRON_HOST_TOOL_MISSING: <tool>` marker and exit 127 behavior for preflight-confirmed missing known-mapping tools.
- [x] 7.7 Add server/orchestrator tests for package mapping refusal, tool-name validation, preflight-confirmed missing, already-available, target-triple rejection, and groundless rejection.
- [x] 7.8 Aggregate every preflight-identified missing executable and the `host-tool-missing` verdict executable into one summarized `host_tools` approval list, omitting host-available or auto-installed tools.
- [x] 7.9 Represent identified missing executables with no curated package mapping as manual-guidance items without fabricated install plans, and skip non-executable capability names.
- [x] 7.10 Render and approve the summarized missing-tool list: install every planned tool, redact sudo credentials, resume only on full success with no manual items, and keep the ticket blocked with failures or remaining manual items reported.
- [x] 7.11 Add core/orchestrator/server tests for multi-tool aggregation, manual guidance, batch approval, list rendering, and legacy single-request compatibility.

## 8. Honest verification models and gates

- [x] 8.1 Extend `VerificationPlan` with optional `browser_facing` (required for DoR) and distinct optional `host_e2e` suite; keep `e2e` as browser E2E and preserve legacy decoding.
- [x] 8.2 Extend `TestResults` with optional `host_e2e` suite and `SuiteResult` browser engine/browser-runner evidence fields with serde defaults for legacy rows.
- [x] 8.3 Update DoR to enforce `browser_facing`, required runnable unit/integration, browser E2E when browser-facing, distinct host/browser E2E, optional browser E2E acceptance only for non-browser tickets, waiver manual-smoke plan acceptance, and repo-relative paths for all listed suites.
- [x] 8.4 Update DoD to distinguish executed pass/fail from inapplicable/not-run/manual; require repo evidence/output_ref for executed passes; reject host/fake-DOM harnesses labelled browser E2E; reject inapplicable browser E2E on browser-facing tickets.
- [x] 8.5 Require browser verification for `browser_facing: true` at DoD: executed passing browser E2E with browser-runner evidence, or recorded human manual-smoke sign-off/waiver; outstanding manual smoke and absent decisions refuse Done.
- [x] 8.6 Ensure non-browser tickets skip browser verification requirements.
- [x] 8.7 Update `crates/core/src/gate.rs` tests for all new DoR/DoD scenarios and legacy JSON decoding.

## 9. Human browser-verification action and persistence

- [x] 9.1 Add `BrowserVerification` model (status `manual_smoke_passed` or `waived`, actor, timestamp, non-empty summary, repo-relative evidence path or waiver reason) and ticket field/JSONB wiring.
- [x] 9.2 Add a human-only server action/endpoint to record browser verification, wired through `serve.rs`, `api.rs`, and ticket state, writing an audit event with human actor identity and surfacing it in details.
- [x] 9.3 Reject agent-authored browser sign-off/waiver from test results or final verdicts; never treat agent text as the human decision.
- [x] 9.4 Add migration `crates/core/migrations/0011_ticket_inputs.sql` adding nullable JSONB `environment_preflight` and `browser_verification` columns, and update `.sqlx` offline cache/queries.
- [x] 9.5 Add server/core tests for human action recording, agent refusal, waiver/sign-off DoD satisfaction, outstanding manual smoke blocking Done, and legacy rows decoding with `None`.

## 10. Role ownership, prompt economy, and proof labeling

- [x] 10.1 Update planner asks so `tasks.md` tasks carry an explicit single-owner annotation and no file/surface is assigned to two roles.
- [x] 10.2 State non-overlapping ownership boundaries in role asks and seeded agent definitions for implementer, frontend engineer, and technical writer, including recorded minimal stubs and skip-path behavior.
- [x] 10.3 Reorder task prompt construction so verdict protocol and operating rules form the stable prefix before guardrails, preflight summary, ticket context, and step asks.
- [x] 10.4 Update operating rules for tool batching, bounded output, no large multi-file dumps, no re-reading prompt guardrails, bounded lookup-library reads only on demand, and repository-only evidence/harness paths.
- [x] 10.5 Update retry prompts to include latest failure summary and reuse compact memory/preflight without selection turns or broad re-discovery.
- [x] 10.6 Add evidence-binding proof kind (`evidence_binding`) to `IntentProofResult` with serde default mapping legacy results to the same kind.
- [x] 10.7 Update verifier prompt proof guidance to scope Lean claims to manifest metadata, artifact digests, and suite records only, never behavioral correctness.
- [x] 10.8 Add orchestrator/core tests for ownership prompts, static prefix ordering, operating rules, retry context, and proof kind/default.

## 11. Dashboard drill-down, docs, and runtime utilities

- [x] 11.1 Extend ticket detail DTOs/mapping and `app/board.rs` to render verification plan (`browser_facing`, distinct host/browser E2E), preflight summary/blockers, suite statuses/residual risk, human browser decision/outstanding manual smoke, and evidence-binding proof label.
- [x] 11.2 Update bestpractices audit rendering to show models, fingerprint/manifest, base/role memory paths and reused/rebuilt flags, kept pieces with applied/waived attestations, warnings, omitted duplicates, total kept chars, QA adherence, and single missing-report flag; render legacy records safely without budget lines or per-piece missing flags.
- [x] 11.3 Ensure open drill-down refreshes audit and browser/preflight sections on live ticket updates.
- [x] 11.4 Add `tee` and `diff` to the Dockerfile runtime utility copy list and update Dockerfile image-content tests.
- [x] 11.5 Update `README.md` and `openspec/config.yaml` context/docs for deterministic bundles, memory schema 2, preflight, browser verification, role ownership, proof limits, and runtime utilities.
- [x] 11.6 Add server/UI tests for browser verification state, preflight summary, proof label, compact audit rendering, legacy records, and live refresh.
- [x] 11.7 Validate image contents include `tee` and `diff` and document/spec image expectations pass.

## 12. Final validation

- [x] 12.1 Run `openspec validate --strict` for `streamline-factory-runs-and-verification` and affected specs; fix any validation errors.
- [x] 12.2 Run `cargo fmt`, `cargo clippy`, and `cargo test` across affected crates; fix failures.
- [x] 12.3 Verify the sidecar `bundles.json` contract assumptions with the external bestpractices repository or fixture manifest and document any remaining dependency.
- [x] 12.4 Review diff for scope: no Pong source changes, no unrelated changes, migration and offline cache coherent.
