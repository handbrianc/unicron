# Proposal

## Why

The bestpractices project defines nineteen software-delivery job roles in
`src/vol-22-role-foundations.md` (five lifecycle families: Define, Architect &
Plan, Build & Verify, Release & Operate, and Sustain & Lead). The unicron
board currently exposes only seven status columns, so most of those roles have
no place on the board and cannot be represented as ticket states.

## What Changes

- Add twelve additional role-backed board statuses so the board's nineteen
  columns cover all nineteen bestpractices job roles one-for-one:

  | Board status | Covered job role |
  | --- | --- |
  | `idea` | Product Manager |
  | `ux_researcher` | UX Researcher |
  | `product_designer` | Product Designer |
  | `proposed` | Software Architect |
  | `ready` | Delivery Manager |
  | `implementing` | Software Engineer |
  | `frontend_engineer` | Frontend Engineer |
  | `data_engineer` | Data Engineer |
  | `ai_ml_engineer` | AI/ML Engineer |
  | `platform_engineer` | Platform Engineer |
  | `security_engineer` | Security Engineer |
  | `technical_writer` | Technical Writer |
  | `verifying` | QA Engineer |
  | `devops_release_engineer` | DevOps / Release Engineer |
  | `site_reliability_engineer` | Site Reliability Engineer |
  | `support_engineer` | Support Engineer |
  | `privacy_compliance_engineer` | Privacy & Compliance Engineer |
  | `done` | Head of Engineering / CTO |
  | `blocked` | Engineering Manager (human escalation) |

- Render all nineteen columns left to right on the board in lifecycle order,
  with human-readable labels for the new role statuses.
- Extend the persisted status domain (database CHECK constraint and Rust
  enum/persistence mapping) to accept every new status.
- Keep the existing automated pipeline and gates unchanged: the new role
  statuses are additional role lanes that invoke no default agent until role
  wiring is configured, and the existing advance path continues from `idea`
  through `proposed`, `ready`, `implementing`, `verifying`, to `done`.
- Update board, CLI status-count, persistence, and browser E2E coverage for the
  expanded status vocabulary.

## Capabilities

### New Capabilities

(none)

### Modified Capabilities

- `kanban-board`: the board renders nineteen role-backed status columns ordered
  left to right with readable role labels, covering every job role defined by
  the bestpractices role-foundations volume.
- `ticket-management`: the persisted and wire status vocabulary accepts the
  twelve new role statuses while preserving the existing automation pipeline.

## Impact

- Core domain: `crates/core/src/status.rs`, `crates/core/src/pg/mod.rs`, and a
  new migration widening the `tickets.status` CHECK constraint.
- Server: `crates/server/src/dto.rs` column list and `crates/server/src/app/board.rs`
  labels/advance-column mapping.
- CLI/tests: board column counts and browser E2E column expectations update to
  the nineteen-column vocabulary.
- No change to gates, agent roles, configuration, or the automated pipeline
  transitions.
