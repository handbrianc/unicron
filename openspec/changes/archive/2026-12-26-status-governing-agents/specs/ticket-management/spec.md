# Spec Delta

## MODIFIED Requirements

### Requirement: Every ticket links an INVEST-format OpenSpec proposal

Each ticket SHALL link to an OpenSpec change containing its proposal and supplemental documentation, and the ticket SHALL expose that content in its drill-down.

#### Scenario: Ticket created from an OpenSpec change
- **WHEN** a ticket is created for an existing OpenSpec change
- **THEN** the ticket links to that change's proposal and supplemental docs automatically

#### Scenario: Ticket created from a raw idea
- **WHEN** a ticket is created from an idea with no OpenSpec change yet
- **THEN** creation atomically reserves a unique OpenSpec change directory for a derived title-based ID, or uses the creator's explicit ID, links the ticket to the change, and the ticket enters the idea column pending its proposal

#### Scenario: Drafted proposal links back
- **WHEN** the planner completes for the current idea status and a proposal exists on disk for the ticket's reserved change
- **THEN** the proposal gate on leaving `idea` passes, the ticket links the proposal content, and the ticket advances to the next lifecycle status (`ux_researcher`) for the next status agent rather than directly to `proposed`
