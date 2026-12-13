# Spec Delta

## MODIFIED Requirements

### Requirement: Story drill-down shows proposal and documentation

Opening a ticket SHALL show a drill-down view containing the ticket's OpenSpec proposal (INVEST format), its supplemental documentation, and its linked sessions.

#### Scenario: Drill into a prepared ticket
- **WHEN** a user opens a ticket whose proposal and supplemental docs exist
- **THEN** the drill-down renders the proposal content and the supplemental documents

#### Scenario: Ticket without proposal
- **WHEN** a user opens a ticket that has no proposal attached
- **THEN** the drill-down states that no proposal exists and links the factory rule requiring one before code is written — a working HTTP URL served by the dashboard, never a `file://` path
