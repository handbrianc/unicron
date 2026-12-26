# Spec Delta

## REMOVED Requirements

### Requirement: New role statuses do not alter the automated pipeline

**Reason**: The role statuses now have governing agents and form the ticket's lifecycle routing chain; tickets advance left to right through the full board order, skipping a role only when its agent determines the ticket is not needed for it.

**Migration**: Treat every non-terminal, non-blocked column as a routing lane with a governing agent and a next-status handoff as specified in the replacement requirement below.

## ADDED Requirements

### Requirement: Role columns are routing lanes with governing agents

The board's nineteen statuses SHALL form the ticket lifecycle routing order left to right. Every non-terminal, non-blocked status SHALL advance to the next board status on this lifecycle chain, and every such status SHALL have a governing agent role: existing statuses keep the planner (`idea`), gatekeeper (`proposed`), implementer (`ready`, `implementing`), and verifier (`verifying`), while each of the twelve specialist role statuses invokes its own role agent (`ux_researcher`, `product_designer`, `frontend_engineer`, `data_engineer`, `ai_ml_engineer`, `platform_engineer`, `security_engineer`, `technical_writer`, `devops_release_engineer`, `site_reliability_engineer`, `support_engineer`, `privacy_compliance_engineer`). `blocked` remains the human-escalation lane entered only through escalation and invokes no autonomous agent; `done` remains terminal and invokes no autonomous agent.

#### Scenario: Ticket advances to the next board status

- **WHEN** a ticket advances from a non-terminal, non-blocked status
- **THEN** it moves to the next column in board lifecycle order (for example `idea` → `ux_researcher`, `implementing` → `frontend_engineer`, `verifying` → `devops_release_engineer`, `privacy_compliance_engineer` → `done`), never skipping a specialist role column

#### Scenario: Role status has a governing agent

- **WHEN** a ticket occupies any non-terminal, non-blocked role status
- **THEN** that status's configured governing agent role is invoked for the ticket

#### Scenario: Role status offers an advance action

- **WHEN** the board renders a ticket in any non-terminal, non-blocked status, including the twelve specialist role statuses
- **THEN** the board offers the advance action targeting the next lifecycle status on the board

#### Scenario: Not-needed role work advances the ticket

- **WHEN** a status's governing agent determines the ticket is not needed for its role
- **THEN** the ticket moves to the next status on the board without that role performing its deliverable work

#### Scenario: Blocked and done remain special columns

- **WHEN** a ticket is in `blocked` or `done`
- **THEN** no autonomous agent runs and no automatic advance occurs; `blocked` waits for human escalation handling and `done` is terminal
