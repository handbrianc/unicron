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
failure never re-invokes a role. A status trigger SHALL also be suppressed when
the ticket is not the earliest unfinished ticket in its project's persisted
work order; when the earliest ticket reaches `done`, the system SHALL wake the
next earliest unfinished ticket's role.

#### Scenario: Ready ticket triggers the implementer

- **WHEN** an eligible ticket becomes ready
- **THEN** the implementing role is invoked with the ticket's proposal, supplemental docs, and current-state documentation

#### Scenario: Idea ticket triggers the planner with its details and context

- **WHEN** an eligible ticket created from a raw idea enters the idea column
- **THEN** the planner role is invoked with the ticket's reserved OpenSpec change id and captured intake as context, drafting the proposal into the reserved change directory

#### Scenario: Specialist role status triggers its governing agent

- **WHEN** an eligible ticket enters a specialist role status such as `security_engineer`
- **THEN** the role agent named for that status is invoked with the ticket's proposal and documentation as context

#### Scenario: Status without a configured role

- **WHEN** a ticket enters a status that has no agent role configured (such as `blocked` or `done`)
- **THEN** no agent is invoked; `blocked` waits for human escalation handling and `done` is terminal

#### Scenario: Unreadable prior status does not re-invoke

- **WHEN** a ticket is saved and its prior status cannot be read from storage
- **THEN** no work trigger is published for the save, and the reconcile loop re-derives the trigger if the ticket still needs work

#### Scenario: Later ticket status change does not dispatch

- **WHEN** a ticket that is not earliest unfinished in its project changes to another role status
- **THEN** no work trigger is published for it

#### Scenario: Finishing the earliest ticket wakes the next one

- **WHEN** the earliest unfinished ticket enters `done`
- **THEN** the server publishes a trigger for the next earliest unfinished ticket's current status

### Requirement: The reconcile does not duplicate an in-flight step

While a role's step for a ticket is in flight, the reconcile loop SHALL NOT
re-derive a work trigger for that ticket and role. A step is in flight when
the role has a session for the ticket opened after the ticket's last save.
Elapsed time alone SHALL NOT make such a session retryable, including after
a runner restart, because its run or outcome persistence may still be active.
An orphaned session without a saved outcome requires operator intervention
after verifying that the run has stopped. Reconcile SHALL also treat a
recently published queued trigger for an unchanged ticket/status as pending
for a bounded queued-trigger TTL, and SHALL skip re-deriving triggers for a
role whose consumer already has a pending backlog at or above a bounded limit.
Reconcile SHALL only process the earliest unfinished ticket in each project's
persisted work order; later tickets SHALL NOT be auto-approved, advanced,
attached, or triggered until every earlier ticket is `done`.

#### Scenario: A multi-minute step does not accumulate duplicate triggers
- **WHEN** a role's step runs for many reconcile intervals (the completion wait makes minutes normal)
- **THEN** the reconcile publishes no further trigger for that ticket and role until the step's save lands

#### Scenario: An old unsaved session remains unconfirmed
- **WHEN** a role's session opened after the ticket's last save, regardless of its age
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

#### Scenario: Reconcile skips later tickets
- **WHEN** a project has an earlier unfinished ticket and later tickets needing work
- **THEN** reconcile processes only the earliest ticket and leaves later tickets untouched

## ADDED Requirements

### Requirement: Tickets execute in strict project work order

Only the earliest unfinished ticket in a project's persisted work order SHALL
be eligible for agent work. `done` SHALL be the only finished status; a
`blocked` earliest ticket SHALL count as unfinished and pause every later
ticket until a human resolves it. The system SHALL enforce this both when
publishing status triggers and at work admission: the server work gate SHALL
hold the project binding lock, refuse any non-earliest ticket with
`out_of_order`, and refuse a duplicate step when a session for the ticket's
status role already opened after the ticket's last save with `step_in_flight`.
Runner delegation and retry trigger publications SHALL remain subject to the
admission gate. Manual session opening on a ticket SHALL also refuse
out-of-order tickets. After a human resumes a blocked earliest ticket, its
resumed status trigger SHALL publish only if it remains the earliest unfinished
ticket.

#### Scenario: Later ticket trigger is refused at admission
- **WHEN** a role runner receives a trigger for a ticket that is not earliest unfinished in its project
- **THEN** the work gate refuses with `out_of_order`, no session opens, and the trigger is consumed without modifying the ticket

#### Scenario: Duplicate trigger for the earliest ticket cannot start a second step
- **WHEN** a session for the ticket's status role already opened after the ticket's last save
- **THEN** the work gate refuses the duplicate with `step_in_flight` and no second session opens

#### Scenario: Runner delegation stays ordered
- **WHEN** the earliest ticket advances to its next role status and the runner publishes the next trigger directly to the queue
- **THEN** the admission gate still verifies the ticket is earliest before opening the next session

#### Scenario: Blocked earliest ticket pauses the queue
- **WHEN** the earliest unfinished ticket is `blocked`
- **THEN** no later ticket is triggered, admitted, or reconciled until the human resumes the blocked ticket

#### Scenario: Manual session for a later ticket refused
- **WHEN** an operator requests a session for a ticket that is not earliest unfinished in its project
- **THEN** the request is refused with `out_of_order` and no session opens

#### Scenario: Resumed earliest ticket resumes work
- **WHEN** a human resumes the blocked earliest ticket
- **THEN** its prior status trigger is published and the work order continues from that ticket

### Requirement: Reconcile automatically promotes verified PRD discoveries

At the end of each reconcile pass, the server SHALL attempt controlled automatic
promotion of verified PRD discovery candidates as specified by
`prd-discovery`, without requiring operator selection, and SHALL leave the
active project ticket and queue state bounded by the configured batch and
backlog admission limits.

#### Scenario: Reconcile pass triggers automatic promotion
- **WHEN** a reconcile pass finds a verified discovery with unpromoted candidates and admission capacity available
- **THEN** it promotes the next evaluated batch and only the earliest resulting ticket is triggered
