# Proposal: deepseek-v4-flash-default

## Why

The operator's LiteLLM gateway (`http://litellm.internal.earthenwire.com:4000/v1`)
no longer serves `GLM-5.3-Flash`: the gateway's model list now serves
`deepseek-ai/DeepSeek-V4-Flash` (verified 2026-12-15), and the running
deployment's host OpenCode config already registers the new model. The project
still names the old model everywhere — the built-in `DEFAULT_MODEL` constant,
the spec, the project context, the README — so any instance falling back to
the built-in default would point at a model the gateway does not serve.

## What Changes

- The built-in default model — `DEFAULT_MODEL` in `unicron-config` — becomes
  `litellm/deepseek-ai/DeepSeek-V4-Flash`. The reference keeps the
  `<provider>/<model>` shape with the provider `litellm`; the model id itself
  contains a slash (`deepseek-ai/DeepSeek-V4-Flash`), which the existing
  first-slash split (`split_once('/')` in the gateway's `model_ref`, and the
  `contains('/')` validation in `unicron-config`) handles unchanged.
- Unit tests pin the nested-id parsing: the gateway `model_ref` splits
  `litellm/deepseek-ai/DeepSeek-V4-Flash` into provider `litellm` and id
  `deepseek-ai/DeepSeek-V4-Flash`, and `unicron-config` accepts the value as
  a model.
- The factory-configuration spec is amended: the built-in default and its
  scenario name `litellm/deepseek-ai/DeepSeek-V4-Flash`.
- `openspec/config.yaml` and `README.md` name the new gateway model.
- Unchanged: the `UNICRON_DEFAULT_MODEL` override and its empty-means-unset
  rule, resolution precedence, provenance reporting, the Compose Dockerfile
  bake (`opencode/deepseek-v4.1-flash-free`) — and the operator-owned
  deployment configs stay outside the repo, updated directly for the running
  deployment (see Impact).

## Capabilities

### New Capabilities

(none)

### Modified Capabilities

- `factory-configuration`: the "Instance default model is deployment-configurable"
  requirement changes — the built-in default SHALL name the factory's LiteLLM
  gateway model `litellm/deepseek-ai/DeepSeek-V4-Flash`; the scenario pinning
  the built-in default is restated with the new value.

## Impact

- `crates/config/src/config.rs`: the `DEFAULT_MODEL` constant (doc comment
  unchanged in substance — it already says "the factory's LiteLLM gateway
  model").
- `crates/orchestrator/src/gateway.rs`: a unit test for the nested model id
  (code unchanged; `split_once('/')` already handles it).
- `openspec/specs/factory-configuration/spec.md`: via this change's delta.
- `openspec/config.yaml`: the context block's shipped-default sentence.
- `README.md`: only the sentence naming the built-in default value.
- Operator-owned and gitignored, updated for the running deployment but not
  committed: `unicron.toml` (`[defaults] model`), `.env`
  (`UNICRON_DEFAULT_MODEL`), and the container's mounted provider-only
  `opencode.json` (`~/.config/unicron/opencode.json` models map) — plus a
  `docker compose up -d` to apply them.
- No changes to resolution code, the Dockerfile, `docker-compose.yml`, or any
  existing test fixture that uses an arbitrary file-model literal.
