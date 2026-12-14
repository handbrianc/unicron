# Proposal: glm-default-model

## Why

The operator's factory runs its LLM gateway on a private LiteLLM endpoint
(`http://litellm.internal.earthenwire.com:4000/v1`) and has standardized agent
work on `litellm/GLM-5.3-Flash` — the running deployment already starts every
session with it via deployment-level overrides. The *built-in* default (what an
instance falls back to when neither `unicron.toml` nor the environment names a
model) still ships `opencode/deepseek-v4.1-flash-free`, so a fresh or minimally
configured instance silently starts sessions on a model the operator has not
chosen. The shipped default should be the model the factory actually uses.

## What Changes

- **BREAKING** (for instances relying on the fallback without provider
  configuration): the built-in default model — `DEFAULT_MODEL` in
  `unicron-config` — becomes `litellm/GLM-5.3-Flash` (the factory's LiteLLM
  gateway model) instead of the credential-free catalog model
  `opencode/deepseek-v4.1-flash-free`. Instances that run with neither a file
  model nor `UNICRON_DEFAULT_MODEL` now require OpenCode provider configuration
  for the `litellm` provider (baseURL + API key) for sessions to succeed.
- The `unicron init` template inherits the new default automatically: its
  `[defaults] model` default value derives from `DEFAULT_MODEL` (CLI
  `default_value = DEFAULT_MODEL`).
- The factory-configuration spec is amended: the built-in default is no longer
  required to be a model the bundled OpenCode server serves without
  credentials — that property stays bound to the **Compose deployment** only,
  whose baked `unicron.toml` deliberately keeps `opencode/deepseek-v4.1-flash-free`
  so a fresh `docker compose up` still runs the planner out of the box.
- Unchanged: per-role overrides (`[roles.<role>] model`), `[defaults].model`,
  the `UNICRON_DEFAULT_MODEL` environment override and its empty-means-unset
  rule, provenance reporting in `unicron config check`, the Dockerfile bake,
  and the compose `app` environment pass-through.

## Capabilities

### New Capabilities

(none)

### Modified Capabilities

- `factory-configuration`: the "Instance default model is deployment-configurable"
  requirement changes — the built-in default SHALL name the factory's LiteLLM
  gateway model (`litellm/GLM-5.3-Flash`) instead of a credential-free model,
  and the credential-free property is restated to bind the Compose deployment's
  shipped configuration (not the built-in default), preserving out-of-the-box
  Compose operation.

## Impact

- `crates/config/src/config.rs`: the `DEFAULT_MODEL` constant and test fixtures
  that reference the literal value.
- `openspec/specs/factory-configuration/spec.md`: via this change's delta spec.
- `openspec/config.yaml`: the context block's shipped-default sentence.
- `README.md`: only where it names the built-in default value, if anywhere.
- No changes to the Dockerfile, `docker-compose.yml`, orchestration code paths,
  or the model-resolution precedence chain (role override → instance default →
  built-in).
