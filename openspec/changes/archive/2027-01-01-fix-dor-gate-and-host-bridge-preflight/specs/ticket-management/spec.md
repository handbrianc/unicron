# Ticket Management Spec Delta

## ADDED Requirements

### Requirement: Canonical environment preflight accepts agent field aliases

The canonical environment preflight parser SHALL accept the alternate field
names and nested probe shapes agents emit for the same evidence: `schema` or
`schema_version`; environment summary text from `environment_summary`,
`summary`, or `environment` (including a nested `environment.summary`);
probed tool lists from `tools`, `probes`, `probed_executables`, or
`executables` (plus `host_bridge_probes` merged as tool evidence); probe
commands from `probe_command`, `command`, string `probe`, or nested
`version_probe`/`path_probe` objects; and version or bounded output from
`version`, `version_or_output`, `version_or_bounded_output`, `probe_output`,
`output`, or `bounded_output`. Tool lookup SHALL match an executable against
exact entry names, the first whitespace token of qualified entry names (for
example `cargo (host bridge)` for `cargo`), or the executable parsed from the
entry's `probe_command` (for example `npx-playwright` with a
`unicron host-exec npx ...` probe for `npx`), preferring an available exit-0
entry. Available host-bridge probes SHALL override stale missing-required
entries for the same effective executable. It SHALL still fail closed on
malformed JSON, missing schema or environment summary, no probes, a probe
without name/probe command/exit code, or an available tool without a resolved
path and version or output. Parse or validation error detail SHALL be recorded
on the ticket and persisted with it so reloads and DoR refusals retain the
detail.

#### Scenario: Live probes and nested probe shapes parse

- **WHEN** a change's environment-preflight.json uses `probes` with `command`/`output`, `executables` with string `probe`, `version_or_bounded_output`, nested `version_probe`, or an object `environment` carrying `summary`
- **THEN** the parsed canonical preflight records the tools and summary and the Definition of Ready gate can evaluate suite coverage

#### Scenario: Qualified and probed tool names satisfy coverage

- **WHEN** a preflight records available `cargo (host bridge)` or `npx-playwright` entries whose names or probe commands identify the planned suite executable
- **THEN** the Definition of Ready accepts the available entry for `cargo` or `npx` instead of refusing for lack of an exact entry name

#### Scenario: Malformed preflight still fails closed

- **WHEN** environment-preflight.json is malformed JSON or omits required structural fields
- **THEN** no preflight is attached, the ticket records and persists the parse or validation failure detail, and the Definition of Ready refusal names that detail

### Requirement: Definition of Ready covers host-bridge suite executables

The Definition of Ready preflight check SHALL extract the actual executable
from a planned verification command after stripping leading environment
assignments, unwrapping `unicron host-exec`, and unwrapping shell `-c`/`-lc`
script wrappers. When preflight evidence records both a container (unavailable)
and a host-bridge (available) probe for that executable, the host-bridge entry
SHALL satisfy coverage. A command whose recorded environment genuinely lacks
the executable SHALL remain refused with the probe evidence.

#### Scenario: Host-exec cargo suite checks cargo coverage

- **WHEN** a verification plan command starts with `unicron host-exec cargo test` and the preflight records available host-bridge cargo evidence
- **THEN** the Definition of Ready requires coverage for `cargo`, not `unicron`, and accepts the host-bridge probe

#### Scenario: Shell wrapper checks the inner tool

- **WHEN** a verification plan command is `unicron host-exec sh -c 'cargo build && node --test ...'`
- **THEN** the Definition of Ready checks the inner executable (`cargo`) rather than demanding preflight coverage for `sh`

#### Scenario: Recorded unavailable tool still refuses

- **WHEN** a planned suite invokes a bare `cargo test` command and the preflight records cargo unavailable with a nonzero probe
- **THEN** the Definition of Ready refuses naming the unavailable executable and probe evidence until the plan or preflight is repaired

### Requirement: Refused ready tickets trigger bounded gatekeeper remediation

When a ready ticket's latest Definition of Ready result is refused, its human
approval is already recorded, refreshed on-disk inputs still do not satisfy the
gate, and reconcile is due, reconcile SHALL publish a remediation trigger for
the gatekeeper role at the ready status instead of skipping the ticket
forever. The remediation prompt SHALL include the latest refusal criteria and
may correct the change's verification plan or preflight. A completed
remediation that still fails Definition of Ready SHALL be recorded as a failed
remediation step with the unmet criteria as evidence so the existing failure
threshold bounds retries and eventually blocks for human input. Missing human
approval SHALL remain on the proposal-approval escalation path rather than
auto-remediation.

#### Scenario: Refused ready ticket receives gatekeeper remediation

- **WHEN** a ready ticket is approved but refused by the Definition of Ready because its preflight could not cover the planned suite
- **THEN** reconcile publishes a gatekeeper remediation trigger with the refusal criteria and the gatekeeper can repair the change artifacts before implementation

#### Scenario: Still-refused remediation is bounded

- **WHEN** gatekeeper remediation completes but the Definition of Ready gate still refuses, or the remediation step fails
- **THEN** the remediation outcome is recorded as a failure and repeated failed remediations escalate to blocked at the configured failure threshold

#### Scenario: Unapproved proposal is not auto-remediated

- **WHEN** a ready ticket fails Definition of Ready because the human approval criterion is unmet
- **THEN** the proposal-approval escalation path handles the ticket and reconcile does not auto-trigger gatekeeper remediation

### Requirement: Implementation work is checkpointed before verification

Before a completed pre-verification implementation role step can advance
toward verification, the runner SHALL commit the project's current repository
state with the Unicron identity and message `unicron: checkpoint
<change-id>`, excluding `.unicron/**`. A checkpoint commit failure SHALL fail
the step instead of silently advancing uncommitted work. No-change checkpoints
SHALL be successful no-ops. The final lifecycle commit remains
`unicron: complete <change-id>`.

#### Scenario: Implementer work is committed before the next role

- **WHEN** a pre-verification implementation role completes its step in a project git repository with written files
- **THEN** the runner creates a `unicron: checkpoint <change-id>` commit before delegating the next status, leaving no untracked implementation files

#### Scenario: Checkpoint failure blocks advance

- **WHEN** the checkpoint commit cannot be created
- **THEN** the step is recorded as failed and the ticket does not advance toward verification

#### Scenario: Unrelated project memory stays uncommitted

- **WHEN** a checkpoint commit runs with `.unicron` project memory or lookup files present
- **THEN** those internal files are excluded from the checkpoint commit
