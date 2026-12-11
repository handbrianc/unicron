# Proposal: planner-model-config

## Why

The Compose stack cannot run the planner out of the box: the image bakes
`opencode/grok-code` as the instance default model, but that model is no longer
in the catalog of the OpenCode CLI the image ships, so every planner session
dies at startup with `ModelUnavailableError` and the ticket silently sticks in
`idea` (observed live on 2026-12-10). The same retired model is also the
built-in fallback constant and the `unicron init` template default, and the
only way to change it is editing files inside the image or rebuilding. A
deployment needs to set the model without a rebuild.

## What Changes

- New environment override `UNICRON_DEFAULT_MODEL`: it beats
  `[defaults].model` in `unicron.toml`, which beats the built-in default —
  the established "environment beats file beats built-in" layering. An empty
  value means unset, like every other environment override.
- The built-in default model, the `unicron init` template, and the
  Dockerfile's baked `/app/unicron.toml` move from the retired
  `opencode/grok-code` to `opencode/deepseek-v4.1-flash-free` — a model in the
  shipped OpenCode v2 catalog that runs without credentials (verified live in
  the Compose stack: the planner drafted a complete proposal with it).
- `docker-compose.yml`'s `app` service sets `UNICRON_DEFAULT_MODEL`
  (overridable via `.env`), so `docker compose up` yields a working planner
  with no rebuild and no auth setup.
- `unicron config check` provenance covers the default model: it reports
  whether the effective model came from the environment, the file, or the
  built-in default.
- The runner's step protocol survives the current OpenCode behavior where
  the prompt response returns before the run finishes (observed live during
  the proof): the runner waits for the session to report idle — bounded,
  with a delivery-timeout fall-through — before reading the verdict from
  the transcript. The reconcile loop holds a ticket's work trigger while
  the role's step is in flight, so a multi-minute step no longer piles up
  duplicate triggers (also observed live during the proof).
- The e2e stub flow is untouched: the stub ignores the requested model
  (echoes `stub-model`), and `e2e-app` keeps its baked configuration.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `factory-configuration` — adds the requirement that the instance default
  model is deployment-configurable (`UNICRON_DEFAULT_MODEL`) with provenance
  reporting, and that the Compose stack runs the planner out of the box.
- `agent-orchestration` — adds the requirement that a step waits for the
  agent run to finish (completion poll with a bounded wait) before reading
  its verdict from the transcript.

## Impact

- `crates/config/src/config.rs`: the `UNICRON_DEFAULT_MODEL` override in the
  env-override pass, the `DEFAULT_MODEL` constant, the `unicron init`
  template and its test fixtures, provenance plumbing for the model.
- `crates/cli` (or wherever `config check` renders provenance): report the
  model's source alongside the endpoints'.
- `Dockerfile`: the baked model line. `docker-compose.yml`: the `app`
  service's environment.
- No API, wire, or schema changes: session spawn already passes a model
  string; only its resolution changes.
- Out of scope: startup-time validation of the model against OpenCode's live
  catalog (a stale model still fails at session spawn, as today); the
  failed-step retry/escalation gap for genuinely failed steps (separate
  change candidate — the instant-empty-transcript cause of `idea`-stuck
  tickets found by the live proof is fixed in this change instead); the
  baked `[orchestration] failure_threshold` value for real deployments.
