# Design

## Context

`SystemProjectBootstrapper::ensure` initializes missing Git metadata with
`git init`. With Git's default configuration the initial branch depends on
`init.defaultBranch` (historically `master`), so new factory projects could
start on `master`.

## Decision

Pass `-b main` to `git init` (`git init -b main`). This explicitly names the
initial branch on supported Git versions without depending on user or system
configuration. Existing repositories are untouched because bootstrap only runs
`git init` when `.git` is absent.

## Risks / Trade-offs

- Git versions older than 2.28 do not support `git init -b`; the factory
  toolchain ships modern Git.
