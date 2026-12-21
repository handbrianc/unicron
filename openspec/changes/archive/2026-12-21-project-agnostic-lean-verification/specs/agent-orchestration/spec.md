# Spec Delta

## ADDED Requirements

### Requirement: Verifier prompt explains project-agnostic Lean verification

Every verifier task prompt SHALL state that Lean intent proof verification is
performed by Unicron's dedicated verifier service for any project regardless
of the project's language or toolchain, that the Lean toolchain and the
embedded `Unicron.Intent` library and generated `UnicronGenerated` module are
supplied by Unicron rather than by the project, and that the agent SHALL NOT
search the project or host toolchain for Lean or its modules and SHALL NOT
attempt to run Lean itself.

#### Scenario: Prompt states Lean verification is supplied by Unicron

- **WHEN** the verifier task prompt is built for any ticket in `verifying`
- **THEN** it states that Unicron's verifier service runs Lean verification
  project-agnostically and supplies the Lean toolchain plus the
  `Unicron.Intent` and `UnicronGenerated` modules, which are not project
  dependencies

#### Scenario: Prompt stops Lean toolchain searching

- **WHEN** the verifier task prompt is built for any ticket in `verifying`
- **THEN** it tells the agent not to search the project or host toolchain for
  `lean`, `lake`, `Unicron.Intent`, or `UnicronGenerated`, and not to run Lean
  itself, leaving Lean execution to Unicron after the agent writes its
  artifacts and reports its verdict

#### Scenario: Other roles do not receive Lean verification guidance

- **WHEN** a planner, implementer, or gatekeeper task prompt is built
- **THEN** it does not include the verifier's project-agnostic Lean
  verification guidance
