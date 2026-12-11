# Tasks: planner-model-config

## 1. Config crate — the override, provenance, and the new default

- [ ] 1.1 Add `ENV_DEFAULT_MODEL = "UNICRON_DEFAULT_MODEL"` beside the other `ENV_*` constants and apply it in `apply_env_overrides`: a non-empty value replaces `[defaults].model`, an empty one is ignored (existing non-empty filter). Verify: unit test — env set beats the file value; env empty falls through.
- [ ] 1.2 Add `default_model: ValueSource` to `ConfigSources`: `Env` when the override applied, `File` when `unicron.toml` set it, `Builtin` otherwise. Verify: unit test asserting the source for all three layers.
- [ ] 1.3 Replace the retired model everywhere in the crate: the `DEFAULT_MODEL` constant, the `unicron init` template's `[defaults] model`, and the template test fixtures — `opencode/grok-code` → `opencode/deepseek-v4.1-flash-free`. Verify: `cargo test -p unicron-config` green and `grep -rn "grok-code" crates/` finds nothing.
- [ ] 1.4 `unicron config check` reports the default model's source (environment / file / built-in default) alongside the endpoints' provenance. Verify: check-output test covering an env-overridden and a file-provided model.

## 2. Deployment wiring

- [ ] 2.1 Dockerfile: the baked `/app/unicron.toml` `RUN printf` writes `opencode/deepseek-v4.1-flash-free`. Verify: `docker compose build app` succeeds and `docker compose run --rm --entrypoint cat app /app/unicron.toml` shows the new model.
- [ ] 2.2 `docker-compose.yml` `app` service: `UNICRON_DEFAULT_MODEL: ${UNICRON_DEFAULT_MODEL:-opencode/deepseek-v4.1-flash-free}` with a comment naming `.env` as the override surface; `e2e-app` intentionally untouched. Verify: `docker compose config` renders the variable and the e2e profile is unchanged.

## 3. Verification and docs

- [ ] 3.1 Live Compose proof: rebuild the stack, create a ticket with intake, and watch the planner session run with the shipped default — no `ModelUnavailableError` in the app/OpenCode logs, a drafted proposal attached, the ticket off `idea`. Verify: board API shows the session's effective model and the advanced status.
- [ ] 3.2 README: document `UNICRON_DEFAULT_MODEL` where the environment overrides and the Compose stack are described (out-of-the-box planner note, `.env` override, free-model rationale). Verify: `grep -n "UNICRON_DEFAULT_MODEL" README.md` hits.
- [ ] 3.3 Update `openspec/config.yaml`'s context block (runtime-knobs / implemented-baseline paragraph) to record the model override and the new shipped default, per the project convention. Verify: the context block names `UNICRON_DEFAULT_MODEL`.
- [ ] 3.4 Full gates: `cargo fmt --check`, `cargo clippy --workspace --all-targets`, `cargo test --workspace`, and the Playwright suite (`cd e2e && npm test`). Verify: all green, e2e still 8/8-style passing with the stub flow untouched.
