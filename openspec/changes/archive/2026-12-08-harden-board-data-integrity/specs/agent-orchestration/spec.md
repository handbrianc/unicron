# Spec Delta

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

#### Scenario: Status without a configured role
- **WHEN** a ticket enters a status that has no agent role configured
- **THEN** no agent is invoked and the ticket waits in that status until a human advances or configures a role

#### Scenario: Unreadable prior status does not re-invoke
- **WHEN** a ticket is saved and its prior status cannot be read from storage
- **THEN** no work trigger is published for the save, and the reconcile loop re-derives the trigger if the ticket still needs work
