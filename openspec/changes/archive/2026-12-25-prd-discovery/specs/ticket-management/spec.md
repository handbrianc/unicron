## MODIFIED Requirements

### Requirement: Creation captures details and context

The dashboard's ticket creation form SHALL capture the idea's details and
context as guided intake — a goal, constraints, and acceptance criteria — and
the ticket SHALL persist that intake and expose it in its drill-down. The
planner invoked for the ticket SHALL receive the captured intake as context.
Tickets promoted from a verified PRD discovery SHALL capture the idea intent as
the goal, the covered document intent references as constraints, and the idea
acceptance criteria as acceptance; candidates from an unproven discovery SHALL
never be created as tickets.

#### Scenario: Guided intake on the creation form
- **WHEN** a user opens the ticket creation form
- **THEN** it asks for a goal, constraints, and acceptance criteria alongside the title

#### Scenario: Intake reaches the planner
- **WHEN** a ticket with captured intake is created
- **THEN** the planner invoked for it receives the goal, constraints, and acceptance criteria as context

#### Scenario: Intake is visible in the drill-down
- **WHEN** a user opens a ticket that has captured intake
- **THEN** the drill-down shows the goal, constraints, and acceptance criteria

#### Scenario: Verified PRD discovery populates idea ticket intake
- **WHEN** a verified PRD discovery candidate is promoted to an idea ticket
- **THEN** the ticket carries the idea intent as goal, covered source intent references as constraints, and acceptance criteria as acceptance

#### Scenario: Unproven candidate is never an idea ticket
- **WHEN** a PRD discovery proof fails or is refused
- **THEN** no ticket exists in `idea` status for that discovery's candidates
