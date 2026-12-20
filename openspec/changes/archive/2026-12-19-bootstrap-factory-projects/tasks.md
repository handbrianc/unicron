# Tasks: bootstrap-factory-projects

## 1. OpenSpec planning

- [x] 1.1 Create change branch `change/bootstrap-factory-projects` and
  OpenSpec change `2026-12-19-bootstrap-factory-projects`
- [x] 1.2 Write proposal, capability spec deltas, design, and these tasks;
  validate with `openspec validate 2026-12-19-bootstrap-factory-projects --strict`

## 2. OpenCode client command support

- [x] 2.1 Add `RunCommandRequest` type and `OpenCodeClient::run_command`
  (`POST /api/session/{id}/command`) with wiremock test
- [x] 2.2 Extend stub OpenCode with the command endpoint: `/init` creates
  project `AGENTS.md` in the session location directory and moves the session
  idle/succeeded

## 3. Project bootstrap service

- [x] 3.1 Add `crates/server/src/bootstrap.rs`: markers, `ProjectBootstrapper`
  trait, `SystemProjectBootstrapper` (git init, openspec init, OpenCode
  `/init`, codegraph install, codegraph init), model parsing, timeouts, errors
- [x] 3.2 Add unit tests with fake tool scripts and fake OpenCode server:
  order, idempotence, partial backfill preserving AGENTS, failure reporting,
  `/init` completion and AGENTS verification

## 4. Server wiring and gates

- [x] 4.1 Inject bootstrapper + bootstrap lock into `AppServices`; wire
  `SystemProjectBootstrapper` in `real::start` and `AppServices::in_memory`
- [x] 4.2 `create_project`: bootstrap before bind/persist, rollback on failure
- [x] 4.3 `create_ticket`, `open_session`, status-transition `save_and_publish`:
  backfill/refuse before ticket work
- [x] 4.4 `real::start`: boot backfill for bound and existing ticket projects;
  `reconcile_once`: skip trigger when bootstrap fails
- [x] 4.5 Orchestrator `WorkGate` in `RunnerOptions`/`process_trigger`; server
  implements it for `AppServices`; test refusal skips session and mutation
- [x] 4.6 CLI `unicron init`: bootstrap the project too

## 5. Images, e2e, docs and tests

- [x] 5.1 `Dockerfile`: install Node/npm + pinned openspec and codegraph
  packages, verifying versions at build
- [x] 5.2 API/orchestrator tests: project creation bootstrap call, rollback on
  failure, existing project backfill before ticket creation, open-session
  refusal, reconcile refusal; update existing test harnesses with test double
- [x] 5.3 E2E fixture setups seed bootstrap markers in copied fixture dirs;
  compose app mount writable; `.gitignore` for `.factory`
- [x] 5.4 Update `README.md`, `openspec/config.yaml`, and specs

## 6. Verification and archive

- [x] 6.1 Run `cargo fmt --all --check`, `cargo clippy --workspace --all-targets`,
  hydrate clippy, `cargo test --workspace`, `openspec validate --all --strict`
- [x] 6.2 Archive the change, commit, push, and open a PR
