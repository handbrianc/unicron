# Proposal

## Why

Factory projects are bootstrapped before ticket work with git, an initialized
OpenSpec workspace, CodeGraph and a project-specific `AGENTS.md`, but they do
not carry the `oh-my-opencode-slim` agent orchestration plugin. A project
under work therefore starts without that plugin unless someone adds it
manually, and existing projects backfilled by unicron would likewise miss it.

## What Changes

- Extend project bootstrap with an `oh-my-opencode-slim` plugin step: when a
  project's OpenCode configuration does not register the plugin (in
  `plugins` or the deprecated `plugin` array, at the project root or under
  `.opencode/`), unicron merges `"oh-my-opencode-slim"` into the project's
  OpenCode config while preserving existing settings. Existing project config
  is preferred (`opencode.jsonc`, then `opencode.json`); a new
  `opencode.jsonc` is created only when none exists.
- Treat the plugin registration as a bootstrap marker included in
  `project_is_bootstrapped`, so newly created projects receive it before
  binding and existing projects (bound or holding tickets) are backfilled
  before ticket creation, session opening, status transitions, reconcile
  re-derivation, and role steps. `unicron init` bootstraps it too.
- OpenCode installs the registered plugin package from npm into its cache when
  the project location loads; projects need no manual npm step.
- Update bootstrap unit tests, CLI/e2e fixture marker seeding, README,
  `openspec/config.yaml`, and factory-configuration specs.

## Capabilities

### New Capabilities

### Modified Capabilities

- `factory-configuration`: project creation, project-content allowlist, and
  bootstrap markers now include registration of the `oh-my-opencode-slim`
  OpenCode plugin; backfill adds it only when missing and preserves existing
  configuration.

## Impact

- `crates/server/src/bootstrap.rs`: `BootstrapStep::OhMyOpencodeSlim`, plugin
  marker detection, JSONC-tolerant config merge, tests.
- `src/cli.rs`, `e2e/global-setup.ts`, `e2e/compose-global-setup.ts`: marker
  seeding includes the plugin registration.
- `README.md`, `openspec/config.yaml`, `openspec/specs/factory-configuration/spec.md`.
