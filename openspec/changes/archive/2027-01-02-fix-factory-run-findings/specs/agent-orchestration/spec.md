# agent-orchestration delta

## MODIFIED Requirements

### Requirement: Status entry invokes the configured agent role

When an eligible ticket enters a role status, the system SHALL trigger the
agent role configured for that status with the ticket's proposal and
documentation as context. Every non-terminal, non-blocked status SHALL
configure and invoke a governing agent: `idea` invokes the planner, `proposed`
the gatekeeper, `ready` and `implementing` the implementer, `verifying` the
verifier, and each of the twelve specialist role statuses invokes its own role
agent (`ux_researcher`, `product_designer`, `frontend_engineer`,
`data_engineer`, `ai_ml_engineer`, `platform_engineer`, `security_engineer`,
`technical_writer`, `devops_release_engineer`, `site_reliability_engineer`,
`support_engineer`, `privacy_compliance_engineer`). `blocked` (human
escalation) and `done` (terminal) SHALL invoke no autonomous agent. The trigger
SHALL be published only when the status change is confirmed against persisted
state: when the prior status cannot be read, the system SHALL NOT publish a
trigger (the reconcile loop re-derives pending work instead), so a storage
failure never re-invokes a role. A status trigger SHALL be suppressed when the
ticket is outside its project's active-ticket window: the first
`UNICRON_ACTIVE_TICKETS` unfinished tickets in persisted work order excluding
`done` and `blocked`. When an active-window slot frees, the server SHALL wake
the next eligible ticket(s) in work order. A `blocked` ticket SHALL NOT stall
later unfinished tickets.

#### Scenario: Ready ticket triggers the implementer

- **WHEN** an eligible ticket becomes ready within its project's active-ticket window
- **THEN** the implementing role is invoked with the ticket's proposal, supplemental docs, and current-state documentation

#### Scenario: Idea ticket triggers the planner with its details and context

- **WHEN** an eligible ticket created from a raw idea enters the idea column within its project's active-ticket window
- **THEN** the planner role is invoked with the ticket's reserved OpenSpec change id and captured intake as context, drafting the proposal into the reserved change directory

#### Scenario: Specialist role status triggers its governing agent

- **WHEN** an eligible ticket enters a specialist role status such as `security_engineer` within its project's active-ticket window
- **THEN** the role agent named for that status is invoked with the ticket's proposal and documentation as context

#### Scenario: Status without a configured role

- **WHEN** a ticket enters a status that has no agent role configured (such as `blocked` or `done`)
- **THEN** no agent is invoked; `blocked` waits for human escalation handling and `done` is terminal

#### Scenario: Unreadable prior status does not re-invoke

- **WHEN** a ticket is saved and its prior status cannot be read from storage
- **THEN** no work trigger is published for the save, and the reconcile loop re-derives the trigger if the ticket still needs work

#### Scenario: Ticket outside the active window does not dispatch

- **WHEN** a ticket is not among the first configured active-window unfinished tickets in its project's work order, excluding blocked tickets
- **THEN** no work trigger is published for it until an active-window slot frees

#### Scenario: Later ticket status change does not dispatch

- **WHEN** a ticket outside its project's active-ticket window changes to another role status
- **THEN** no work trigger is published for it

#### Scenario: Blocked ticket does not stall later work

- **WHEN** an earlier ticket is blocked and later unfinished tickets fit in the active window
- **THEN** the later tickets remain eligible for trigger publication and admission

#### Scenario: Finishing or unblocking a ticket wakes the next eligible ticket

- **WHEN** an active-window slot frees because a ticket reaches `done` or leaves `blocked`
- **THEN** the server publishes triggers for the next eligible unfinished ticket(s) in work order up to the active-window limit

#### Scenario: Finishing the earliest ticket wakes the next one

- **WHEN** an active ticket enters `done` and frees an active-window slot
- **THEN** the server publishes triggers for the next eligible unfinished ticket(s) in work order up to the active-window limit

### Requirement: The reconcile does not duplicate an in-flight step

While a role's step for a ticket is in flight, the reconcile loop SHALL NOT
re-derive a work trigger for that ticket and role. A step is in flight when
the role has a session for the ticket whose latest step marker is after the
ticket's last save; legacy sessions without a marker fall back to `opened_at`.
Elapsed time alone SHALL NOT make such a session retryable, including after
a runner restart, because its run or outcome persistence may still be active.
An orphaned session without a saved outcome requires operator intervention
after verifying that the run has stopped. Reconcile SHALL also treat a
recently published queued trigger for an unchanged ticket/status as pending
for a bounded queued-trigger TTL, and SHALL skip re-deriving triggers for a
role whose consumer already has a pending backlog at or above a bounded limit.
Reconcile SHALL process only tickets in each project's active-ticket window
(first configured `N` unfinished tickets in work order excluding `done` and
`blocked`).

#### Scenario: A multi-minute step does not accumulate duplicate triggers
- **WHEN** a role's step runs for many reconcile intervals (the completion wait makes minutes normal)
- **THEN** the reconcile publishes no further trigger for that ticket and role until the step's save lands

#### Scenario: An old unsaved session remains unconfirmed
- **WHEN** a role's session has a step marker after the ticket's last save, regardless of its age
- **THEN** the reconcile does not re-derive the work trigger

#### Scenario: Queued trigger is not immediately republished
- **WHEN** reconcile published a trigger for an unchanged ticket and the
  trigger is queued or not yet started
- **THEN** reconcile preserves the pending-queued mark through its TTL and
  suppresses immediate republishing, resetting when the ticket is saved or its
  status changes

#### Scenario: Large role consumer backlog suppresses reconcile publishing
- **WHEN** the role's durable consumer pending count is at or above the
  reconcile pending-backlog limit
- **THEN** reconcile skips re-deriving triggers for tickets in that role

#### Scenario: Reconcile processes the active window
- **WHEN** a project has unfinished tickets beyond the active-window limit, or an earlier blocked ticket and later unfinished tickets
- **THEN** reconcile processes only tickets inside the active window and skips tickets outside it; blocked tickets do not stall later tickets

#### Scenario: Reconcile skips later tickets
- **WHEN** a project has unfinished tickets outside its configured active-ticket window
- **THEN** reconcile leaves those later tickets untouched until an active-window slot frees

### Requirement: Project lifecycle finalizer runs before done

The runner SHALL expose a `ProjectLifecycle` port configured in `RunnerOptions`. Before opening a final-status role session, the runner SHALL refresh on-disk test-results and intent-proof inputs and evaluate the non-lifecycle Definition of Done prerequisites; when those prerequisites fail, the runner SHALL record the DoD refusal and a failed step without opening a privacy session. For a completed or skipped step in the final non-terminal status (`privacy_compliance_engineer`) whose Definition of Done inputs other than lifecycle are satisfied, the runner SHALL call the finalizer against the ticket's project root before attempting the transition into `done`, record the returned `LifecycleReport` on the ticket, and record a failed lifecycle report when the port is missing, the project root is missing, or the finalizer errors. A failed lifecycle report SHALL cause the Definition of Done gate to refuse the advance and the refused-DoD path SHALL record the final status step as failed that feeds escalation.

The project lifecycle finalizer SHALL run these steps in order: clean verified ELF core dumps; archive the ticket's linked OpenSpec change under implementation and verify its synced specs; verify project Lean intent proofs; update the project's CodeGraph index; update the project's `AGENTS.md` through an OpenCode `/init` call while preserving and refreshing the managed implemented-changes block; and commit the resulting repository state with the Unicron identity. Lifecycle proof verification SHALL make the ticket's linked change proof mandatory and SHALL record failures of unrelated active or archived project proofs as advisory in the lifecycle report without blocking the ticket. Unrelated proofs SHALL still be discovered and attempted, and unchanged proof inputs SHALL be cached per change with invalidation when manifest, proof, claimed artifacts, or test results change. The lifecycle report SHALL record the baseline commit sha, the change ids whose proofs verified, advisory proof failures, the commit sha, and whether CodeGraph and guidance were updated.

#### Scenario: Successful lifecycle recorded before done

- **WHEN** the final status step completes or skips with all other DoD inputs satisfied and the lifecycle finalizer succeeds
- **THEN** the runner records the completed lifecycle report on the ticket before the gate evaluates done

#### Scenario: Lifecycle failure blocks done

- **WHEN** the lifecycle finalizer returns an error or a failed report
- **THEN** the ticket does not advance to done, the refusal names the lifecycle failure, and the final status step is recorded as failed for escalation

#### Scenario: Non-verifier steps never run lifecycle

- **WHEN** a planner, implementer, or gatekeeper step (or any step in a status other than the final non-terminal status) completes, fails, or skips
- **THEN** the runner does not invoke the project lifecycle finalizer

#### Scenario: Final-status prerequisites fail without opening a privacy session

- **WHEN** a ticket reaches the final status but its test-results or intent proof prerequisites fail
- **THEN** the runner records the Definition of Done refusal and a failed step without opening a privacy_compliance_engineer session or recording a skipped privacy action

#### Scenario: Repaired proof completes on retry

- **WHEN** a refused final-status prerequisite is repaired on disk and a retry trigger arrives
- **THEN** the runner re-verifies the proof, runs lifecycle, and advances the ticket to done through the normal path

#### Scenario: All project Lean proofs run before done

- **WHEN** the lifecycle finalizer runs for a ticket and the project contains intent-proof artifacts for active and archived changes
- **THEN** every discovered change's Lean intent proof is verified against the ticket's project root and the report lists each verified change id plus any advisory failures

#### Scenario: Any project Lean proof failure refuses done

- **WHEN** the ticket's linked change Lean proof fails verification
- **THEN** the lifecycle report fails naming the linked change and reason, and the ticket does not advance to done; unrelated project proof failures are recorded as advisory without blocking this ticket

#### Scenario: Linked project proof is mandatory and unrelated failures are advisory

- **WHEN** the lifecycle finalizer verifies project proofs and an unrelated active or archived proof fails while the ticket's linked change proof verifies
- **THEN** all discovered proofs are attempted, the unrelated failure is recorded as a proof failure on the lifecycle report, and the ticket may still complete

#### Scenario: Linked proof failure refuses done

- **WHEN** the ticket's linked change Lean proof fails verification
- **THEN** the lifecycle report fails naming the linked change and reason, and the ticket does not advance to done

#### Scenario: AGENTS.md is refreshed through OpenCode /init

- **WHEN** the lifecycle finalizer reaches the guidance step
- **THEN** it runs OpenCode `/init` against the ticket's project root, ensures the project `AGENTS.md` exists, and preserves and updates the managed lifecycle block entries

#### Scenario: CodeGraph index is updated before commit

- **WHEN** the lifecycle finalizer runs after archiving and proof verification
- **THEN** it updates the project's CodeGraph index and records the update state in the lifecycle report before committing repository state

#### Scenario: Guidance or CodeGraph update failure refuses done

- **WHEN** OpenCode `/init` fails or the CodeGraph index update fails
- **THEN** the lifecycle report fails with a reason naming the failed step and the ticket does not advance to done

## ADDED Requirements

### Requirement: Role sessions are reused per ticket and role

The runner SHALL reuse the latest open OpenCode session for a `(ticket_id,
role)` pair across retries and status reappearance when the session is open,
not closing, and its model and project directory still match. Each step SHALL
claim the session with a per-step activity marker used for in-flight checks.
When no reusable session exists, or the session is closed, closing, changed
model/directory, or missing remotely, the runner SHALL open a fresh session.
Each role step SHALL snapshot the session transcript, and terminal `done` or
`blocked` finalization SHALL close and snapshot each reused session once.

#### Scenario: Retry reuses the open role session

- **WHEN** a role step fails and is retried for the same ticket and role while its session remains open
- **THEN** the runner reuses that session id and updates its step marker instead of creating a new session

#### Scenario: Closed or remote-gone session opens fresh

- **WHEN** the latest session for the ticket and role is closed, closing, missing remotely, or uses a different model or directory
- **THEN** the runner opens a fresh OpenCode session and records it for the ticket

#### Scenario: Reused session finalizes once

- **WHEN** a ticket reaches done or blocked after reusing a role session across multiple steps
- **THEN** finalization snapshots and closes that session once and retains all step evidence in the durable transcript
