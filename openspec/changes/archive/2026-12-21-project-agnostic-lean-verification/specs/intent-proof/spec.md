# Spec Delta

## ADDED Requirements

### Requirement: Lean verification is project-agnostic

Intent proof verification SHALL run for any project root accepted by the
dedicated verifier service regardless of the project's language, build
tooling, or absence of Lean. The verifier service SHALL provide its own Lean
toolchain and the embedded `Unicron.Intent` library plus generated
`UnicronGenerated` module from Unicron rather than requiring the project to
install Lean or carry Unicron Lean files.

#### Scenario: Project without Lean toolchain verifies

- **WHEN** intent proof verification runs against a project whose files do
  not include Lean or any Unicron Lean modules
- **THEN** the verifier service uses its own Lean toolchain and embedded
  `Unicron.Intent` library to compile the authored proof and generated checker
  against that project's actual artifacts

#### Scenario: Same verification works for any project root

- **WHEN** valid intent proof artifacts exist under a ticket's project root,
  whatever the project's stack
- **THEN** verification runs against that project root without project-specific
  Lean configuration
