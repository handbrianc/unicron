# Design

## Context

`.opencode/` mixes two kinds of content: tracked workflow assets the repo
intentionally carries (`.opencode/commands/opsx-*.md`, the OpenSpec skills)
and untracked runtime artifacts (`unicron init` writes `.opencode/agents/`;
OpenCode keeps per-project state there). Git ignores only affect untracked
files, so one pattern covers the artifacts without touching the assets.

## Goals / Non-Goals

**Goals:**

- Untracked `.opencode/` artifacts disappear from `git status` and cannot be
  swept into commits by `git add .`.
- The change lifecycle is in front of every PR author at PR-creation time.

**Non-Goals:**

- No untracking of the tracked `opsx-*` commands / skills (the OpenSpec
  workflow depends on them being in the repo).
- No GitHub branch protection / CI setup — repo settings, not files; can
  follow later if wanted.
- No README changes (PR #3 is concurrently editing it; avoid merge churn).

## Decisions

### D1 — One pattern, both ignore files

`.opencode/` in `.gitignore` and `.dockerignore` (the repo's only ignore
files). Tracked files stay tracked; new untracked content under the tree is
ignored recursively.

### D2 — The checklist lives in the PR template

`.github/pull_request_template.md` mirrors AGENTS.md's lifecycle as three
checkboxes (own branch/worktree; OpenSpec proposal linked or `skip_specs`
tooling note; tests green). AGENTS.md stays the canonical rule text; the
template is the reminder at the moment of merge.

## Risks / Trade-offs

- A future intentional file under `.opencode/` needs `git add -f` or a
  negated pattern — accepted; the tree is runtime state by default.
- The template is advisory (no CI to enforce it) until branch protection or
  a workflow lands.
