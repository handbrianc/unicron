# Proposal: compose-opencode-provider

## Why

The Compose deployment's OpenCode server runs inside the `app` container with
no provider configuration: the image bakes none and factory projects carry
none. An operator who points `UNICRON_DEFAULT_MODEL` at the factory's gateway
model (e.g. `litellm/GLM-5.3-Flash`) therefore gets sessions that fail with
`Model unavailable: litellm/GLM-5.3-Flash` — observed 2026-12-14 19:08 UTC,
where three planner attempts failed in seven seconds and the ticket escalated
to `blocked` — while the identical model reference runs fine on a host-installed
OpenCode whose global config registers the provider. Nothing in the repo tells
an operator how to supply the provider configuration, or how to recognize this
failure signature.

## What Changes

- README gains a deployment note under the default-model paragraph: how to give
  the `app` container's OpenCode its provider configuration — write a
  provider-only `opencode.json` outside the repo and bind-mount it (read-only)
  at `/root/.config/opencode/opencode.json` (the container runs as root, so
  that is OpenCode's global config path), e.g. via a `docker-compose.override.yml`;
  includes the provider block shape (`package`, `settings.baseURL`,
  `settings.apiKey`, `models`) and the `Model unavailable: <provider>/<model>`
  failure signature.
- `docker-compose.yml`: a comment on the `UNICRON_DEFAULT_MODEL` environment
  entry pointing at that README note, so the trap is visible where the knob is
  set.
- `.gitignore`: ignore `docker-compose.override.yml` — operator-local, the same
  treatment `unicron.toml` and `.env` already get.
- No Rust/code changes; no behavior change to unicron itself. The built-in
  default model value, the Compose bake, and the model-resolution precedence
  chain are untouched.

## Capabilities

### New Capabilities

(none)

### Modified Capabilities

(none — documentation-only change; `skip_specs: true`)

## Impact

- `README.md`: one deployment note near the existing default-model paragraph.
- `docker-compose.yml`: one comment line at the `UNICRON_DEFAULT_MODEL` entry.
- `.gitignore`: one line (`docker-compose.override.yml`).
- No source, test, or spec changes; the running deployment fix itself
  (the mounted config) is operator-owned and stays out of the repo.
