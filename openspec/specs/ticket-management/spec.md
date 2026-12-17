# ticket-management Specification

## Purpose

Tickets are the atomic unit of factory work: each ticket carries an OpenSpec proposal in INVEST format plus supplemental documentation, tracks Definition of Ready and Definition of Done as first-class state, and refuses to let code be written before Ready.

## Requirements

### Requirement: Tickets are atomic

Each ticket SHALL represent exactly one independently deliverable outcome, and a ticket whose proposal covers more than one outcome SHALL NOT pass the Definition of Ready gate.

#### Scenario: Multi-concern proposal rejected
- **WHEN** a reviewer determines a ticket's proposal bundles multiple independently deliverable outcomes
- **THEN** the ticket fails Definition of Ready and stays out of implementation until it is split into atomic tickets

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
- **THEN** the ticket links the proposal content and advances to proposed for human review

### Requirement: Definition of Ready gates implementation

A ticket SHALL NOT move from ready to implementing until its Definition of Ready is met: current-state documentation written, implementation broken down atomically, and the proposal approved by a human.

The presence of either `tasks.md` or `checklist.md` in the linked change is task-breakdown evidence. Every path that derives the ready inputs from the change on disk — the server's creation and draft-attach derivation and the runner's drafted-proposal attach — SHALL record the atomicity verdict from that evidence, preferring `checklist.md` and falling back to `tasks.md`, and SHALL name the file it used in the recorded rationale.

The presence of either `design.md` or `design-notes.md` in the linked change is current-state documentation evidence. Every path that derives the ready inputs from the change on disk — the server's creation and draft-attach derivation and the runner's drafted-proposal attach — SHALL seed the ticket's current-state documentation from that evidence, preferring `design.md` and falling back to `design-notes.md`.

#### Scenario: Advance refused while not ready
- **WHEN** a ticket attempts to enter implementing with unmet Definition of Ready criteria
- **THEN** the transition is refused and the unmet criteria are listed on the ticket

#### Scenario: Ready ticket advances
- **WHEN** the proposal is human-approved and all Definition of Ready criteria are met
- **THEN** the ticket advances to implementing and its agent role is invoked

#### Scenario: Runner attach records atomicity from tasks.md
- **WHEN** the runner attaches a drafted proposal whose change directory carries `tasks.md` and no `checklist.md`
- **THEN** the atomicity verdict is recorded with a rationale naming `tasks.md`, and the ticket's Definition of Ready no longer reports the breakdown as unmet

#### Scenario: Current-state documentation from design-notes.md
- **WHEN** a derivation path reads a change directory carrying `design-notes.md` and no `design.md`
- **THEN** the ticket's current-state documentation is seeded from `design-notes.md`, and the Definition of Ready no longer reports current-state documentation as unmet

#### Scenario: design.md preferred when both current-state docs exist
- **WHEN** a change directory carries both `design.md` and `design-notes.md`
- **THEN** the ticket's current-state documentation is seeded from `design.md`

### Requirement: Definition of Done gates completion

A ticket SHALL NOT reach done until its required tests pass in the
codebase: unit and integration tests for every ticket, plus browser E2E
for dashboard-facing behavior, and its linked OpenSpec change's Lean intent
proof has been verified against the actual proposal, built-code, test-code
artifacts and recorded test results. A ticket SHALL NOT be recorded as
passing its Definition of Done unless the verdict proving it was read in
full: when the transcript a verdict would be read from is truncated, the
verdict SHALL be treated as unavailable and the step SHALL NOT complete.

#### Scenario: Failing tests block completion
- **WHEN** tests fail during verification
- **THEN** the ticket does not reach done and follows the failing-test escalation path

#### Scenario: Missing or failing intent proof blocks completion
- **WHEN** the linked change's Lean intent proof is missing, malformed, or fails Lean verification
- **THEN** the ticket does not reach done and the Definition of Done refusal names the unmet proof criterion

#### Scenario: Done completes the OpenSpec change
- **WHEN** all required tests pass and the Lean intent proof verifies
- **THEN** the ticket reaches done and its OpenSpec change is synced and archived per the factory workflow

#### Scenario: Truncated transcript does not complete a step
- **WHEN** the transcript a step verdict is read from hits its pagination cap and is truncated
- **THEN** the truncation is logged, the verdict is treated as unavailable, the step does not complete, and the failure follows the normal escalation path

### Requirement: Human escalation moves tickets to blocked

The system SHALL move a ticket to blocked when any of the defined human-in-the-loop cases occurs, recording the triggering case and the reason on the ticket.

#### Scenario: Proposal awaits human approval
- **WHEN** a ticket's proposal is complete and ready for review
- **THEN** the ticket moves to blocked with case "proposal approval" and the board prompts a human to review it

#### Scenario: Contradictory requirements detected
- **WHEN** a reviewer detects requirements in the current change that contradict accepted past changes
- **THEN** the ticket moves to blocked with case "contradictory requirements" and cites both sides of the contradiction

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
