# Proposal

## Why

The completed Pong factory run (`create-the-game-of-pong`) exposed avoidable
cost and misleading verification evidence. Runtime LLM selection spent 19m18s
rebuilding eight role memories totalling ~3.78MB, with 62.8% of kept characters
duplicated across roles and 36.5% of kept pieces marked `n/a`; per-piece
attestation produced 1,146 lines, 95.5% of all final assistant text, while only
one explicit guardrail id appeared in deliverables. At the same time, a
non-dashboard static browser game reached `done` with `e2e.passed=true` derived
from a fake-DOM Node test while real browser smoke stayed outstanding, the
gatekeeper burned ~30 minutes on speculative host tool installs, three roles
rewrote the same surfaces, and the Lean proof verified only generated
metadata/evidence bindings, not game behavior.

## What Changes

- Replace runtime document/piece selection with deterministic curated role
  bundles published by the bestpractices sidecar: one shared universal base
  plus per-role overlays, resolved by exact piece id with hard bundle caps.
  Unicron stores one project base memory and compact role overlays, removes
  the two LLM selection turns and selection-model switching, and materializes
  a local-only lookup library for on-demand reading of other pieces.
- Replace per-piece attestation with a compact compliance report: at most a
  small bounded set of applied/waived guardrails with concrete evidence.
  Validate attestation ids against the kept set and surface unknown ids in the
  audit and drill-down instead of only logging a warning.
- Add a canonical environment preflight artifact shared across roles: planner
  records probed executables/versions/outputs, gatekeeper and later roles
  consume it instead of re-deriving environment facts, and host installation
  requests are limited to exact missing executable names with known package
  mappings; non-executable capability/target names (for example
  `wasm32-unknown-unknown`) are rejected as install requests.
- Make browser verification honest. The verification plan declares
  `browser_facing`; test results separate `host_e2e` (Node/fake-DOM harnesses)
  from `e2e` (real browser E2E), and browser-facing tickets cannot mark browser
  E2E inapplicable. A browser-facing ticket reaches `done` only with executed
  browser E2E evidence or a recorded human browser-smoke sign-off/waiver;
  outstanding manual smoke blocks completion.
- Define non-overlapping role ownership: planner tasks name one owner role;
  implementer owns core/backend/integration, frontend engineer owns browser
  UI/accessibility/UI tests, and technical writer owns README/API/runbooks and
  manual-smoke documentation. Roles stop rewriting another owner's surface.
- Label the Lean intent proof honestly as an evidence/metadata binding proof
  (manifest claims, artifact digests, suite records), not a behavioral proof.
- Add `tee` and `diff` to the runtime image's basic verification utilities,
  and tighten operating-rule/reread guidance so agents do not dump large files
  or re-read guardrails already in the prompt.

## Capabilities

### New Capabilities

- `environment-preflight`: canonical project execution-environment probe
  artifact, command/version evidence, shared consumption by roles, and
  install-request validation against probed missing executables.

### Modified Capabilities

- `agent-orchestration`: deterministic bundle-backed memory flow without
  selection turns/model switches; compact attestation protocol; environment
  preflight consumption; non-overlapping role ownership and asks; retry prompt
  economy; proof-label wording; updated audit fields.
- `factory-configuration`: sidecar bundle manifest parsing and validation,
  shared base/role memory limits, local lookup library, retired selection-model
  behavior, and runtime image utilities (`tee`, `diff`).
- `host-tool-provisioning`: install requests require preflight-confirmed
  missing executables and known package mappings; capability/target names are
  refused instead of treated as packages. Identified missing host tools are
  summarized in one approval-gated blocked list requesting permission to
  install them on the host, with manual guidance for unmapped executables.
- `intent-proof`: proof semantics, prompts, spec language, and UI labels state
  that verification binds manifest metadata, artifact digests, and suite
  records rather than proving behavior.
- `kanban-board`: drill-down renders browser verification state, environment
  preflight/blocker summary, compact attestation results with unknown ids, and
  evidence-binding proof labels.
- `project-memory`: schema 2 shared base memory plus role overlays, atomic
  deterministic bundle builds, size caps, validation, and local lookup
  materialization.
- `ticket-management`: `browser_facing` verification-plan declaration,
  separated host/browser E2E results, browser manual sign-off/waiver gate,
  preflight DoR input, and proof labeling.

## Impact

- `crates/config`: sidecar bundle manifest loader/validator, library piece
  lookup, base/role memory rendering and schema 2 metadata, bundle caps,
  deprecated `selection_model` handling.
- `crates/core`: audit fields for bundles/compact attestations/unknown ids,
  `browser_facing` plan field, separated host/browser E2E results, browser
  manual verification/waiver state, environment preflight gate input, proof
  label, and migration `0011` for nullable JSONB ticket inputs (plus sqlx
  offline cache updates).
- `crates/orchestrator`: deterministic memory build/reuse flow, compact
  attestation parser, preflight-aware gatekeeper/other asks, role ownership
  prompts, retry context/prompt economy, updated stub gateway and tests.
- `crates/server`: preflight artifact reading/attachment, browser waiver API
  and DTOs, board drill-down rendering, lifecycle/browser-verification checks,
  stub OpenCode prompts/fixtures, API/e2e tests.
- `Dockerfile`: ship `tee` and `diff` in the single runtime image and update
  image-content tests/README.
- External dependency: the bestpractices sidecar repository supplies the
  bundle manifest (universal base and role overlays) per the loader contract;
  Unicron does not copy or maintain a divergent guardrail corpus.
- Documentation/specs: `README.md`, `openspec/config.yaml`, affected capability
  specs, and the sidecar manifest contract. No project application code is
  changed by this proposal.
