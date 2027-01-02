# Design — fix-factory-run-findings

## D1. Intent proof permits multi-claim outcomes

Remove only the `outcome_id` uniqueness check in
`validate_manifest` (`crates/core/src/intent_proof.rs`). Claim `id`,
`theorem`, and normalized safe claim id remain unique, and Lean generation
continues keying definitions/theorems by claim id. The spec and verifier prompt
state that several claims may prove different aspects of one outcome id.

## D2. Final-status precheck and lifecycle proof scope

The runner refreshes on-disk test-results/intent-proof inputs and checks
`check_definition_of_done_without_lifecycle` before opening a final-status
session. If prerequisites fail, it records the DoD gate refusal and feeds a
failed outcome to the escalation engine without spawning a privacy session.
Post-handoff refresh remains so a completed or legitimately skipped final step
still observes files written during the step.

Project lifecycle proof verification makes the ticket-linked change proof
mandatory; failures of unrelated active/archived proofs are recorded as
advisory in `LifecycleReport.proof_failures` without blocking the ticket.
Unchanged proof results are cached per change by a fingerprint of manifest,
proof module, claimed artifacts, and test results; cache entries invalidate
when any input changes.

## D3. Active-ticket window

Environment-only `UNICRON_ACTIVE_TICKETS` (default 3, accepted `1..=8`) sets a
per-project active window. Ordered project queries select the first `N`
unfinished tickets excluding `Blocked` and `Done`; admission, trigger publish,
wake, manual session open, and reconcile all use the same window. `Blocked`
no longer pauses later tickets. Work order remains fair ordering. Mutating role
steps retain the exclusive project write lock (safe Stage A); per-ticket Git
worktree isolation for parallel mutating sessions is a documented follow-up,
not claimed complete here.

## D4. Session reuse

A new nullable `sessions.last_step_at` marker (migration `0015`) identifies
in-flight work instead of `opened_at > ticket.updated_at`. Admission under the
binding lock selects the latest open session for `(ticket, role)` unless it is
closing or its model/directory changed; runner and store claim the step by
updating `last_step_at`. Transcript slices still resolve the latest matching
prompt; each step snapshots the session transcript. Remote-gone sessions open a
fresh session on fallback; terminal finalization closes reused sessions once.
Legacy rows default with null marker and fall back to `opened_at`.

## D5. Duplicate-work reductions

Sidecar providers cache parsed library/bundles by source path plus metadata/
content digest and re-check local source state or remote HEAD before reuse.
Lifecycle proof verification caches verified results per change by input
fingerprint; final-status prechecks avoid empty privacy sessions; role sessions
are reused across retries; and grouped PRD promotion avoids creating multiple
near-duplicate tickets. Checkpoint fast-path/batching and reconcile-backoff
changes remain follow-ups so existing durability/backoff contracts stay intact.

## D6. Changed-files and diff API/UI

`LifecycleReport.base_commit_sha` records pre-commit HEAD; checkpoint paths
propagate the initial baseline; legacy tickets fall back to first commit
matching the linked change id. A new SSR-only `changes` module runs bounded git
commands with a fixed argument vector, validates SHAs and diff-listed paths,
confines paths under the project root, excludes internal directories, and
returns file metadata/hunks with file/size/line limits. New ticket routes and
server functions return DTOs to the Leptos drill-down, which renders file
status/stats and a responsive two-column line diff. Hydrate builds keep git and
process code server-side.

## D7. Terminal default and persisted opt-out

`UNICRON_TERMINAL` unset/blank resolves to enabled; explicit false-like values
force off, true-like values force on, malformed values fail startup. Migration
`0016` adds `factory_state.terminal_opt_out` default false. Precedence:
explicit env value > persisted opt-out > default enabled. Settings/board DTOs
and UI expose effective state plus source; both the board control and
`/api/terminal` consult effective state. Existing origin/host allowlist,
loopback defaults, credential stripping, and non-loopback exposure warnings
remain; warnings explain default-on/exposure behavior.

## D8. Grouped PRD promotion and extraction versioning

Atomic idea partition and Lean evidence/proof remain unchanged. A deterministic
`group_atomic_ideas` layer ranks ideas by existing evaluated work order and
merges only strongly related same-phase/same-stage scope clusters, bounding
group size and preserving source order. Groups partition all ideas and union
`covers`; Rust `group_coverage_gaps` verifies the partition. Promotion selects
whole groups, creates one ticket per group with all member intents,
constraints, acceptance criteria, bounded source excerpt, stable id, and work
order, and records legacy `idea_id` plus `idea_ids`/`group_id`. Legacy promoted
ideas count as satisfied. Auto-promotion batches groups within the existing
32-idea cap.

New uploads use `extraction_version = 2` and reject glossary definitions,
RFC-2119/meta-language boilerplate, and reference-only rows before tangible
filtering; validation dispatches by stored version so existing manifests v1
remain re-extractable and verified. PRD DTO/UI surfaces groups and member
intents.

## Risks and mitigations

- Project write serialization still limits concurrent mutating sessions; specs
  and docs state Stage A semantics explicitly and worktree isolation remains a
  separate change.
- Session reuse grows context; reuse is per ticket+role only and closes on
  terminal status; model change or missing remote session opens fresh.
- Git diff commands can be expensive; limits/truncation/binary detection and
  no-store headers bound response cost.
- Terminal default-on on non-loopback deployments raises risk; existing
  same-origin/allowlist checks and loud warnings remain, and operators can force
  off via env or persisted UI opt-out.
- Grouping must not silently drop intents; partition validation and promotion
  tests assert every covered intent persists in constraints.
