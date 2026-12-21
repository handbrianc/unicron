# factory-configuration Delta

## ADDED Requirements

### Requirement: Application project toolchains stay outside the Unicron image

The Unicron Compose runtime image SHALL remain stack-agnostic: it SHALL NOT
install language-specific SDKs or build toolchains for factory application
projects (for example JDK, Maven, Node.js, Python, or Go). It SHALL carry only
Unicron's own runtime, the OpenCode CLI, and Unicron's own bootstrap and
verification tooling. Application build and test commands SHALL execute in
whichever OpenCode server runs the session, so a project's toolchain SHALL be
provided by either the host running OpenCode or the project's own Docker image
(or both).

#### Scenario: App image omits application stacks

- **WHEN** the Compose app image is built
- **THEN** it contains Unicron's runtime and bootstrap/verifier tooling but does not install application-project SDKs such as JDK or Maven

#### Scenario: Compose pointer can target an external execution environment

- **WHEN** the operator sets `OPENCODE_BASE_URL` for the Compose app service
- **THEN** Unicron uses that OpenCode server for sessions and resolves the host via `host.docker.internal`, allowing the project toolchain to live on the host or in the project's own image rather than in Unicron's image
