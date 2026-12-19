# Proposal

## Why

The bestpractices sidecar's root `AGENTS.md` is contributor guidance for the
bestpractices repository itself (project overview, Markdown conventions,
OpenSpec workflow, verification). Unicron currently treats that file and the
role-foundations volume as fixed baseline instructions and prepends them to
every role's task prompt. That leaks bestpractices' repository rules into the
projects under implementation and verification — and because those rules
closely resemble unicron's own `AGENTS.md`, agents also appear to follow
unicron's repository guidance.

The fixed baseline also bypasses the task-scoped bestpractices flow: role
agents receive generic role-foundations text and repository guidance instead
of evaluating which documents and pieces are actually relevant to their role
and the ticket. Separately, a locally spawned OpenCode server inherits the
caller's working directory, which can expose a repository's `AGENTS.md` as
ambient instructions.

## What Changes

- Stop loading the sidecar root `AGENTS.md` and stop injecting any fixed
  sidecar baseline (including the role-foundations volume) into role prompts.
- Index every Markdown document under the sidecar's `src/` directory —
  including the role-foundations volume — as selectable documents and pieces
  in the existing two-stage selection flow.
- Remove the baseline `instructions` path from the runner options and task
  prompt: bestpractices text reaches an agent prompt only through pieces the
  agent selected as relevant to its role and the ticket.
- Make the document- and piece-selection prompts explicitly direct the agent
  to evaluate relevance to its role and the task being worked.
- Spawn a locally provisioned OpenCode server in a neutral, empty working
  directory so the unicron checkout's `AGENTS.md` is not discovered as
  ambient guidance; project guidance still comes from each session's project
  directory.
- Update the sidecar loader/runner tests, README, `openspec/config.yaml`
  baseline notes, and specs.

## Capabilities

### New Capabilities

### Modified Capabilities

- `factory-configuration`: the sidecar loader indexes all `src/` documents
  including role foundations as selectable content, does not read or inject
  the sidecar repository `AGENTS.md`, and removes the fixed baseline role
  guidance; a spawned OpenCode server runs from a neutral working directory.
- `agent-orchestration`: role steps deliver bestpractices content to the task
  prompt only from agent-selected documents and pieces; no sidecar
  `AGENTS.md` or fixed baseline text is injected, and selection turns direct
  the agent to evaluate relevance to its role and ticket.

## Impact

- `crates/config/src/sidecar.rs`, `crates/config/src/lib.rs`: sidecar context
  carries only the library; all `src/` documents indexed; root `AGENTS.md`
  never read.
- `crates/orchestrator/src/runner.rs`, `crates/server/src/real.rs`: remove
  baseline instruction injection and the runner `instructions` field.
- `crates/config/src/opencode.rs`: neutral working directory for the spawned
  OpenCode server.
- Tests, `README.md`, `openspec/config.yaml`, specs.
