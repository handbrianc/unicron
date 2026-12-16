# Spec Delta

## MODIFIED Requirements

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
