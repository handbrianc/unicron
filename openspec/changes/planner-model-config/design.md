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

## Goals / Non-Goals

**Goals:**
- The instance default model is settable without rebuilding the image.
- `docker compose up` runs the planner out of the box, with no credentials.
- No reference to the retired `opencode/grok-code` remains anywhere.
- Provenance reporting stays complete for the values it covers.

**Non-Goals:**
- Startup-time validation of the model against OpenCode's live catalog (a
  stale model still fails at session spawn, as today).
- The failed-step retry/escalation gap that leaves dead planner sessions
  stuck in `idea` (separate change candidate).
- Provisioning credentials for paid models; per-role model defaults.
- Any change to the e2e stub flow.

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
template, the Dockerfile bake, and the Compose default. Rationale: verified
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
orthogonal, both stay.

**D4: Compose wiring.** The `app` service gets
`UNICRON_DEFAULT_MODEL: ${UNICRON_DEFAULT_MODEL:-opencode/deepseek-v4.1-flash-free}`
with a comment pointing at `.env` for overrides. The `e2e-app` service is
intentionally untouched: the stub echoes `stub-model` regardless of the
requested model (no e2e test asserts a model string), and its deterministic
baked configuration must not shift.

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

## Migration Plan

Purely additive layering: deployments with `[defaults].model` in
`unicron.toml` keep it (env unset); the Compose default changes for everyone
who did not override it — which is exactly the deployments that were broken.
Rollback: revert the compose environment line and the constant.

## Open Questions

None.
