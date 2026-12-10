# Spec Delta

## ADDED Requirements

### Requirement: The planner's draft links back and delegates

When the planner invoked for an idea completes and the proposal it drafted exists on disk for the ticket's linked change, the system SHALL link the proposal content to the ticket, advance it from idea to proposed, and delegate to the gatekeeper role. While no draft exists on disk for the linked change, the system SHALL NOT re-invoke the planner for the same status entry.

#### Scenario: Draft lands and the ticket advances
- **WHEN** the planner's step completes and a proposal exists on disk for the ticket's linked change
- **THEN** the proposal content links to the ticket, the ticket advances to proposed, and the gatekeeper role is invoked for the review

#### Scenario: No draft, no re-invocation
- **WHEN** the planner's step completes but no proposal exists on disk for the linked change
- **THEN** the ticket waits in idea with the recorded gate refusal visible, and the planner is not re-invoked for that status entry

## MODIFIED Requirements

### Requirement: Status entry invokes the configured agent role

When a ticket enters a status, the system SHALL trigger the agent role
configured for that status with the ticket's proposal and documentation as
context. The trigger SHALL be published only when the status change is
confirmed against persisted state: when the prior status cannot be read,
the system SHALL NOT publish a trigger (the reconcile loop re-derives
pending work instead), so a storage failure never re-invokes a role.

#### Scenario: Ready ticket triggers the implementer
- **WHEN** a ticket becomes ready
- **THEN** the implementing role is invoked with the ticket's proposal, supplemental docs, and current-state documentation

#### Scenario: Idea ticket triggers the planner with its details and context
- **WHEN** a ticket created from a raw idea enters the idea column
- **THEN** the planner role is invoked with the ticket's reserved OpenSpec change id and captured intake as context, drafting the proposal into the reserved change directory

#### Scenario: Status without a configured role
- **WHEN** a ticket enters a status that has no agent role configured
- **THEN** no agent is invoked and the ticket waits in that status until a human advances or configures a role

#### Scenario: Unreadable prior status does not re-invoke
- **WHEN** a ticket is saved and its prior status cannot be read from storage
- **THEN** no work trigger is published for the save, and the reconcile loop re-derives the trigger if the ticket still needs work
