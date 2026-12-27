# agent-orchestration

## ADDED Requirements

### Requirement: Lifecycle finalization reconciles archived references and project documentation

After archive resolution and before proof verification, CodeGraph refresh,
guidance refresh, and commit, the project lifecycle finalizer SHALL reconcile
change-local archive references and documentation freshness.

The lifecycle SHALL rewrite every repository-relative occurrence of
`openspec/changes/<change-id>/` to the resolved archive path in archived
JSON, Markdown, YAML, and plain-text artifacts and in repository documents,
skipping evidence log files and binary content; the rewrite SHALL be
idempotent. If an archived `verification-plan.json` exists, the lifecycle
SHALL parse it as an object and label it as a planning snapshot by adding
`planning_snapshot: true` and, when an archived `test-results.json` exists,
`final_results_ref` naming that archived test-results path; malformed plan
JSON SHALL fail the lifecycle naming the file. For each synced main capability
spec whose `## Purpose` body still starts with `TBD` or contains
`Update Purpose after archive`, the lifecycle SHALL replace that placeholder
with a deterministic capability purpose. When `openspec/config.yaml` lacks an
active `context:` key, the lifecycle SHALL append a non-empty project context
block naming the project and treating `AGENTS.md` and `README.md` as
authoritative sources. A failure to perform any reconciliation or repair
SHALL fail the lifecycle naming the failing step and the ticket SHALL NOT
advance to done.

#### Scenario: Archived references resolve to archive path

- **WHEN** the lifecycle archives a linked change and archived artifacts or repository docs contain `openspec/changes/<change-id>/...` paths
- **THEN** those paths are rewritten to `openspec/changes/archive/YYYY-MM-DD-<change-id>/...` before guidance refresh and commit

#### Scenario: Evidence logs stay verbatim

- **WHEN** an archived evidence `.log` file contains the old active change path
- **THEN** the lifecycle leaves the log bytes unchanged while rewriting Markdown and JSON references

#### Scenario: Archived verification plan is labelled as planning snapshot

- **WHEN** an archived change contains `verification-plan.json` and `test-results.json`
- **THEN** the archived plan gains `planning_snapshot: true` and `final_results_ref` pointing to the archived `test-results.json`

#### Scenario: Malformed archived verification plan refuses done

- **WHEN** archived `verification-plan.json` is not valid JSON
- **THEN** the lifecycle fails naming the file and the ticket does not advance to done

#### Scenario: Synced spec placeholder purpose is replaced

- **WHEN** a synced main spec has `## Purpose` starting with `TBD` or saying to update purpose after archive
- **THEN** the lifecycle replaces the placeholder with a deterministic purpose for that capability

#### Scenario: Missing config context receives fallback

- **WHEN** `openspec/config.yaml` has no active `context:` key
- **THEN** the lifecycle appends a non-empty context block naming the project

#### Scenario: Lifecycle reconciliation is idempotent

- **WHEN** the lifecycle retries after a partial run where references were already rebased and the plan was already labelled
- **THEN** reconciliation succeeds as a no-op without duplicating paths, labels, or context blocks

### Requirement: Guidance refresh normalizes volatile repository state

During lifecycle guidance refresh after OpenCode `/init`, the lifecycle SHALL
normalize generated `## Repo state` and `## Repository state` sections before
merging the managed lifecycle block. The section body up to the next heading
of equal or higher level or an HTML comment marker SHALL be replaced with a
stable statement that git is authoritative for commit hashes, branch names,
and working-tree status and that volatile git state must not be duplicated.
Other human guidance, CodeGraph markers, and lifecycle entries SHALL be
preserved; normalization SHALL be idempotent.

#### Scenario: Stale /init repository state is replaced

- **WHEN** OpenCode `/init` writes a `## Repo state` section naming an old commit or uncommitted files
- **THEN** the lifecycle replaces that section body with the stable git-authority statement before commit

#### Scenario: Adjacent CodeGraph marker survives normalization

- **WHEN** a `## Repo state` section is immediately followed by a HTML comment marker such as `<!-- CODEGRAPH_START -->`
- **THEN** normalization stops before the marker and preserves it and its section

### Requirement: Specialist records scale to ticket risk and documentation stays fresh

Specialist and post-verification step asks SHALL instruct the agent to scale
its records and evidence to the ticket's actual risk and blast radius, keep
them concise, avoid duplicating other change artifacts, and cite existing
artifacts rather than hardcoding paths that will move on archive. They SHALL
state that when no role-specific obligation or surface applies, the agent
uses the `unicron-verdict: not-needed: <reason>` protocol without modifying
files. The technical-writer step ask SHALL direct links to stable
`openspec/specs/` capability contracts instead of active change-delta paths,
avoid `TBD` placeholders and volatile git metadata in documentation, and keep
`openspec/config.yaml` project context current.

#### Scenario: Specialist asks carry proportionality and skip guidance

- **WHEN** a specialist or post-verification step ask is built
- **THEN** it includes proportionality, non-duplication, stable-reference, and `not-needed` guidance

#### Scenario: Technical writer ask prevents stale documentation links

- **WHEN** the technical-writer step ask is built
- **THEN** it names stable `openspec/specs/` contracts, forbids TBD placeholders and volatile git metadata, and asks for current `openspec/config.yaml` context
