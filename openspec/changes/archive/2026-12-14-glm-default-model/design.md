# Design

## Context

The model-resolution chain is fixed: `[roles.<role>] model` → `[defaults].model`
→ `UNICRON_DEFAULT_MODEL` environment (which beats the file) → built-in
`DEFAULT_MODEL`. Today the built-in ships `opencode/deepseek-v4.1-flash-free`.
Three surfaces derive from or relate to that constant:

- `crates/config/src/config.rs` — the `DEFAULT_MODEL` constant; `config check`
  provenance and role resolution read it.
- `src/main.rs` — the `unicron init` template's `[defaults] model` default
  value is `DEFAULT_MODEL` (`clap` `default_value`), so it follows the
  constant with no code change.
- `Dockerfile` — bakes `/app/unicron.toml` with
  `model = "opencode/deepseek-v4.1-flash-free"` (an explicit file value, which
  beats the built-in inside the Compose app container).

The factory's OpenCode servers get the `litellm` provider (baseURL
`http://litellm.internal.earthenwire.com:4000/v1`, model `GLM-5.3-Flash`)
through OpenCode configuration; the Compose image itself ships no provider
configuration and has no credential-free path to the LiteLLM endpoint.

## Goals / Non-Goals

**Goals:**
- The built-in default names the model the factory actually uses:
  `litellm/GLM-5.3-Flash`.
- A fresh `docker compose up` (no `.env`) still runs the planner out of the box.
- Spec and project context stay truthful about which surface guarantees what.

**Non-Goals:**
- No change to resolution precedence, `UNICRON_DEFAULT_MODEL` semantics, or
  provenance reporting.
- No bake of the `litellm` provider configuration into the image.
- No changes to `docker-compose.yml` or role configuration.

## Decisions

**D1: Change only the `DEFAULT_MODEL` constant; keep the Dockerfile bake at
`opencode/deepseek-v4.1-flash-free`.**
The built-in default and the Compose bake serve different instances: the
built-in is the fallback for operator-controlled hosts (where the `litellm`
provider is configured in OpenCode), while the bake must make a fresh Compose
stack run with no provider configuration at all. Baking GLM into the image
would either break out-of-the-box operation or force the image to carry an
internal endpoint and API key — rejected. Alternative considered (bake GLM +
ship provider config in the image) rejected: it couples the shipped image to
operator-internal network names and credentials.

**D2: Amend the spec requirement rather than keep the old wording.**
The current requirement binds *both* the built-in default and the Compose
deployment to the credential-free property. After this change only the Compose
deployment holds it; the delta restates the requirement accordingly and adds a
scenario pinning the built-in default's value and its provider-configuration
prerequisite.

**D3: Test fixtures follow the constant.**
Unit tests that assert built-in fallback already compare against
`DEFAULT_MODEL` and keep working. Fixtures that inline the literal
`opencode/deepseek-v4.1-flash-free` as a *file* value keep it (it is just a
model string there); fixtures that inline it as the *built-in* expectation are
updated to reference `DEFAULT_MODEL` or the new value.

## Risks / Trade-offs

- [Instances relying on the credential-free built-in default (no provider
  configuration for `litellm`) start failing sessions with a provider error.]
  → The failure is surfaced on the ticket like any provider error; the spec
  delta and README state the prerequisite; operators keep the old behavior by
  setting `UNICRON_DEFAULT_MODEL` or a file model.
- [`unicron init` now writes a `unicron.toml` whose default model needs the
  `litellm` provider configured.] → Documented in the README next to the init
  flow; the operator's machines already carry the provider in OpenCode's
  global config.

## Migration Plan

The constant is compiled into the binary, so merging alone does not change an
installed native instance. To adopt the new default, build and deploy a new
binary. To roll it back, revert the constant, then rebuild and deploy the
binary. No migration is needed for Compose's model behavior: the image bake
keeps deepseek.

## Open Questions

None.
