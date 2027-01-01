# Design

## Context

The stuck live factory had 13 ready tickets and 4 blocked tickets with zero
queued work. Ready tickets had already recorded human approval and atomicity,
so the DoR refusal was purely about verification-plan/preflight inputs:
preflight shapes rejected by the parser, `unicron host-exec` commands counted
as requiring the `unicron` executable, and one plan invoking bare container
`cargo` while the host bridge supplied Rust. Reconcile refreshed disk inputs
but `refused_gate_waits` skipped the ticket forever when the gate stayed unmet,
because no agent was asked to repair the artifacts.

Blocked proposed tickets were blocked as repeatedly-failing loops after three
gatekeeper `failed:` verdicts that refused unrunnable greenfield verification
plans. Separately, an implementer's uncommitted files disappeared before
verification after the project directory was unbound/rebound during an app
restart. Transcript closure warnings for typed 404 responses were bookkeeping
noise that kept dead session records open.

## Decisions

### D1 — Normalize preflight shapes at parse time

`EnvironmentPreflight::parse` parses a JSON value and normalizes it into the
canonical struct instead of relying only on serde aliases. Accepted aliases:
`schema_version`; environment summary from `environment_summary`, `summary`,
or `environment` (extracting nested `environment.summary`); tool lists from
`tools`, `probes`, `probed_executables`, or `executables`, plus
`host_bridge_probes`; entry command from `probe_command`, `command`, string
`probe`, or nested `version_probe`/`path_probe` objects; version/output from
`version`, `version_or_output`, `version_or_bounded_output`, `output`,
`probe_output`, or `bounded_output`. Canonical validation stays strict:
non-empty schema/environment, at least one probe, each probe has name, probe
command, exit code, and available tools have a resolved path and version or
output.

`Ticket` records `environment_preflight_error` when the linked artifact is
present but invalid, persisted through a nullable ticket column (migration
0013) so reloads retain the detail. The DoR criterion names the
parse/validation detail. Read paths use a detailed read result
(`read_environment_preflight_detailed`) so logs and ticket state are not
silently empty.

### D2 — Host-bridge command extraction

`command_executable` tokenizes shell words, strips leading `VAR=value`
assignments, unwraps `unicron host-exec`, and unwraps shell `-c`/`-lc` scripts
to their first executable. It returns the real tool basename. Preflight lookup
matches an executable against exact entry names, the first whitespace token of
qualified names (`cargo (host bridge)`), or the executable parsed from the
entry's probe command (`npx-playwright` with `unicron host-exec npx ...`), and
prefers an available probed entry when both a container (unavailable) and host
bridge (available) entry exist for a tool. `host_bridge_probes` entries are
merged into the canonical tool set and override stale missing-required names
by effective executable. Gate coverage therefore checks the host tool
(`cargo`, `node`, ...) rather than `unicron`, while a plan whose recorded
environment genuinely lacks the tool remains refused.

### D3 — Planner prompt precedence

For planner steps, a linked change preflight summary takes precedence over the
project cache; the cached project summary remains the fallback when the change
has no preflight yet. The prompt text names which source it is using. Cache
refreshes continue to write valid change preflights to the project cache so
new changes still inherit the latest environment.

### D4 — Bounded ready remediation

Reconcile intercepts a ready ticket whose latest DoR result is refused, whose
refreshed inputs still do not satisfy the gate, and whose approval is already
recorded. It publishes a `WorkTrigger` with status `ready` and role
`gatekeeper` (subject to in-flight, pending-backlog, throttle, and bootstrap
checks). The gatekeeper prompt carries the DoR refusal criteria and instructions
to repair the change's verification plan/preflight within the current
environment. A completed or skipped remediation re-evaluates the DoR gate; a
refusal at that advance records a failed remediation outcome with the unmet
criteria as evidence so the existing failure threshold bounds retries and
eventually blocks for human input. Human-approval refusals stay on the existing
proposal-approval escalation path and are not auto-remediated.

### D5 — Gatekeeper failed at Proposed is a review refusal

When the gatekeeper ends a Proposed step with `unicron-verdict: failed:
<summary>`, the runner records the agent action as failed for audit, records a
refused `Proposal` gate result with the summary as the unmet criterion, and
emits the gate-failed event, but does not feed the outcome into
`EscalationEngine` failure counting. The ticket remains Proposed and the
reconcile backoff retries it; the gatekeeper retry prompt includes the latest
Proposed review refusal summary. `contradictory-requirements` keeps its
immediate escalation. At Ready, a remediation gatekeeper `failed:` is an
ordinary failed remediation step and does count toward the threshold.

### D6 — Durable implementation checkpoint

`ProjectLifecycle` gains a default no-op `checkpoint_implementation` method.
`SystemProjectLifecycle` overrides it to validate the git repository, exclude
`.unicron/**`, stage changes, and commit with message
`unicron: checkpoint <change-id>` when changes exist. The runner invokes the
checkpoint after a completed pre-verification implementation role step
(implementer/frontend/data/AI/platform/security/technical-writer) before
applying the outcome and before any delegation to the next status. A checkpoint
error converts the outcome into a failed step so uncommitted work cannot
silently advance toward verification. The final lifecycle commit keeps its
`unicron: complete <change-id>` behavior and commits remaining archive/guidance
changes.

### D7 — Typed 404 transcript and close cleanup

A typed 404 means the remote OpenCode session is gone, not that the durable
snapshot failed. `snapshot_session_transcript` treats a typed 404 from the
message fetch as an already-closed remote (returning success to best-effort
callers while preserving any existing durable rows). Finalization treats a
typed 404 during snapshot as remote-gone confirmation regardless of whether a
prior `snapshot_saved` marker exists: it records the remote-closed phase,
closes the persisted session record, and does not leave the session open for
endless retries. Existing behavior for transient/non-404 failures and durable
snapshot protection is unchanged.
