# agent-orchestration Delta

## ADDED Requirements

### Requirement: Ticket work runs only in the active project

Role runners, work gates, and the reconcile loop SHALL operate only on tickets
belonging to the active factory project. Before a role step opens a session or
sends a prompt, the work gate SHALL refuse a ticket whose stamped project is not
the active binding, and the reconcile loop SHALL skip re-deriving triggers or
attaching drafts for non-active-project tickets. A refused trigger SHALL NOT
open a session, send a prompt, or write files in the other project; when the
ticket's project becomes active again, reconcile SHALL re-derive its work.

#### Scenario: Non-active project trigger is refused
- **WHEN** a work trigger arrives for a ticket whose stamped project is not the active project
- **THEN** the work gate refuses the step and no session opens or prompt is sent

#### Scenario: Reconcile skips other projects' tickets
- **WHEN** the reconcile loop runs while project B is active and project A still has non-terminal tickets
- **THEN** project A's tickets are skipped (no trigger re-derived, no draft attached, no bootstrap work executed as ticket work) and only project B's tickets are considered

#### Scenario: Active project ticket work addresses its own project
- **WHEN** the active project is B and a role step runs for a ticket stamped to B
- **THEN** the session opens at B's folder and drafts, proof/diff checks, and lifecycle operations address B

#### Scenario: Reactivated project resumes its work
- **WHEN** the operator activates project A again
- **THEN** reconcile considers A's non-terminal tickets again and their triggers, sessions, and code work address A
