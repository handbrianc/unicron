# kanban-board Delta

## MODIFIED Requirements

### Requirement: Board renders the pipeline as left-to-right columns

The board SHALL display all nineteen role-backed statuses as left-to-right
columns in lifecycle order. The existing statuses cover Product Manager
(`idea`), Software Architect (`proposed`), Delivery Manager (`ready`), Software
Engineer (`implementing`), QA Engineer (`verifying`), Head of Engineering / CTO
(`done`), and Engineering Manager / human escalation (`blocked`). The additional
role statuses SHALL be `ux_researcher` (UX Researcher), `product_designer`
(Product Designer), `frontend_engineer` (Frontend Engineer), `data_engineer`
(Data Engineer), `ai_ml_engineer` (AI/ML Engineer), `platform_engineer`
(Platform Engineer), `security_engineer` (Security Engineer),
`technical_writer` (Technical Writer), `devops_release_engineer` (DevOps /
Release Engineer), `site_reliability_engineer` (Site Reliability Engineer),
`support_engineer` (Support Engineer), and `privacy_compliance_engineer`
(Privacy & Compliance Engineer). Each ticket SHALL render as a card in its
current status column.

#### Scenario: Board loads with tickets
- **WHEN** a user opens the dashboard
- **THEN** all nineteen columns appear in lifecycle order and every active ticket is rendered as a card in its status column

#### Scenario: Role statuses have readable labels
- **WHEN** the board renders the new role columns
- **THEN** each column title shows the role's human-readable job title (for example `UX Researcher`, `AI/ML Engineer`, and `Privacy & Compliance Engineer`) while its `data-column` attribute remains the snake_case status slug

#### Scenario: Empty board
- **WHEN** no tickets exist
- **THEN** the board renders all nineteen columns with an empty-state hint explaining how to create the first ticket

## ADDED Requirements

### Requirement: New role statuses do not alter the automated pipeline

The twelve added role statuses SHALL be valid persisted and wire statuses with
no default agent role, and SHALL NOT be inserted into the automatic
`idea -> proposed -> ready -> implementing -> verifying -> done` transition
chain. Advancing a ticket SHALL continue to follow that existing pipeline
sequence.

#### Scenario: Existing pipeline remains unchanged
- **WHEN** a ticket advances from a pipeline status
- **THEN** the available next status is the existing pipeline successor, never an adjacent role column

#### Scenario: Role status without configured role
- **WHEN** a ticket occupies one of the new role statuses
- **THEN** no agent is invoked and the ticket waits until a role is configured; manual pipeline advances are unsupported because these statuses have no pipeline successor and the board offers no advance action for them
