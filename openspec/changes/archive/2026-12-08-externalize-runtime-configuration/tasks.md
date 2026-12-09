# Tasks: externalize-runtime-configuration

## 1. Knobs

- [x] 1.1 `crates/config/src/config.rs`: add `ENV_PG_MAX_CONNECTIONS`
  (`UNICRON_PG_MAX_CONNECTIONS`) and `ENV_RUNNER_POLL_MS`
  (`UNICRON_RUNNER_POLL_MS`) consts with docs; add resolver helpers
  following the `reconcile_interval()` pattern, with unparsable values
  erroring at startup (design D1)
- [x] 1.2 `crates/core/src/pg/mod.rs`: `connect` takes `max_connections`;
  no env reads in core
- [x] 1.3 `crates/orchestrator/src/runner.rs`: extract
  `DEFAULT_RUNNER_POLL_MS = 250ms`; `RunnerOptions::default` uses it;
  `crates/server/src/real.rs`: the wiring resolves
  `UNICRON_RUNNER_POLL_MS` (or the default) and drops its inline 250 ms
- [x] 1.4 Tests: knob parsing (valid, absent, unparsable-refused), pool
  size passed through to the pool options

## 2. Const consolidation

- [x] 2.1 `crates/config/src/opencode.rs`: add
  `ENV_OPENCODE_USERNAME` + `DEFAULT_OPENCODE_USERNAME`; document them
  with the password consts
- [x] 2.2 `crates/server/src/state.rs`: delete the local
  `ENV_OPENCODE_*` consts; import `unicron-config`'s; the `"opencode"`
  literal becomes `DEFAULT_OPENCODE_USERNAME`
- [x] 2.3 Root crate: const-equality test pinning
  `unicron_opencode_client::DEFAULT_BASE_URL` /
  `BASE_URL_ENV` to `unicron_config::DEFAULT_OPENCODE_BASE_URL` /
  `ENV_OPENCODE_BASE_URL` (design D2)

## 3. Config hygiene

- [x] 3.1 `crates/opencode-client/src/lib.rs`: `from_env` treats empty as
  unset (`.ok().filter(|v| !v.is_empty())`)
- [x] 3.2 `crates/config/src/config.rs`: authority validation on
  `finished()`'s load path (design D4); openchamber validated, not
  port-normalized, with the asymmetry documented at the normalization site
  (design D3); `ConfigSources` gains `project` and `config check` reports it
- [x] 3.3 Tests: authority-less URLs rejected; openchamber validation;
  empty-env-means-unset for both config and client; project-path
  provenance line

## 4. CLI reuse

- [x] 4.1 `src/main.rs`: `env_opt` helper + `unicron_config::ENV_*` consts
  at the three raw `std::env::var` sites
- [x] 4.2 `src/cli.rs`: `base_url`'s `NotFound` arm reuses
  `Config::fallback(...).bind_addr()`; the `http://` scheme is assembled in
  one place (design D5)

## 5. Docs and verification

- [x] 5.1 `README.md` knobs list + `openspec/config.yaml` context block:
  document `UNICRON_PG_MAX_CONNECTIONS` and `UNICRON_RUNNER_POLL_MS`
- [x] 5.2 `cargo fmt && cargo clippy --workspace --all-features && cargo
  test --workspace` green; grep confirms no remaining
  `std::env::var("…")` literals in `src/` and no duplicated
  `ENV_OPENCODE_*` consts
- [x] 5.3 Live check: `UNICRON_PG_MAX_CONNECTIONS=1 unicron serve` boots
  and serves the board; `UNICRON_RUNNER_POLL_MS=abc unicron serve` refuses
  to start naming the variable
