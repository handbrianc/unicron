# agent-orchestration Specification

## Purpose

Agent orchestration implements the observer pattern for the factory: agents subscribe to factory events over the message broker, the status a ticket occupies determines which agent role acts next, agents delegate to each other, and runaway work escalates to a human instead of looping forever.

## Requirements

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

### Requirement: Agents observe through the broker

Agent roles SHALL receive work triggers and state changes via the message broker and SHALL publish results back as events; the board's persistent state remains the single source of truth.

#### Scenario: Agent delegation
- **WHEN** an implementing agent finishes and requests verification
- **THEN** a verification event is published and the verifying role is invoked for the ticket

#### Scenario: Broker outage
- **WHEN** the message broker is unavailable
- **THEN** the board marks orchestration as degraded, and work triggers published while degraded are delivered once the broker is reachable again

### Requirement: Repeated failure escalates to a human

The system SHALL detect an agent loop that fails repeatedly on the same ticket and SHALL move the ticket to blocked with the failure history and session links attached.

#### Scenario: Loop threshold exceeded
- **WHEN** the same ticket fails its current step more than the configured consecutive-failure threshold
- **THEN** the ticket moves to blocked with case "repeatedly failing loop", a failure summary, and links to the failing sessions

#### Scenario: Resume after human fix
- **WHEN** a human unblocks the ticket after addressing the cause
- **THEN** the consecutive-failure counter resets and the ticket resumes from its last status

### Requirement: Failing test suites escalate to a human

When a ticket's test suite fails during verification, the system SHALL escalate the ticket to a human rather than retrying indefinitely.

#### Scenario: Verification fails
- **WHEN** the test suite fails on a ticket in verification
- **THEN** the ticket moves to blocked with case "failing tests" and the failing output is linked from the ticket

### Requirement: Agent work is auditable per ticket

For every automated action taken on a ticket, the system SHALL record which agent role acted, when, and with what result, viewable from the ticket.

#### Scenario: Review activity history
- **WHEN** a user opens a ticket's activity
- **THEN** each agent invocation is listed in order with its role, timestamp, and outcome

### Requirement: The planner's draft links back and delegates

When the planner invoked for an idea completes and the proposal it drafted exists on disk for the ticket's linked change, the system SHALL link the proposal content to the ticket, advance it from idea to proposed, and delegate to the gatekeeper role. While no draft exists on disk for the linked change, the system SHALL NOT re-invoke the planner for the same status entry.

#### Scenario: Draft lands and the ticket advances
- **WHEN** the planner's step completes and a proposal exists on disk for the ticket's linked change
- **THEN** the proposal content links to the ticket, the ticket advances to proposed, and the gatekeeper role is invoked for the review

#### Scenario: No draft, no re-invocation
- **WHEN** the planner's step completes but no proposal exists on disk for the linked change
- **THEN** the ticket waits in idea with the recorded gate refusal visible, and the planner is not re-invoked for that status entry
