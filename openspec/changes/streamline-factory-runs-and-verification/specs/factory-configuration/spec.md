# factory-configuration Delta

## REMOVED Requirements

### Requirement: Per-role model configuration

**Reason**: Selection-model behavior is retired with the removal of runtime
LLM bestpractices selection; task model assignment, variants, validation, and
fallback rules remain, while legacy selection_model keys are ignored with a
warning instead of driving model switches.

**Migration**: Use the replacement requirement "Per-role task model
configuration" under ADDED Requirements below.

## MODIFIED Requirements

### Requirement: bestpractices sidecar is the single source of guardrails

Configuration SHALL reference the bestpractices sidecar project, agent skills
and tools SHALL load their guidance and guardrails from it, and unicron SHALL
NOT maintain a divergent copy of that guidance. The sidecar's own repository
guidance (`AGENTS.md` at the sidecar root) SHALL NOT be injected into role
sessions, project memory, or copied into projects; bestpractices guidance
SHALL reach an agent only through deterministic project memory built from the
sidecar's bundle manifest under the active project, plus an optional local-only
lookup library read on demand. Project memory and the lookup library are baked
into the active project under `.unicron/` and excluded from its version
control; nothing from the sidecar or the Unicron checkout SHALL be stored in
the Unicron checkout. No LLM document or piece selection turn selects
guardrail content.

#### Scenario: Guardrails loaded from sidecar

- **WHEN** the sidecar is configured and reachable with a valid bundle manifest
- **THEN** its Markdown library is indexed, the role agent builds or reuses its
  deterministic project memory from `bundles.json` under
  `.unicron/memory/`, and only pieces named by the universal and role bundles
  appear as compact guardrails while the local lookup library remains optional
  on-demand reference

#### Scenario: Sidecar repository guidance is not injected

- **WHEN** the sidecar repository contains a root `AGENTS.md` describing that
  repository's own layout, conventions, or workflow
- **THEN** that file is neither read into the library nor injected into role
  prompts, project memory files, or factory projects

#### Scenario: Sidecar unreachable

- **WHEN** the configured sidecar cannot be reached at startup
- **THEN** the instance reports its configuration as incomplete and does not start agents until the sidecar is reachable

### Requirement: Application project toolchains stay outside the Unicron image

The Unicron runtime image SHALL remain stack-agnostic: it SHALL NOT install
language-specific SDKs or build toolchains for factory application projects
(for example JDK, Maven, Python, or Go). It SHALL carry Unicron's own runtime,
the OpenCode CLI, Unicron's own bootstrap and verification tooling (git, the
pinned OpenSpec and CodeGraph CLIs with the bundled Node runtime, and the
pruned Lean runtime), the folded PostgreSQL and NATS services, and
general-purpose non-SDK shell utilities needed by agents to inspect and verify
files (`uname`, `cmp`, `od`, `base64`, `tee`, `diff`), so application build and
test commands execute in whichever OpenCode server runs the session while basic
POSIX verification tooling is always available. A project's language toolchain
SHALL be provided by either the host running OpenCode or the project's own
Docker image (or both).

#### Scenario: App image omits application stacks

- **WHEN** the Unicron runtime image is built
- **THEN** it contains Unicron's runtime and bootstrap/verifier tooling but does not install application-project SDKs such as JDK or Maven, and does not include e2e test fixtures or the stub server

#### Scenario: App image carries basic verification utilities

- **WHEN** the Unicron runtime image is built
- **THEN** `uname`, `cmp`, `od`, `base64`, `tee`, and `diff` are available on
  `PATH` without installing any application SDK

#### Scenario: Compose pointer can target an external execution environment

- **WHEN** the operator sets `OPENCODE_BASE_URL` for the Compose app service
- **THEN** Unicron uses that OpenCode server for sessions and resolves the host via `host.docker.internal`, allowing the project toolchain to live on the host or in the project's own image rather than in Unicron's image

## ADDED Requirements

### Requirement: Per-role task model configuration

Configuration SHALL assign an LLM model to each agent role, and the orchestrator
SHALL invoke each role with its configured model. The factory has sixteen agent
roles: the four existing roles (`planner`, `implementer`, `verifier`,
`gatekeeper`) and the twelve specialist status agents (`ux_researcher`,
`product_designer`, `frontend_engineer`, `data_engineer`, `ai_ml_engineer`,
`platform_engineer`, `security_engineer`, `technical_writer`,
`devops_release_engineer`, `site_reliability_engineer`, `support_engineer`,
`privacy_compliance_engineer`). Model references SHALL have the form
`<provider>/<model>` with an optional `#variant` suffix selecting an OpenCode
V2 model variant. Provider, model id, and variant (when present) SHALL be
non-empty and contain no whitespace; a reference SHALL NOT contain more than
one `#` separator. Selection-model behavior is retired: guardrails are built
deterministically from the sidecar bundle manifest with no LLM selection turns,
so no role session is switched to a separate selection model. Legacy
`selection_model` keys under `[defaults]` or `[roles.<role>]` SHALL remain
parseable but SHALL be ignored; `unicron config check` SHALL warn that each
such key is ignored and name its key and provenance instead of reporting an
effective selection model.

#### Scenario: Role override honored

- **WHEN** configuration assigns a distinct model to the reviewer role
- **THEN** reviewer sessions run with that model

#### Scenario: Specialist role override honored

- **WHEN** configuration assigns a distinct model to a specialist role such as `security_engineer`
- **THEN** that specialist role's sessions run with its configured model

#### Scenario: Role falls back to instance default

- **WHEN** a role has no model configured
- **THEN** it runs with the instance default model and the effective model is recorded on its sessions

#### Scenario: Model variant is applied to the session

- **WHEN** a configured task model carries a `#variant` suffix
- **THEN** the session's model reference sent to OpenCode carries that variant

#### Scenario: Invalid model reference is rejected

- **WHEN** a model reference has an empty provider, model id, or variant, or
  contains whitespace or multiple `#` separators
- **THEN** configuration validation refuses the value naming the offending key

#### Scenario: Legacy selection model key is accepted but ignored

- **WHEN** configuration contains a legacy `selection_model` key on defaults
  or a role
- **THEN** configuration parses, `unicron config check` warns naming the ignored
  key and its source, no selection model is reported as effective, and the
  session runs and stays on its configured task model without model switches

### Requirement: Sidecar publishes deterministic role bundles

The bestpractices sidecar SHALL publish selection metadata at its repository
root as `bundles.json` (outside `src/`, never prose guardrail text), schema
version 1, with a `universal` array of exact piece ids and a `roles` object
mapping role slugs to arrays of exact piece ids. The loader SHALL parse and
validate the manifest against the indexed library: valid JSON, supported
schema, exact known piece ids, arrays for universal and role entries, no
truncation, and duplicate ids deduplicated preserving first occurrence.
Unknown piece ids, malformed JSON, an unsupported schema, or a missing
manifest SHALL be refused with a named bundle error and SHALL fail a role's
memory build with the `bestpractices_bundle` failure stage instead of falling
back to an LLM selection turn. Resolved pieces SHALL preserve manifest order,
with ancestor selection subsuming descendants. The manifest bytes and resolved
structure SHALL participate in the deterministic library fingerprint so a
manifest-only change invalidates memory. The sidecar root `AGENTS.md` remains
outside the library and manifest.

#### Scenario: Valid manifest loads universal and role bundles

- **WHEN** the sidecar root carries a valid `bundles.json` naming existing
  piece ids in `universal` and `roles.<role>`
- **THEN** the loader exposes the universal and role bundles in manifest order
  and includes the manifest in the library fingerprint

#### Scenario: Unknown piece id is refused

- **WHEN** `bundles.json` names a piece id that does not exist in the indexed
  library
- **THEN** manifest validation fails with a named bundle error identifying the
  unknown id and no memory is written from it

#### Scenario: Duplicate and ancestor piece ids are resolved once

- **WHEN** a bundle lists the same piece twice or lists both an ancestor and a
  descendant piece
- **THEN** duplicate repeats are deduplicated preserving first occurrence and
  ancestor selection subsumes its descendant text

#### Scenario: Missing or malformed manifest fails closed

- **WHEN** the sidecar has no `bundles.json`, the JSON is malformed, or the
  schema is unsupported
- **THEN** the role step fails with `bestpractices_bundle` naming the reason,
  delivers no task prompt, and does not run LLM selection turns

#### Scenario: Manifest changes invalidate the fingerprint

- **WHEN** only `bundles.json` changes between runs
- **THEN** the library fingerprint changes and stored project memory is stale
