<!--
Checklist from AGENTS.md's change lifecycle. Every change lands through a
reviewed PR — nothing merges to main directly.
-->

## Change lifecycle

- [ ] The work has its own branch or worktree (nothing was committed directly to `main`)
- [ ] An OpenSpec proposal covers the change (`openspec/changes/<change-id>/`)
- [ ] The OpenSpec change is archived and its spec deltas are synced to `openspec/specs/` (mark `skip_specs: true` in `.openspec.yaml` if there are no spec deltas)
- [ ] Tests are green (`cargo fmt --check && cargo clippy --workspace --all-targets && cargo test --workspace`; the compose e2e for dashboard-facing behavior)

## What

<!-- What changes and why. Link the OpenSpec change id if there is one. -->

## Verification

<!-- How the change was proven: unit/integration tests, live checks, e2e. -->
