# AGENTS.md — unicron

## Project

Rust binary crate (`edition = "2024"`), version 0.1.0. Currently scaffolded: `src/main.rs` is the default hello-world; no external dependencies in `Cargo.toml` yet.

## Commands

```bash
cargo build        # build
cargo run          # run the binary
cargo test         # run tests
cargo fmt          # format (rustfmt)
cargo clippy       # lint
```

No test suite exists yet — add `cargo test` coverage alongside new code.

## Structure

- `src/` — crate source (single `main.rs` for now)
- `openspec/` — spec-driven development (OpenSpec)
  - `specs/` — current capabilities, one spec per feature
  - `changes/` — active change proposals; `changes/archive/` for completed ones
  - `config.yaml` — OpenSpec config; add project context/rules here as the project matures
- `.opencode/` — OpenCode commands (`/opsx-*`) and skills for the OpenSpec workflow

## Workflow

Development follows OpenSpec (spec-driven): propose → apply → sync → archive.

**Every change MUST go through the full change lifecycle — no exceptions:**

1. Its own branch or worktree — never commit change work directly to `main`
2. An OpenSpec proposal (`/opsx-propose`) — planning artifacts complete before implementation
3. Apply (`/opsx-apply`) — implementation with tests
4. Archive (`/opsx-archive`) — specs synced into `openspec/specs/` and the change archived
5. A pull request — change work reaches `main` only through a reviewed PR

- Use the OpenCode commands `/opsx-propose`, `/opsx-apply`, `/opsx-sync`, `/opsx-archive`, `/opsx-update`, `/opsx-explore` for that workflow.
- Non-trivial work starts as a proposal in `openspec/changes/<change-id>/` before implementation.
- Don't watch pull requests: never arm a PR watcher or leave one running. Check a PR's state on demand, when work actually depends on the outcome.

## Conventions

- Keep `openspec/config.yaml`'s `context:` block updated with tech stack and domain decisions as they are made.
- `.codegraph/` and `/target` are local-only and gitignored.
