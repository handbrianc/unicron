# Proposal

## Why

Project bootstrap ran bare `git init`, which leaves Git's default initial
branch as `master` when `init.defaultBranch` is unset. Factory projects should
start on `main` so branch naming matches the repository's own workflow.

## What Changes

- Run `git init -b main` during project bootstrap instead of bare `git init`.
- State that bootstrapped projects initialize Git on the `main` branch in the
  factory-configuration specification.
- Cover the invoked Git arguments in the bootstrap test.

Non-goals: migrating existing projects that already use another branch.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `factory-configuration`: bootstrapped projects initialize Git on the `main`
  branch.

## Impact

- `crates/server/src/bootstrap.rs`: bootstrap Git initialization and test.
