# Tasks: opencode-ignore-and-lifecycle

## 1. Ignore files

- [x] 1.1 `.gitignore`: add `.opencode/`
- [x] 1.2 `.dockerignore`: add `.opencode/`
- [x] 1.3 Verify `git status` no longer lists `.opencode/agents/` and
  `git ls-files .opencode` still lists the tracked opsx commands and skills

## 2. PR template

- [x] 2.1 `.github/pull_request_template.md`: lifecycle checklist (own
  branch/worktree; OpenSpec proposal linked or `skip_specs` tooling note;
  tests green)

## 3. Verification

- [x] 3.1 `openspec validate --changes` passes; commit and open the PR
