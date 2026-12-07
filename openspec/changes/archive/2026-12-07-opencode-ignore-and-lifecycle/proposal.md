# Proposal

## Why

The repo root accumulates untracked OpenCode artifacts (`.opencode/agents/`,
session state) that clutter `git status` and risk accidental commits, and the
change lifecycle — its own branch or worktree, an OpenSpec proposal, a pull
request to merge — exists only in `AGENTS.md`, so nothing reminds a PR author
of it at the moment they open one.

## What Changes

- `.opencode/` is listed in every ignore file (`.gitignore`,
  `.dockerignore`): untracked OpenCode artifacts stop showing up and can no
  longer be swept into commits by accident. Files already tracked under
  `.opencode/` (the `opsx-*` commands and the OpenSpec workflow skills) stay
  tracked — ignore patterns never untrack.
- A pull-request template (`.github/pull_request_template.md`) carries the
  lifecycle as a checklist every new PR starts from: own branch/worktree,
  OpenSpec proposal linked (or `skip_specs` tooling change noted), tests
  green.
- `AGENTS.md`'s workflow gains the no-watching clause: PRs are never armed
  with a watcher — their state is checked on demand, when work depends on
  the outcome.

## Capabilities

### New Capabilities

- (none)

### Modified Capabilities

- (none)

## Impact

- `.gitignore`, `.dockerignore` — one pattern each (`.opencode/`).
- `.github/pull_request_template.md` — new.
- `AGENTS.md` — one workflow bullet (no PR watching).
- No product code, no specs delta (`skip_specs: true`), no dependency or
  behavior change; `openspec/` workflow files under `.opencode/` remain
  tracked and functional.
