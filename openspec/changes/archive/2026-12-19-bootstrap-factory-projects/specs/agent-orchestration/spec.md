# Spec Delta

## ADDED Requirements

### Requirement: Role steps require a bootstrapped project

Before a role performs a ticket's step, the orchestrator SHALL consult a work
gate that confirms the ticket's project is bootstrapped (git, initialized
OpenSpec, CodeGraph setup/index, and project `AGENTS.md`). When the gate
refuses, the runner SHALL skip the step: it SHALL NOT open an agent session,
send prompts, or record step events for the refused trigger. The trigger is
consumed; the reconcile loop SHALL re-derive work once the project becomes
ready.

#### Scenario: Bootstrapped project proceeds

- **WHEN** a role runner receives a trigger for a ticket whose project is
  bootstrapped
- **THEN** the gate permits the step and the runner opens the session and
  performs the role step as before

#### Scenario: Refused bootstrap skips agent work

- **WHEN** the work gate reports that the ticket's project bootstrap failed or
  is missing required pieces
- **THEN** the runner logs the refusal, consumes the trigger without opening
  a session or sending prompts, and leaves the ticket unmodified so reconcile
  can retry later
