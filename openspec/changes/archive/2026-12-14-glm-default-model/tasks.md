# Tasks: glm-default-model

## 1. Built-in default constant

- [x] 1.1 In `crates/config/src/config.rs`, change `DEFAULT_MODEL` to `"litellm/GLM-5.3-Flash"` and update its doc comment to name the LiteLLM gateway and the provider-configuration prerequisite. Verify: `cargo build -p unicron-config` succeeds.
- [x] 1.2 Fix test fixtures that inline the old value as the *built-in* expectation (e.g. the `MINIMAL` template tests in `crates/config/src/config.rs`) so they reference `DEFAULT_MODEL` or the new value; fixtures using the old string as an arbitrary *file* model stay as-is. Verify: `cargo test -p unicron-config` green and `grep -rn "deepseek" crates/config/src/` only matches intentional file-model fixtures.

## 2. Docs and context

- [x] 2.1 Update the shipped-default sentence in `openspec/config.yaml`'s context block: the built-in default (`DEFAULT_MODEL`, and with it the `unicron init` template) is `litellm/GLM-5.3-Flash` requiring `litellm` provider configuration in OpenCode; the Dockerfile bake stays `opencode/deepseek-v4.1-flash-free` so Compose runs out of the box. Verify: the context block names both values and where each applies.
- [x] 2.2 Check `README.md` for statements naming the built-in default's value or promising a credential-free fallback and align them (env/file override remains the escape hatch). Verify: `grep -n "deepseek\|DEFAULT_MODEL" README.md` shows no stale claim.

## 3. Validation

- [x] 3.1 Full workspace check: `cargo test --workspace`, `cargo clippy --workspace`, `cargo fmt --check` green. Verify: all three commands exit 0 (integration tests may skip without Postgres/NATS).
- [x] 3.2 `openspec validate glm-default-model` passes and the delta's scenarios match the implemented behavior (built-in provenance reports `litellm/GLM-5.3-Flash`). Verify: `unicron config check` on a host without file/env model shows the built-in default as `litellm/GLM-5.3-Flash`.
