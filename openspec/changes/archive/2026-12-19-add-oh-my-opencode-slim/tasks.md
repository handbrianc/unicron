# Tasks: add-oh-my-opencode-slim

## 1. OpenSpec planning

- [x] 1.1 Create change branch `change/add-oh-my-opencode-slim` and OpenSpec
  change `2026-12-19-add-oh-my-opencode-slim`
- [x] 1.2 Write proposal, capability spec delta, design, and tasks

## 2. Bootstrap implementation

- [x] 2.1 Add `BootstrapStep::OhMyOpencodeSlim` with label and ordering after
  CodeGraph setup
- [x] 2.2 Add plugin marker detection across project OpenCode configs with
  JSONC parsing, supporting `plugins`/`plugin`, versioned, object, and local
  path entries
- [x] 2.3 Add config merge that preserves existing settings and errors on
  invalid config; include marker in `project_is_bootstrapped` and ensure loop
- [x] 2.4 Update top-level module docs and bootstrap tests: order, idempotence,
  preservation, existing marker forms, invalid config

## 3. Fixtures, docs, validation

- [x] 3.1 Update CLI round-trip and e2e fixture marker seeding with
  `"plugins": ["oh-my-opencode-slim"]`
- [x] 3.2 Update README.md and openspec/config.yaml for the plugin setup
- [x] 3.3 Run `cargo fmt --all -- --check`, workspace clippy, hydrate clippy,
  `cargo test --workspace`, `openspec validate --all --strict`
- [x] 3.4 Rebuild/restart the Docker stack and verify `/projects/HelloWorld`
  is backfilled with the plugin config and OpenCode loads it

## 4. Archive and PR

- [x] 4.1 Archive the change, commit, push, and open a PR
