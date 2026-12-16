# Tasks: deepseek-v4-flash-default

## 1. Built-in default and tests

- [x] 1.1 In `crates/config/src/config.rs`, change `DEFAULT_MODEL` to `"litellm/deepseek-ai/DeepSeek-V4-Flash"`. Verify: `cargo build -p unicron-config` succeeds; `validate_model(DEFAULT_MODEL, ...)` accepts the value (add a unit assertion or confirm existing validation test path).
- [x] 1.2 In `crates/orchestrator/src/gateway.rs`'s `model_refs_parse_provider_and_id` test, add the concrete default's split: `model_ref("litellm/deepseek-ai/DeepSeek-V4-Flash")` yields `provider_id = "litellm"`, `id = "deepseek-ai/DeepSeek-V4-Flash"`. Verify: `cargo test -p unicron-orchestrator gateway` passes.

## 2. Docs and context

- [x] 2.1 Update `openspec/config.yaml`'s context block: the built-in default (`DEFAULT_MODEL`, `unicron init` template) is `litellm/deepseek-ai/DeepSeek-V4-Flash`; the Dockerfile bake stays `opencode/deepseek-v4.1-flash-free`. Verify: `grep -n "GLM-5.3-Flash" openspec/config.yaml` is empty.
- [x] 2.2 Update `README.md`'s sentence naming the built-in default to `litellm/deepseek-ai/DeepSeek-V4-Flash`. Verify: `grep -n "GLM-5.3-Flash" README.md` is empty.

## 3. Operator configs (running deployment, not committed)

- [x] 3.1 Update `unicron.toml` (`[defaults] model`) and `.env` (`UNICRON_DEFAULT_MODEL`) to `litellm/deepseek-ai/DeepSeek-V4-Flash`; update the mounted `/home/bchand/.config/unicron/opencode.json` `providers.litellm.models` map to register `deepseek-ai/DeepSeek-V4-Flash` (modelID + name). Verify: files contain the new model and no old one.
- [x] 3.2 `docker compose up -d` (recreate app for the env change) and verify inside the container: `/root/.config/opencode/opencode.json` names the new model, the effective instance default resolves to it, and the gateway reachable from the container serves `deepseek-ai/DeepSeek-V4-Flash`. Verify: `docker compose exec app cat /root/.config/opencode/opencode.json` shows the new model; container env carries `UNICRON_DEFAULT_MODEL=litellm/deepseek-ai/DeepSeek-V4-Flash`.

## 4. Validation

- [x] 4.1 `cargo test --workspace`, `cargo fmt --check`, `cargo clippy --workspace` green. Verify: exit 0.
- [x] 4.2 `openspec validate deepseek-v4-flash-default` passes; archive syncs the factory-configuration spec; `grep -rn "GLM-5.3-Flash"` across tracked files (excluding archive history) is empty. Verify: grep empty.
