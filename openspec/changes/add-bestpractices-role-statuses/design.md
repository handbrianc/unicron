# Design

## Context

Bestpractices Volume 22 defines nineteen job roles across five lifecycle
families. Unicron's board currently has seven statuses (`idea`, `proposed`,
`ready`, `implementing`, `verifying`, `done`, `blocked`) and a linear pipeline
in `unicron_core::Status`. Five existing statuses already map onto five roles
(Product Manager, Software Architect, Delivery Manager, Software Engineer, QA
Engineer); `done` and `blocked` map onto Head of Engineering and the human
escalation responsibility held by the Engineering Manager. That leaves twelve
unrepresented roles.

## Goals / Non-Goals

**Goals:**

- Give every bestpractices Volume 22 job role exactly one representable board
  status and visible column.
- Keep the new statuses recognized by the domain enum, persistence layer,
  wire column list, API status parsing, and CLI board counts.
- Preserve existing board behavior: the automated pipeline, gate transitions,
  and advance button continue to follow `idea -> proposed -> ready ->
  implementing -> verifying -> done`.

**Non-Goals:**

- Adding agent roles, agent definitions, configuration sections, or prompt
  step asks for the new role statuses. New statuses have no default role and
  therefore invoke no agent until role wiring is configured.
- Changing the Definition of Ready, Definition of Done, or escalation gates.
- Adding automatic transitions through the new role statuses.

## Decisions

### D1 — Nineteen statuses, one per bestpractices role

Extend `Status::ALL` / the board `COLUMNS` list to nineteen entries in
lifecycle order:

`idea` (Product Manager) → `ux_researcher` → `product_designer` →
`proposed` (Software Architect) → `ready` (Delivery Manager) →
`implementing` (Software Engineer) → `frontend_engineer` → `data_engineer` →
`ai_ml_engineer` → `platform_engineer` → `security_engineer` →
`technical_writer` → `verifying` (QA Engineer) → `devops_release_engineer` →
`site_reliability_engineer` → `support_engineer` →
`privacy_compliance_engineer` → `done` (Head of Engineering / CTO) →
`blocked` (Engineering Manager / human escalation).

### D2 — New role statuses are not automatic pipeline stages

`Status::next_pipeline` keeps its existing six-step chain unchanged, and the
new role statuses return `None`. This avoids forcing every ticket through
twelve extra agent steps and keeps all existing gate and automation behavior
intact. The board's advance button derives its next column from this existing
pipeline sequence rather than from adjacent display columns, so inserting role
columns into the display order does not change advance behavior.

### D3 — No default agent role for new statuses

`Status::default_role` returns `None` for the new role statuses. Per the
agent-orchestration spec, a ticket entering a status without a configured role
invokes no agent and waits for a human or role configuration. This prevents
existing agent roles from being misapplied to specialist job roles before
dedicated roles are configured.

### D4 — Persistence and wire compatibility

Add migration `0008_role_statuses.sql` widening the `tickets.status` CHECK
constraint to all nineteen slugs. Update `crates/core/src/pg/mod.rs` and
`crates/server/src/dto.rs` to round-trip every status. The board renders
human-readable labels for the new slugs through `column_label`.
