# Tasks: ensure-host-projects-dir-ownership

## 1. OpenSpec planning

- [x] 1.1 Create change branch `fix/issue-72-host-projects-ownership` and
  OpenSpec change `ensure-host-projects-dir-ownership`
- [x] 1.2 Write proposal, capability spec delta, design, and these tasks

## 2. Implementation and tests

- [x] 2.1 Extend `unicron up` plan resolution in `src/compose.rs` with the host
  projects bind source and resolved runtime owner/group
- [x] 2.2 Create a missing host projects directory with runtime ownership
  before bridge/Compose startup, preserving existing directories and skipping
  the named volume path
- [x] 2.3 Add unit coverage in `src/compose.rs` for configured/default
  ownership resolution, missing-directory creation, existing-directory
  preservation, non-directory refusal, named-volume bypass, and invalid IDs
- [x] 2.4 Add integration coverage in `tests/compose_up.rs` for `unicron up`
  creating a missing default `~/projects` with host ownership

## 3. Documentation and specs

- [x] 3.1 Update `README.md` Quickstart, projects/runtime ownership, and
  startup wrapper sections to document automatic missing-directory creation and
  when manual pre-creation/chown is still needed
- [x] 3.2 Update `docker-compose.yml` projects mount comment and
  `openspec/config.yaml` context notes
- [x] 3.3 Sync the spec delta into `openspec/specs/factory-configuration` and
  archive the change

## 4. Validation and delivery

- [x] 4.1 Run `cargo fmt --all -- --check`, workspace clippy, hydrate wasm
  clippy, and `cargo test --workspace`
- [x] 4.2 Run `openspec validate --all --strict`
- [x] 4.3 Commit, push, open a pull request, address review findings, and close
  issue #72 after merge
