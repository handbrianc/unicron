# Spec Delta

## MODIFIED Requirements

### Requirement: Status entry invokes the configured agent role

When a ticket enters a role status, the system SHALL trigger the agent role configured for that status with the ticket's proposal and documentation as context. Every non-terminal, non-blocked status SHALL configure and invoke a governing agent: `idea` invokes the planner, `proposed` the gatekeeper, `ready` and `implementing` the implementer, `verifying` the verifier, and each of the twelve specialist role statuses invokes its own role agent (`ux_researcher`, `product_designer`, `frontend_engineer`, `data_engineer`, `ai_ml_engineer`, `platform_engineer`, `security_engineer`, `technical_writer`, `devops_release_engineer`, `site_reliability_engineer`, `support_engineer`, `privacy_compliance_engineer`). `blocked` (human escalation) and `done` (terminal) SHALL invoke no autonomous agent. The trigger SHALL be published only when the status change is confirmed against persisted state: when the prior status cannot be read, the system SHALL NOT publish a trigger (the reconcile loop re-derives pending work instead), so a storage failure never re-invokes a role.

#### Scenario: Ready ticket triggers the implementer

- **WHEN** a ticket becomes ready
- **THEN** the implementing role is invoked with the ticket's proposal, supplemental docs, and current-state documentation

#### Scenario: Idea ticket triggers the planner with its details and context

- **WHEN** a ticket created from a raw idea enters the idea column
- **THEN** the planner role is invoked with the ticket's reserved OpenSpec change id and captured intake as context, drafting the proposal into the reserved change directory

#### Scenario: Specialist role status triggers its governing agent

- **WHEN** a ticket enters a specialist role status such as `security_engineer`
- **THEN** the role agent named for that status is invoked with the ticket's proposal and documentation as context

#### Scenario: Status without a configured role

- **WHEN** a ticket enters a status that has no agent role configured (such as `blocked` or `done`)
- **THEN** no agent is invoked; `blocked` waits for human escalation handling and `done` is terminal

#### Scenario: Unreadable prior status does not re-invoke

- **WHEN** a ticket is saved and its prior status cannot be read from storage
- **THEN** no work trigger is published for the save, and the reconcile loop re-derives the trigger if the ticket still needs work

### Requirement: The planner's draft links back and delegates

When the planner invoked for an idea completes and the proposal it drafted exists on disk for the ticket's linked change, the system SHALL link the proposal content to the ticket, advance it from `idea` to the next board status (`ux_researcher`), and delegate to that status's governing agent. While no draft exists on disk for the linked change, the proposal gate on leaving `idea` SHALL refuse the advance and the system SHALL NOT re-invoke the planner for the same status entry.

#### Scenario: Draft lands and the ticket advances

- **WHEN** the planner's step completes and a proposal exists on disk for the ticket's linked change
- **THEN** the proposal content links to the ticket, the ticket advances to `ux_researcher`, and the `ux_researcher` agent is invoked for downstream work

#### Scenario: No draft, no re-invocation

- **WHEN** the planner's step completes but no proposal exists on disk for the linked change
- **THEN** the proposal gate refuses the advance, the ticket waits in `idea` with the recorded gate refusal visible, and the planner is not re-invoked for that status entry

### Requirement: Verification results reach the Definition of Done gate

When the verifier completes its step, the runner SHALL attach the suite results the verifier recorded in the change directory (`openspec/changes/<change-id>/test-results.json`, in the ticket's `TestResults` shape) to the ticket before the advance attempt from `verifying` to the next board status. A missing or malformed results file SHALL attach nothing. On every completed or skipped step in the final non-terminal status (`privacy_compliance_engineer`), the runner SHALL refresh these inputs from disk before running the lifecycle finalizer and the Definition of Done gate, so repaired artifacts are picked up on retries and human resumes. The Definition of Done gate at the final transition into `done` SHALL evaluate the refreshed results attached to the ticket.

#### Scenario: Results file present and valid

- **WHEN** the verifier completes with `ok` and the linked change directory holds a valid `test-results.json`
- **THEN** the runner attaches the results before advancing `verifying` → `devops_release_engineer`, and the Definition of Done gate at the final transition into `done` evaluates the recorded passing suites

#### Scenario: Results file missing or malformed

- **WHEN** the verifier completes but the change directory holds no `test-results.json`, or one that does not parse
- **THEN** nothing is attached, and the Definition of Done gate refuses the final transition into `done` with its unmet criteria recorded on the ticket

#### Scenario: Final transition consumes refreshed verifier results

- **WHEN** a ticket reaches the final non-terminal status and attempts the transition into `done`
- **THEN** the Definition of Done gate evaluates the suite results attached by the verifier's earlier step, refreshed from disk when the final status step completed or skipped

#### Scenario: Final-status retry picks up repaired results

- **WHEN** a final-status step retries after a prior refusal and the linked change directory now holds a valid `test-results.json`
- **THEN** the runner refreshes the ticket's attached results before the final gate and the repaired results can satisfy the Definition of Done

### Requirement: Verifier intent proofs reach the Definition of Done gate

When the verifier completes its step for a ticket linked to an OpenSpec change and a project root is available, the runner SHALL verify the change's Lean intent proof against that project's actual artifacts and the recorded `test-results.json`, attach the resulting `IntentProofResult` to the ticket before the advance attempt from `verifying` to the next board status, and clear any stale proof result when the current verification fails or no project root/link exists. On every completed or skipped step in the final non-terminal status (`privacy_compliance_engineer`), the runner SHALL re-verify the intent proof against the ticket's project root before the lifecycle finalizer and the Definition of Done gate, replacing a stale failed result when the proof was repaired and clearing a stale result when no root/link exists or verification fails. The Definition of Done gate at the final transition into `done` SHALL evaluate the refreshed proof result. The verifier's step ask SHALL name the exact project-relative targets — `test-results.json`, `intent-proof.json`, and `proofs/IntentProofs.lean` under `openspec/changes/<change-id>/` — and state that a missing or misplaced file fails verification.

#### Scenario: Verifier prompt names the exact artifact paths

- **WHEN** the verifier task prompt is built for a ticket linked to change `<change-id>`
- **THEN** it names `openspec/changes/<change-id>/test-results.json`, `openspec/changes/<change-id>/intent-proof.json`, and `openspec/changes/<change-id>/proofs/IntentProofs.lean`, and says a missing or misplaced file fails verification

#### Scenario: Verifier completion verifies and attaches the proof

- **WHEN** the verifier completes with `ok` and the linked change holds a valid intent proof manifest, Lean proof module, and passing recorded suites
- **THEN** the runner runs Lean verification against the ticket's project, attaches the verified result before advancing to the next board status, and the ticket reaches `done` when the final transition's Definition of Done criteria are met

#### Scenario: Failed proof verification refuses and escalates

- **WHEN** the verifier completes with `ok` but the linked change's intent proof is missing, malformed, or fails Lean verification
- **THEN** the runner attaches the failed result (or clears a stale one), the Definition of Done gate at the final transition into `done` refuses the advance, the refusal is recorded as a failed final status step, and the failure counts toward the consecutive-failure threshold

#### Scenario: Proof verification follows the ticket's own project

- **WHEN** a stamped ticket runs its verifier step
- **THEN** the intent proof is verified against the ticket's stamped project directory, never another project or the boot-time fallback

#### Scenario: Non-verifier, non-final steps never produce proof gate inputs

- **WHEN** a non-verifier step outside the final non-terminal status completes or fails
- **THEN** the runner does not verify or attach an intent proof result for that step

#### Scenario: Final-status handoff refreshes a repaired proof

- **WHEN** a completed or skipped final-status step runs after the on-disk intent proof artifacts were repaired
- **THEN** the runner re-verifies the proof against the ticket's project root before the lifecycle and gate, replacing the stale failed result with the refreshed result

### Requirement: Project lifecycle finalizer runs before done

The runner SHALL expose a `ProjectLifecycle` port configured in `RunnerOptions`. For a completed or skipped step in the final non-terminal status (`privacy_compliance_engineer`) whose Definition of Done inputs other than lifecycle are satisfied, the runner SHALL call the finalizer against the ticket's project root before attempting the transition into `done`, record the returned `LifecycleReport` on the ticket, and record a failed lifecycle report when the port is missing, the project root is missing, or the finalizer errors. A failed lifecycle report SHALL cause the Definition of Done gate to refuse the advance and the refused-DoD path SHALL record the final status step as failed that feeds escalation.

The project lifecycle finalizer SHALL run these steps in order: clean verified ELF core dumps; archive the ticket's linked OpenSpec change under implementation and verify its synced specs; run every Lean intent proof in the project; update the project's CodeGraph index; update the project's `AGENTS.md` through an OpenCode `/init` call while preserving and refreshing the managed implemented-changes block; and commit the resulting repository state with the Unicron identity. Running every project Lean proof SHALL cover active changes and dated archived changes that carry intent-proof artifacts, SHALL run all discovered proofs before reporting failure, and SHALL fail the lifecycle with a reason naming each failed change when any proof fails. The CodeGraph update SHALL sync the existing index or initialize one when absent, and SHALL fail the lifecycle when the update cannot complete. The OpenCode `/init` call SHALL run against the ticket's project root and SHALL fail the lifecycle when the call cannot complete or leaves `AGENTS.md` missing. The lifecycle report SHALL record the change ids whose proofs verified and whether CodeGraph and guidance were updated.

#### Scenario: Successful lifecycle recorded before done

- **WHEN** the final status step completes or skips with all other DoD inputs satisfied and the lifecycle finalizer succeeds
- **THEN** the runner records the completed lifecycle report on the ticket before the gate evaluates done

#### Scenario: Lifecycle failure blocks done

- **WHEN** the lifecycle finalizer returns an error or a failed report
- **THEN** the ticket does not advance to done, the refusal names the lifecycle failure, and the final status step is recorded as failed for escalation

#### Scenario: Non-verifier steps never run lifecycle

- **WHEN** a planner, implementer, or gatekeeper step (or any step in a status other than the final non-terminal status) completes, fails, or skips
- **THEN** the runner does not invoke the project lifecycle finalizer

#### Scenario: All project Lean proofs run before done

- **WHEN** the lifecycle finalizer runs for a ticket and the project contains intent-proof artifacts for active and archived changes
- **THEN** every discovered change's Lean intent proof is verified against the ticket's project root and the report lists each verified change id

#### Scenario: Any project Lean proof failure refuses done

- **WHEN** one or more discovered project Lean proofs fail verification
- **THEN** all discovered proofs are still attempted, the lifecycle report fails naming each failed change and reason, and the ticket does not advance to done

#### Scenario: AGENTS.md is refreshed through OpenCode /init

- **WHEN** the lifecycle finalizer reaches the guidance step
- **THEN** it runs OpenCode `/init` against the ticket's project root, ensures the project `AGENTS.md` exists, and preserves and updates the managed lifecycle block entries

#### Scenario: CodeGraph index is updated before commit

- **WHEN** the lifecycle finalizer runs after archiving and proof verification
- **THEN** it updates the project's CodeGraph index and records the update state in the lifecycle report before committing repository state

#### Scenario: Guidance or CodeGraph update failure refuses done

- **WHEN** OpenCode `/init` fails or the CodeGraph index update fails
- **THEN** the lifecycle report fails with a reason naming the failed step and the ticket does not advance to done

## REMOVED Requirements

### Requirement: A refused Definition of Done after a verifier's ok fails the step

**Reason**: The Definition of Done gate now guards the final transition into `done` after the final status agent's step, not the verifier's completion in `verifying`; the refusal must fail that final status step instead.

**Migration**: Use the replacement requirement below; verifier verdict failures and failing suites still fail/escalate as before, while a refused Definition of Done fails the step that attempted the transition into `done`.

## ADDED Requirements

### Requirement: Status agents evaluate needfulness before performing role work

Before a status-governing agent performs its role deliverable for a ticket, it SHALL evaluate whether the ticket is needed for its role. Needed SHALL mean valuable outcomes will occur if the agent works through to conclusion of that role's goal before the ticket hands off to the next status on the board. Every status agent's task prompt SHALL state this definition, the role's goal, and the not-needed verdict protocol. When the agent determines there is no value or it is not worth proceeding, it SHALL NOT perform the role deliverable or modify files, and SHALL report `unicron-verdict: not-needed: <reason>` as its final line. The runner SHALL treat a not-needed verdict as the step's outcome: record the role, the not-needed decision, and the reason in the ticket's step audit/activity, count no failure toward escalation, and advance the ticket to the next board status. When the agent judges the ticket needed, it proceeds with its role goal and ends with the normal verdict protocol; the step's audit records the needed decision. A completed or failed verdict records the step as needed; only a not-needed verdict skips the role work.

#### Scenario: Task prompt carries the needfulness definition

- **WHEN** a task prompt is built for any status-governing agent
- **THEN** it defines needed as valuable outcomes occurring from working the role's goal to conclusion before handoff to the next status on the board and names the `unicron-verdict: not-needed: <reason>` protocol

#### Scenario: Not-needed outcome skips role work and advances

- **WHEN** a status agent ends its step with `unicron-verdict: not-needed: <reason>`
- **THEN** the runner records the skipped decision and reason, treats the step as a successful non-failure, and moves the ticket to the next status on the board without the role's deliverable work

#### Scenario: Needed outcome proceeds with the role goal

- **WHEN** a status agent judges the ticket needed and does the role work
- **THEN** the step proceeds under the normal verdict protocol and its audit records the needed decision

#### Scenario: Skip crossing a gate is refused

- **WHEN** a not-needed skip would cross a gate whose criteria are unmet (for example leaving `idea` with no proposal, or entering `done` without passing Definition of Done inputs)
- **THEN** the gate refuses the transition, the refusal is recorded on the ticket, and the ticket does not advance

#### Scenario: Needed decision is auditable

- **WHEN** a reviewer inspects a ticket's step audit or drill-down after a status agent completes or skips
- **THEN** the record shows whether the ticket was judged needed for that role and, for a skip, the stated reason

### Requirement: Completed and skipped steps advance to the next board status

On a completed or not-needed-skipped step, the runner SHALL attempt to advance the ticket to the next status in board lifecycle order, invoking the next status's governing agent via a fresh work trigger when the advance succeeds. Gates SHALL remain at their stage boundaries on the expanded chain: the Proposal gate on `idea` → `ux_researcher`, the Definition of Ready gate on `ready` → `implementing`, and the Definition of Done gate on `privacy_compliance_engineer` → `done`. `blocked` and `done` SHALL NOT advance automatically.

#### Scenario: Planner completion advances to the next lifecycle status

- **WHEN** a planner step completes at `idea` with a valid linked proposal
- **THEN** the ticket advances to `ux_researcher` and the `ux_researcher` agent is triggered, rather than advancing directly to `proposed`

#### Scenario: Specialist completion hands off to the next column

- **WHEN** a specialist status agent completes or skips its step (for example at `security_engineer`)
- **THEN** the ticket advances to the next column (`technical_writer`) and that status's governing agent is triggered

#### Scenario: Stage gates keep their boundaries

- **WHEN** a ticket attempts `idea` → `ux_researcher`, `ready` → `implementing`, or `privacy_compliance_engineer` → `done`
- **THEN** the Proposal, Definition of Ready, or Definition of Done gate respectively evaluates the transition

#### Scenario: Blocked and done do not advance

- **WHEN** a ticket is blocked or done
- **THEN** no automatic successor advance or delegation occurs

### Requirement: A refused Definition of Done fails the final status step

When the final non-terminal status's completed or skipped step attempts the transition into `done` and the Definition of Done gate refuses, the runner SHALL record that step as failed with the gate's unmet criteria as the summary. The failure SHALL count toward the consecutive-failure threshold (escalation as for any failed step), and the gate refusal SHALL stay recorded on the ticket. A failed project lifecycle report SHALL follow the same path.

#### Scenario: Refused final transition escalates

- **WHEN** the final status step completes or skips and the Definition of Done gate refuses the transition into `done` (for example missing passing results, an invalid proof, or a failed lifecycle report)
- **THEN** the final status step is recorded as failed with the unmet criteria, the failure counts toward the threshold, and repeated occurrences block the ticket for a human

#### Scenario: Resume after the gate passes

- **WHEN** a human resumes the ticket and the final status step completes with passing Definition of Done inputs
- **THEN** the lifecycle report is recorded, the gate passes, and the ticket reaches `done`

### Requirement: Needfulness decisions are recorded in the step audit

Every status step's bestpractices/audit record SHALL include the role's needfulness decision and, when skipped, the skip reason; the ticket detail API and dashboard drill-down SHALL render the decision so a reviewer can see why a role did or did not perform work. Existing audit records without the fields SHALL decode as before.

#### Scenario: Skip reason rendered in drill-down

- **WHEN** a status step is skipped because the ticket is not needed for that role
- **THEN** the ticket's audit record exposes the not-needed decision and reason and the drill-down renders it

#### Scenario: Needed decision recorded

- **WHEN** a status step proceeds because the ticket is needed for that role
- **THEN** its audit record exposes the needed decision

#### Scenario: Legacy audit records decode unchanged

- **WHEN** a ticket carries audit records persisted before this change
- **THEN** they decode and render without needfulness fields

### Requirement: Post-verification status roles preserve verified behavior

After `verifying`, the statuses `devops_release_engineer`, `site_reliability_engineer`, `support_engineer`, and `privacy_compliance_engineer` SHALL produce records, specifications, plans, documentation, and evidence artifacts only. Their step asks and installed agent definitions SHALL forbid modifying application implementation, tests, runtime configuration, or verification artifacts after verification. Before applying a completed or skipped outcome for a post-verification status, the runner SHALL compare the ticket project's protected repository files with a pre-step snapshot and SHALL fail the step when protected implementation, test, runtime, configuration, or verification files were added, modified, or deleted, so the step does not advance and the failure counts toward escalation. Changes limited to markdown documentation and the ticket's linked change artifacts — excluding `test-results.json`, `intent-proof.json`, `verification-plan.json`, `proofs/`, `evidence/built_code.rs`, and `evidence/test_code.rs` — SHALL be allowed.

#### Scenario: Post-verification asks restrict deliverables to artifacts

- **WHEN** a task prompt is built for a post-verification status role
- **THEN** its step ask directs records, specifications, plans, documentation, or evidence into the linked change directory or repository docs and forbids modifying application implementation, tests, runtime configuration, or verification artifacts after verification

#### Scenario: Post-verification code change fails the step

- **WHEN** a completed or skipped post-verification step adds, modifies, or deletes a protected implementation, test, runtime, or configuration file
- **THEN** the runner converts the outcome to a failed step naming the changed paths, the ticket does not advance, the failed audit records `post_verification_change`, and the failure counts toward the escalation threshold

#### Scenario: Protected verification artifact change fails the step

- **WHEN** a post-verification step modifies `test-results.json`, `intent-proof.json`, `verification-plan.json`, `proofs/`, `evidence/built_code.rs`, or `evidence/test_code.rs`
- **THEN** the runner fails the step without handoff and records the changed artifact paths as failure evidence

#### Scenario: Allowed artifact or documentation change advances

- **WHEN** a post-verification step writes or updates markdown documentation or its linked-change artifact/evidence files other than the protected verification artifacts
- **THEN** the step outcome applies normally and the ticket advances to the next board status

#### Scenario: Pre-verification roles are unaffected by the post-verification guard

- **WHEN** a status role before `verifying` adds or modifies application implementation or test files
- **THEN** the post-verification file guard does not apply to that step
