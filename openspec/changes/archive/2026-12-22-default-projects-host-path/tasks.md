# Tasks: default-projects-host-path

## 1. OpenSpec planning

- [x] 1.1 Create change branch `change/default-projects-host-path` and
  OpenSpec change `default-projects-host-path`
- [x] 1.2 Write proposal, capability spec delta, design, and these tasks

## 2. Compose and documentation

- [x] 2.1 Change the `app` and `lean-verifier` projects mount defaults in
  `docker-compose.yml` from the named volume `projects` to `~/project` while
  keeping `UNICRON_PROJECTS_HOST_PATH` as the override, and update the nearby
  comments
- [x] 2.2 Update `README.md` (Quickstart and Project toolchains) to document
  the `~/project` default, the env override, and how to keep the named volume
- [x] 2.3 Update `openspec/config.yaml` context notes to describe the new
  default host mount source

## 3. Validation and archive

- [x] 3.1 Validate `docker compose config` with default (unset/empty host
  path resolves to `<home>/project`), an absolute host path, a relative host
  path, a custom container root, and `UNICRON_PROJECTS_HOST_PATH=projects`
  (named volume)
- [x] 3.2 Run `cargo fmt --all -- --check`, workspace clippy, and
  `cargo test --workspace`
- [x] 3.3 Run `openspec validate --all --strict` and archive the change
- [x] 3.4 Commit, push, and open a pull request
