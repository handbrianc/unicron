# factory-configuration Delta

## ADDED Requirements

### Requirement: CodeGraph index is built before MCP exposure

Bootstrap SHALL complete the CodeGraph index (`codegraph init --yes`) before
writing the project's CodeGraph MCP configuration or registering the
`oh-my-opencode-slim` plugin, so OpenCode's config watcher cannot spawn the
CodeGraph MCP server while the initial index is still building.

#### Scenario: Project creation builds the index before OpenCode connects the MCP server
- **WHEN** a new project is created on the projects root
- **THEN** `codegraph init --yes` runs while the project has no CodeGraph MCP entry in its OpenCode config, and only after the index completes are the MCP entry and plugin registered
