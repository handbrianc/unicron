# Spec Delta

## ADDED Requirements

### Requirement: Creation captures details and context

The dashboard's ticket creation form SHALL capture the idea's details and context as guided intake — a goal, constraints, and acceptance criteria — and the ticket SHALL persist that intake and expose it in its drill-down. The planner invoked for the ticket SHALL receive the captured intake as context.

#### Scenario: Guided intake on the creation form
- **WHEN** a user opens the ticket creation form
- **THEN** it asks for a goal, constraints, and acceptance criteria alongside the title

#### Scenario: Intake reaches the planner
- **WHEN** a ticket with captured intake is created
- **THEN** the planner invoked for it receives the goal, constraints, and acceptance criteria as context

#### Scenario: Intake is visible in the drill-down
- **WHEN** a user opens a ticket that has captured intake
- **THEN** the drill-down shows the goal, constraints, and acceptance criteria

## MODIFIED Requirements

### Requirement: Every ticket links an INVEST-format OpenSpec proposal

Each ticket SHALL link to an OpenSpec change containing its proposal and supplemental documentation, and the ticket SHALL expose that content in its drill-down.

#### Scenario: Ticket created from an OpenSpec change
- **WHEN** a ticket is created for an existing OpenSpec change
- **THEN** the ticket links to that change's proposal and supplemental docs automatically

#### Scenario: Ticket created from a raw idea
- **WHEN** a ticket is created from an idea with no OpenSpec change yet
- **THEN** creation reserves the OpenSpec change for it — derived from the title unless the creator names one — links the ticket to the reserved change, and the ticket enters the idea column pending its proposal

#### Scenario: Drafted proposal links back
- **WHEN** a proposal exists on disk for the ticket's reserved change
- **THEN** the ticket links the proposal content and advances to proposed for human review
