# Design

## Context

The model-resolution chain is unchanged: `[roles.<role>] model` →
`[defaults].model` → `UNICRON_DEFAULT_MODEL` environment (which beats the
file) → built-in `DEFAULT_MODEL`. The gateway now serves
`deepseek-ai/DeepSeek-V4-Flash` instead of `GLM-5.3-Flash`; the host OpenCode
config already registers `providers.litellm.models = { "deepseek-ai/DeepSeek-V4-Flash": ... }`.

Surfaces that name the built-in default:

- `crates/config/src/config.rs` — `DEFAULT_MODEL` constant (`config check`
  provenance and role resolution read it; `unicron init`'s `[defaults] model`
  default derives from it).
- `openspec/specs/factory-configuration/spec.md` and
  `openspec/config.yaml` — requirement text and project context.
- `README.md` — the sentence naming the built-in default.

Operator-owned surfaces (not in the repo) that also name the model:
`unicron.toml` (`[defaults] model`), `.env` (`UNICRON_DEFAULT_MODEL`), and the
container's mounted provider-only `~/.config/unicron/opencode.json` (its
`models` map must register the new model id for OpenCode to resolve it).

## Goals / Non-Goals

**Goals:**
- Every project surface names `litellm/deepseek-ai/DeepSeek-V4-Flash`.
- The nested model id (the part after the provider slash itself contains a
  slash) is verified to round-trip through the existing `<provider>/<model>`
  parsing in the gateway and validation in `unicron-config`.

**Non-Goals:**
- No change to resolution precedence, env semantics, provenance reporting, or
  the `<provider>/<model>` contract itself (a separate decision, settled last
  week: keep provider/model).
- No change to the Dockerfile Compose bake (`opencode/deepseek-v4.1-flash-free`).
- No provider-config file enters the repo; operator configs stay gitignored.

## Decisions

**D1: Change only the value constant; keep the `<provider>/<model>` parse.**
`model_ref` in the gateway splits on the first `/` (`split_once('/')`), and
`validate_model` only requires a `/` and no whitespace — both already handle a
nested model id like `deepseek-ai/DeepSeek-V4-Flash`. A test in
`gateway.rs` pins the actual value's split (`provider_id = "litellm"`,
`id = "deepseek-ai/DeepSeek-V4-Flash"`); the existing
`provider/some/nested/id` case already covers the general rule.

**D2: Update local/deployment configs alongside the repo change.**
The user asked to switch all configurations. The gitignored `unicron.toml`,
`.env`, and the mounted provider config are operator-owned: edit them in
place and recreate the app container (`docker compose up -d`), leaving the
repo's tracked diff limited to the constant, tests, spec delta, context, and
README. Provider config change is a file swap under an existing bind mount
(the mount survives container recreate).

**D3: Spec delta restates the same requirement with the new model.**
Mirrors the archived `2026-12-14-glm-default-model` change: only the model
name in the requirement and its "Built-in default names the LiteLLM gateway
model" scenario change; with it the section heading scenario name is kept
identical.

## Risks / Trade-offs

- [Old gateway model still referenced by an open docs PR (#17) or archived
  specs] → Archived specs stay as history; PR #17's README example names the
  old model and will be reconciled when merged — out of scope here.
- [An installed binary keeps the old compiled-in constant until rebuilt] →
  Same as the previous default change: merging changes the source; the
  deployment picks it up on the next image rebuild or immediately via the
  `.env` override (`UNICRON_DEFAULT_MODEL`).

## Migration Plan

Merge and (re)build. Running deployment: `.env` and `unicron.toml` updated to
`litellm/deepseek-ai/DeepSeek-V4-Flash`; the mounted `opencode.json` now
registers `deepseek-ai/DeepSeek-V4-Flash` under `providers.litellm.models`
(the gateway serves that id). `docker compose up -d` recreates the app with
the new env value. Rollback: revert the commit and the operator files; the
gateway no longer serves the old model, so rollback is meaningful only if the
gateway reverts too.

## Open Questions

(none)
