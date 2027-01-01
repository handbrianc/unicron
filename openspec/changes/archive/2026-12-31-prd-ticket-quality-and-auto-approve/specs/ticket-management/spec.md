# ticket-management Delta

## ADDED Requirements

### Requirement: Proposal auto-approval setting controls unattended approval

The system SHALL persist an instance setting `auto_approve_proposals` with a
default of `false`, exposed as a toggle in the dashboard and through the
settings API. When the setting is `true`, Unicorn SHALL automatically record
approval for tickets whose OpenSpec proposal exists and has no approval yet,
including tickets created with an existing proposal, tickets whose planner
draft is attached later, tickets whose proposal was already pending when the
setting is turned on, and blocked `proposal_approval` tickets, which SHALL be
approved and returned to their prior status. When the setting is `false`, the
system SHALL NOT automatically approve proposals and a human SHALL record the
approval before the Definition of Ready can pass.

#### Scenario: Toggle on auto-approves newly linked proposals

- **WHEN** the auto-approve proposals setting is enabled and a ticket acquires a proposal
- **THEN** the ticket records approval automatically without a human clicking Approve

#### Scenario: Toggle off requires human approval

- **WHEN** the auto-approve proposals setting is disabled and a ticket acquires a proposal
- **THEN** the ticket remains unapproved and the Definition of Ready refuses until a human approves it

#### Scenario: Enabling the setting approves pending proposals and resumes blocked tickets

- **WHEN** the setting is turned on while tickets have unapproved proposals or are blocked on `proposal_approval`
- **THEN** those tickets are approved automatically and blocked proposal-approval tickets return to their prior status

#### Scenario: Automatic approval is attributed honestly

- **WHEN** the system records an automatic proposal approval
- **THEN** the approval audit event identifies the system actor and automatic approval identity rather than claiming a human actor approved it
