# Proposal

## Why

Unicron currently injects the bestpractices sidecar's `AGENTS.md` and the
whole `vol-22-role-foundations.md` volume into every role prompt, but the rest
of the sidecar library — the volumes whose sections govern the actual work —
never reaches the agent. The sidecar's own agent protocol (Vol 0 §7.1 and
`AGENTS.md`) requires an agent to map the task at intake to the relevant
volumes and load them before planning. Without a way to select and read those
sections, role prompts are either blind to task-relevant guardrails or would
need to preload the entire ~1.2 MB library just in case.

## What Changes

- Parse the bestpractices sidecar's Markdown documents into selectable
  sections (levels 1-2 headings with their nested text and stable ids) and
  expose a compact catalog of available sections alongside the existing role
  guidance.
- Before a role's task prompt, run a section-selection turn in the same
  session: the role agent receives the ticket task context and the section
  catalog and answers with a `unicron-sections:` line naming the sections
  necessary for the ticket being worked.
- Resolve the selected ids against the loaded sidecar library, read those
  full sections into context, and include them in the task prompt before the
  step is performed. Empty selections (`unicron-sections: none`) are valid;
  unknown ids are ignored; a malformed or missing selection fails the step.
- Wire the loaded library through `load_sidecar` into `RunnerOptions` and the
  persisted stack, and keep the existing shared role guidance baseline.
- Update the stub OpenCode server for the selection turn and add unit and
  integration coverage across config, orchestrator, and server crates.

## Capabilities

### New Capabilities

### Modified Capabilities

- `factory-configuration`: the sidecar loader now parses its Markdown
  documents into a section catalog with stable ids and section text for
  task-scoped loading.
- `agent-orchestration`: a role step first asks the role agent to determine
  the bestpractices sections necessary for the ticket and injects those
  sections into the task prompt before the step runs.

## Impact

- `crates/config`: sidecar section parsing/library types and `load_sidecar`;
  exports and tests.
- `crates/orchestrator`: selection prompt, selection marker parser, runner
  wiring into `RunnerOptions`, task prompt section rendering, tests.
- `crates/server`: load the sidecar library into `RunnerOptions`; update the
  stub OpenCode server to answer the selection turn.
- `openspec/config.yaml` implemented-baseline note; README reference to
  task-scoped bestpractices loading.
