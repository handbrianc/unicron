## MODIFIED Requirements

### Requirement: Post-verification status roles preserve verified behavior

After `verifying`, the statuses `devops_release_engineer`, `site_reliability_engineer`, `support_engineer`, and `privacy_compliance_engineer` SHALL produce records, specifications, plans, documentation, and evidence artifacts only. Their step asks and installed agent definitions SHALL forbid modifying application implementation, tests, runtime configuration, or verification artifacts after verification. Before applying a completed or skipped outcome for a post-verification status, the runner SHALL compare the ticket project's protected repository files with a pre-step snapshot and SHALL fail the step when protected implementation, test, runtime, configuration, or verification files were added, modified, or deleted, so the step does not advance and the failure counts toward escalation. Changes limited to markdown documentation and the ticket's linked change artifacts under either `openspec/changes/<change-id>/` or its dated archive directory `openspec/changes/archive/YYYY-MM-DD-<change-id>/` — excluding `test-results.json`, `intent-proof.json`, `verification-plan.json`, `proofs/`, `evidence/built_code.rs`, and `evidence/test_code.rs` — SHALL be allowed.

#### Scenario: Post-verification asks restrict deliverables to artifacts

- **WHEN** a task prompt is built for a post-verification status role
- **THEN** its step ask directs records, specifications, plans, documentation, or evidence into the linked change directory or repository docs and forbids modifying application implementation, tests, runtime configuration, or verification artifacts after verification

#### Scenario: Post-verification code change fails the step

- **WHEN** a completed or skipped post-verification step adds, modifies, or deletes a protected implementation, test, runtime, or configuration file
- **THEN** the runner converts the outcome to a failed step naming the changed paths, the ticket does not advance, the failed audit records `post_verification_change`, and the failure counts toward the escalation threshold

#### Scenario: Protected verification artifact change fails the step

- **WHEN** a post-verification step modifies `test-results.json`, `intent-proof.json`, `verification-plan.json`, `proofs/`, `evidence/built_code.rs`, or `evidence/test_code.rs` in the active or archived linked change directory
- **THEN** the runner fails the step without handoff and records the changed artifact paths as failure evidence

#### Scenario: Allowed artifact or documentation change advances

- **WHEN** a post-verification step writes or updates markdown documentation or its linked-change artifact/evidence files, active or archived, other than the protected verification artifacts
- **THEN** the step outcome applies normally and the ticket advances to the next board status

#### Scenario: Pre-verification roles are unaffected by the post-verification guard

- **WHEN** a status role before `verifying` adds or modifies application implementation or test files
- **THEN** the post-verification file guard does not apply to that step

## ADDED Requirements

### Requirement: Project role steps serialize per project

Role runners SHALL serialize mutating step execution and its post-step apply, lifecycle, and commit work per project across all tickets and roles. When a project's step lock is already held, a trigger for that project SHALL NOT open a session or mutate project files; the trigger is consumed and the reconcile loop re-derives it after the active step finishes.

#### Scenario: Concurrent ticket waits instead of mutating a project mid-step

- **WHEN** one ticket's role step or lifecycle is executing for a project and another role runner receives a trigger for a ticket in that same project
- **THEN** the second trigger opens no session, mutates no project files, and does not fail the in-flight step

#### Scenario: Waiting trigger is re-derived after the project is free

- **WHEN** the in-flight project step finishes and releases the project lock
- **THEN** the reconcile loop re-publishes the waiting ticket's trigger and its step proceeds normally

### Requirement: Archived change inputs resolve past residual active directories

When a change has a unique dated archive and an active directory that lacks the
requested artifact, readers SHALL resolve the archive directory for that
artifact instead of treating the active directory as authoritative. This
applies to test results, verification plans, change artifacts, and Lean intent
proof verification; multiple matching archives still fail closed.

#### Scenario: Residual active release record does not hide archived test results

- **WHEN** an archived change contains `test-results.json` and `verification-plan.json` while `openspec/changes/<change-id>/` exists with only post-archive markdown/evidence files
- **THEN** Definition of Done refresh reads the archived test results and verification plan

#### Scenario: Multiple dated archives remain ambiguous

- **WHEN** more than one dated archive matches the change id
- **THEN** resolution fails closed as before
