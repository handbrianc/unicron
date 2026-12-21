# Tasks: project-agnostic-lean-verification

## 1. OpenSpec planning

- [x] 1.1 Create change branch `change/project-agnostic-lean-verification` and
  OpenSpec change `project-agnostic-lean-verification`
- [x] 1.2 Write proposal, capability spec deltas, design, and these tasks

## 2. Verifier prompt guidance and tests

- [x] 2.1 Add project-agnostic Lean verification guidance to the verifier task
  prompt: Unicron supplies Lean and the Unicron Lean modules for any project;
  do not search the project or toolchain for them and do not run Lean itself
- [x] 2.2 Add prompt tests asserting the guidance appears in every verifier
  prompt and is absent from planner, implementer, and gatekeeper prompts

## 3. Project-path-agnostic Compose configuration

- [x] 3.1 Interpolate `UNICRON_PROJECTS_HOST_PATH` (default named volume
  `projects`) and `UNICRON_PROJECTS_ROOT` (default `/projects`) in
  `docker-compose.yml` for the app and lean-verifier projects mounts
- [x] 3.2 Derive the lean verifier's `UNICRON_LEAN_VERIFIER_ROOTS` and
  read-only mount target from the same `UNICRON_PROJECTS_ROOT` value
- [x] 3.3 Document host bind mounting and matching host/container paths via
  `.env` in `README.md`, and update the OpenSpec context
- [x] 3.4 Validate `docker compose config` with defaults, an absolute host
  path, a relative host path, and a custom root path

## 4. Docs, validation, and archive

- [x] 4.1 Update `README.md`, `openspec/config.yaml`, and sync specs via
  archive
- [x] 4.2 Run `cargo fmt --all -- --check`, workspace clippy,
  `cargo test --workspace`, `openspec validate --all --strict`
- [x] 4.3 Archive the change, commit, push, and open a PR
