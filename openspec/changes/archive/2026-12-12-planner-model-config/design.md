# Design

## Context

Inside the Compose image the instance working directory is `/app`
(Dockerfile `WORKDIR`), so `unicron serve` never reads a `unicron.toml` from
the mounted project directory — the baked `/app/unicron.toml` is the only file
configuration a Compose deployment has, and it is written by a `RUN printf`
at build time with `model = "opencode/grok-code"`. That model is no longer in
the catalog of the shipped OpenCode CLI: every planner session failed with
`ModelUnavailableError` before doing anything (container `opencode.log`,
2026-12-10). The same string is the `DEFAULT_MODEL` constant in
`crates/config/src/config.rs` (fallback when no `[defaults].model` is
configured) and the default the `unicron init` template writes.

Config layering today: per-role `[roles.<role>].model` → `[defaults].model`
→ `DEFAULT_MODEL`; environment variables beat file values for the endpoints,
project path, and bind address (`apply_env_overrides`, empty value = unset);
`ConfigSources` records a `ValueSource` (Builtin/File/Env) per configured
field and `unicron config check` reports it.

The live proof on 2026-12-11 surfaced a second out-of-the-box breaker in the
same flow: the shipped OpenCode build answers the prompt POST as soon as the
prompt is recorded (~8 ms), while the runner's protocol assumed the POST
holds until the run finishes (older builds did). The step then read an empty
transcript, parsed a `Completed` verdict, hit the idea→ready gate with no
proposal on disk, and the ticket parked in `idea` awaiting a human
(reproduced twice on the proof stack).

## Goals / Non-Goals

**Goals:**
- The instance default model is settable without rebuilding the image.
- `docker compose up` runs the planner out of the box, with no credentials.
- No reference to the retired `opencode/grok-code` remains anywhere.
- Provenance reporting stays complete for the values it covers.
- The step protocol does not depend on the prompt response holding until the
  agent run finishes.

**Non-Goals:**
- Startup-time validation of the model against OpenCode's live catalog (a
  stale model still fails at session spawn, as today).
- The failed-step retry/escalation gap for genuinely failed steps (separate
  change candidate).
- Provisioning credentials for paid models; per-role model defaults.
- Any change to the e2e stub's step policy (the stub gains the
  session-detail endpoint the completion poll reads; its fail-then-succeed
  policy and delays are untouched).

## Decisions

**D1: Environment override, not a compose file mount.** Add
`UNICRON_DEFAULT_MODEL` to `apply_env_overrides` (constant beside the other
`ENV_*` names, empty value = unset via the existing non-empty filter).
Alternative considered: bind-mounting `./unicron.toml` over
`/app/unicron.toml` — rejected because it shadows the baked configuration the
e2e profile depends on (`[orchestration] failure_threshold = 2` is tuned to
the stub's step policy), forces every deployment to author a file, and
diverges from the established environment-beats-file pattern
(`DATABASE_URL`, `NATS_URL`, `OPENCODE_BASE_URL`, `UNICRON_BIND`).

**D2: `opencode/deepseek-v4.1-flash-free` as the default everywhere.** Replace
the retired model in the `DEFAULT_MODEL` constant, the `unicron init`
template, and the Dockerfile bake. Rationale: verified
live in this very stack on 2026-12-10 (a planner session drafted a complete
INVEST proposal with it), present in the shipped CLI's catalog, and free-tier
models run without an `auth.json` in the container. Alternative considered:
pinning a paid model — rejected, it would need credentials out of the box.
Known trade-off: free catalogs drift (this change exists because one did);
the override is the escape hatch.

**D3: Provenance for the default model.** `ConfigSources` gains a
`default_model: ValueSource` field, set to `Env` in the override pass, `File`
when the file provided it, `Builtin` otherwise; `unicron config check` prints
it like the endpoints' sources. The existing `ModelSource`
(RoleOverride/InstanceDefault) reports which layer a *role's* model came
from; the new field reports where the *instance default* came from —
orthogonal, both stay. Role resolution uses the built-in default when neither
the role nor the instance default is configured, for both checks and sessions.

**D4: Compose wiring.** The `app` service gets
`UNICRON_DEFAULT_MODEL: ${UNICRON_DEFAULT_MODEL:-}` with a comment pointing at
`.env` for overrides. Unset or empty values preserve the baked configuration,
which provides the shipped model. The `e2e-app` service is
intentionally untouched: the stub echoes `stub-model` regardless of the
requested model (no e2e test asserts a model string), and its deterministic
baked configuration must not shift.

**D5: Completion by polling the session detail, not by the prompt response.**
`send_prompt` caps the POST (`PROMPT_DELIVERY_TIMEOUT`, 60 s) and then polls
`GET /api/session/{id}` until the session reports idle — `time.idle` is
absent until a run completes and set when one does (probed live on the
shipped build), and every step runs in a fresh session, so "idle present" is
exactly "the prompt's run ended". The wait is bounded
(`PROMPT_COMPLETION_TIMEOUT`, 60 min — the live planner proof ran ~14 min,
and a false timeout would discard a run still making progress) with retried
probes and a 404 fail-fast. A delivery timeout falls through to the poll:
the prompt was almost certainly delivered, and re-delivering would run the
agent twice. Alternative considered: pinning the previous OpenCode binary in
the image — rejected, the pin rots exactly like `:latest` just did.

**D6: The reconcile holds a trigger while the step is in flight.** The
completion wait makes multi-minute steps normal, and the reconcile's old
in-flight guard ("the role opened a session within two intervals") expired
after ~4 s: the 2026-12-11 proof piled up one duplicate trigger per interval
during a 5.5-minute planner step, and the runner then executed the
174-trigger backlog as 174 full agent sessions. The guard is now the
invariant the step protocol implies: a step is in flight iff the role's
latest session for the ticket opened after the ticket's last save (the
runner saves the ticket only at step end). A session opened after the last
save but older than the step-duration bound
(`step_duration_bound()`: delivery + completion timeouts + slack) is a
crashed step's remnant whose trigger must flow again — the old guard's
crash recovery survives as the bound's expiry. A human-opened session holds
the trigger the same way: a human working the ticket is a step in progress
from the board's perspective. Residuals: a human action that saves the
ticket mid-step makes the session count as finished, so one duplicate
trigger can publish; and the runner's session rows arrive via the
transcript mirror's SSE stream, so a reconcile pass inside the
registration window (sub-second) can publish one duplicate. Both land on
the step-end save's stale-trigger rule and the gates.

## Risks / Trade-offs

- [The free catalog drifts again and the shipped default dies] → the env
  override (compose `.env` or shell) is the no-rebuild escape hatch; the
  model is a plain pass-through string, so fixing it is a one-line `.env`
  change. Startup validation stays out of scope on purpose.
- [Free-model draft quality is modest] → quality is a model concern, not a
  configuration one; `[roles.<role>].model` and `UNICRON_DEFAULT_MODEL` are
  the operator's levers for stronger models with credentials.
- [Real Compose deployments still inherit the stub-tuned
  `[orchestration] failure_threshold = 2`] → pre-existing baked-value wart,
  explicitly out of scope; recorded here so a future tuning change can pick
  it up.
- [A step legitimately runs longer than the 60-minute completion budget] →
  the step fails with a named timeout and can be re-run; the budget is a
  named constant today and becomes a config knob if real deployments need
  one.
- [A crashed step holds its ticket for up to the step bound (~62 min)
  before the reconcile retries it] → the bound is what keeps multi-minute
  steps duplicate-free; a human touch on the ticket recovers it sooner.

## Migration Plan

Purely additive layering: deployments with `[defaults].model` in
`unicron.toml` keep it (env unset); the Compose default changes for everyone
who did not override it — which is exactly the deployments that were broken.
Rollback: revert the compose environment line and the constant.

## Open Questions

None.
