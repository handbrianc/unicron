# Design

## Context

The bootstrap service already detects five markers and backfills only missing
pieces in dependency order (`git init`, OpenSpec init, OpenCode `/init` for
`AGENTS.md`, CodeGraph setup/index). The new request requires that the project
under work also have `oh-my-opencode-slim` added if it is not yet present.

OpenCode v2 reads project plugin declarations from `plugins` (current schema)
and the deprecated `plugin` array in project `opencode.json`/`opencode.jsonc`
(or `.opencode/opencode.json[c]`). OpenCode installs configured npm package
plugins into its cache and loads them when the project location boots. The
Docker image already ships Node/npm and OpenCode v2.6.4; no extra image
package is required for npm plugin resolution.

## Decisions

### D1 - Marker and order

Add a sixth marker, `has_oh_my_opencode_slim_marker(project)`, true when any of
the project's applicable OpenCode configs (`opencode.json`, `opencode.jsonc`,
`.opencode/opencode.json`, `.opencode/opencode.jsonc`) declares
`oh-my-opencode-slim` in `plugins` or legacy `plugin`. Entries match the bare
package name, `oh-my-opencode-slim@<version>`, object-form `{package: ...}`,
or a local path whose final component is `oh-my-opencode-slim`.

`BootstrapStep::OhMyOpencodeSlim` runs after CodeGraph setup (which creates or
updates the root config) and before CodeGraph index, so the root config exists
and later steps don't overwrite the merge. `project_is_bootstrapped` includes
the marker, which extends every existing gate/backfill path for free.

### D2 - Merge existing config safely

`ensure_oh_my_opencode_slim_config` picks the existing root config
(`opencode.jsonc` then `opencode.json`; JSONC preferred like CodeGraph) and
creates a minimal `opencode.jsonc` with schema + plugins when neither exists.
It parses strict JSON or JSONC (small comment/trailing-comma stripper around
`serde_json::from_str`), verifies the root is an object, appends the plugin to
an existing `plugins` array, creates `plugins` if absent, and errors without
writing if `plugins` is not an array or the document is invalid. Existing
settings and plugin entries are preserved; comments are not retained when the
file is rewritten. Tests cover legacy/deprecated detection, object/versioned
entries, preservation, idempotence, and parse failure.

### D3 - Fixtures, docs, tests

Test doubles and e2e marker seeding add `"plugins": ["oh-my-opencode-slim"]` to
their seeded `opencode.jsonc` so in-memory/compose harnesses remain
pre-bootstrapped without invoking the plugin step. README and
`openspec/config.yaml` describe the plugin registration and automatic package
load. Specs update the factory-configuration requirements to include the
plugin setup, explicit addition/preservation scenarios, and invalid-config
refusal.
