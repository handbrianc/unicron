# Proposal

## Why

The last end-to-end HelloWorld run completed correctly, but its transcripts
showed avoidable token and latency overhead. Across four role sessions it
processed ~2.95M tokens (89.4% cache reads), generated 42,155 reasoning tokens
against 19,257 output tokens, and spent 17.9% of model-turn time on two
tool-free bestpractices selection turns per role. Raw reasoning accounted for
94.4% of persisted transcript characters, gatekeeper/implementer task prompts
received 45–47k characters of selected guidance for a tiny Java CLI, and agents
spent tool calls rediscovering available utilities and dependency versions.
These costs recur on every ticket while the quality of the resulting work —
gates, tests, proof verification, and final summaries — was high and must not
regress.

## What Changes

- **Budgeted, sized bestpractices context**: piece catalogs show each piece's
  character size and the prompt states an operator-tunable character budget;
  resolved pieces are applied in selection order up to the budget, with
  over-budget pieces omitted with a warning.
- **Role model variants and selection model**: model references accept an
  optional `#variant` (OpenCode V2 model variants), and configuration supports
  an optional selection model per instance/role; the runner switches the
  session model to it for tool-free document/piece selection turns and restores
  the task model before the task prompt.
- **Token-economical prompts**: selection prompts ask for only the marker line
  ordered by necessity; task prompts avoid repeating ticket artifacts already
  delivered in the selection turns; duplicated `design.md`/current-state
  context is included once; task prompts add concise operating rules (decide
  once from pinned context, pin versions in design, no speculative probing,
  use pinned versions instead of researching latest, scope CodeGraph use to
  non-trivial/lookup cases with direct-read fallback, prefer simple
  byte-comparison tools).
- **Planner pins versions**: planner prompts require `design.md` to record
  exact pinned versions of direct dependencies, build/test plugins, and named
  toolchain commands, or the exact project-provided resolution rule.
- **Leaner persisted transcripts**: the transcript mirror persists assistant
  text and run markers, not raw reasoning (`speaker = "reasoning"`); live
  transcripts continue to show reasoning from OpenCode, and mirrored fallback
  responses omit raw reasoning entries.
- **Verification/tooling ergonomics**: the `app` image adds standard
  non-SDK utilities (`uname`, `cmp`, `od`, `base64`) to eliminate the missing
  `uname` warning and enable byte checks; role agent definitions deny unused
  media/browser/subagent/question capabilities where OpenCode supports it.
- **Measurable validation**: tests cover budget enforcement, variant parsing,
  model switching, prompt deduplication, transcript mirroring, and image
  applets; the apply run re-measures a HelloWorld ticket against the recorded
  baseline for tokens, reasoning share, cache reads, and wall time while
  preserving all gates and proof verification.

## Capabilities

### New Capabilities

### Modified Capabilities

- `agent-orchestration`: bestpractices selection uses sized catalogs with a
  character budget and optional selection-model switching; role task prompts
  deduplicate context and add token-economical operating rules; planner pins
  versions for downstream roles.
- `factory-configuration`: sidecar piece catalogs expose piece sizes and a
  configurable budget; model references accept `#variant`; per-instance/role
  selection model configuration resolves and reports provenance.
- `session-linkage`: mirrored transcripts persist assistant text and run
  markers without raw reasoning; live transcripts keep reasoning visibility and
  fallback responses omit reasoning entries.

## Impact

- `crates/config`: sidecar catalog size metadata, budget/bounds parsing,
  model-reference variant validation, selection model resolution/provenance,
  tests; catalog and config documentation.
- `crates/orchestrator`: selection prompt/catalog budget enforcement,
  selection-model switch/restore through the gateway port, prompt
  deduplication/operating rules/planner pinning, transcript mirror reasoning
  filter, tests.
- `crates/opencode-client`: model-reference variant decoding/encoding and
  session model-switch client method, wire tests.
- `crates/server`: gateway/stub model-switch support, transcript fallback
  reasoning filter, role agent definitions permissions, app image utilities,
  API tests and docs.
- `openspec/config.yaml` implemented-baseline notes and README updated after
  apply; existing stored reasoning rows remain readable only through explicit
  raw inspection and are no longer newly mirrored.
