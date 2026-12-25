# Tasks

## 1. Configuration and startup gate

- [x] 1.1 Add `ENV_TERMINAL` (`UNICRON_TERMINAL`) and `terminal_enabled(&dyn EnvSource) -> Result<bool, ConfigError>` to `unicron-config`, accepting case-insensitive trimmed `1/true/yes/on` as enabled, unset/empty/`0/false/no/off` as disabled, and refusing other values with an error naming the variable; verify with unit tests in `crates/config/src/config.rs` covering all accepted values, empty/unset, and invalid values.
- [x] 1.2 Add `terminal_enabled: bool` to `AppServices`, resolve it from the environment in `real::start` before touching backing services and in `AppServices::in_memory`, and verify startup refusal on invalid values plus default `false` with unit tests.
- [x] 1.3 Add a startup exposure-warning helper for enabled terminal + non-loopback binds (naming arbitrary command execution as the Unicron process user) and call it from `serve`; verify loopback binds do not warn and non-loopback enabled binds do in `crates/server/tests/bind.rs`.
- [x] 1.4 Wire `UNICRON_TERMINAL: ${UNICRON_TERMINAL:-}` into the Compose `app` environment, document the knob and security boundary in `README.md`, and update `openspec/config.yaml` project context; verify `docker compose config` renders and README text names the knob and opt-in/default-off behavior.

## 2. PTY WebSocket endpoint and static assets

- [x] 2.1 Add pinned `portable-pty = "0.9.0"` to the workspace and server dependencies behind the `ssr` feature; verify `cargo check -p unicron-server` succeeds.
- [x] 2.2 Add the `ssr`-only terminal module with the `/api/terminal` handler: disabled -> `404` refusal before upgrade, same-origin `Origin`/`Host` validation (`403` on missing/malformed/cross-origin) before PTY allocation, WebSocket upgrade, PTY `bash` spawn as the server user/env/cwd with `TERM`, binary I/O, JSON resize validation (`1..=1000`), exit/error notices, and child/PTY cleanup on close; verify with unit tests for origin/control validation and `cargo check`.
- [x] 2.3 Vendor `@xterm/xterm@6.0.0` and `@xterm/addon-fit@0.11.0` browser files plus licenses under `crates/server/assets/terminal/`, add `GET /api/terminal` plus explicit same-origin static routes for `xterm.js`, `addon-fit.js`, `xterm.css`, `terminal.js`, and `terminal.css` in `build_router`, and verify asset responses carry correct content types and no path traversal/allowlist escape is possible in tests.
- [x] 2.4 Add `crates/server/tests/terminal.rs` building the real router on an ephemeral port: disabled endpoint refuses and spawns nothing; missing/cross-origin `Origin` upgrades refused; enabled same-origin WebSocket runs a command in bash and receives its binary output; resize control updates PTY dimensions; closing/closing the shell exits reaps the child; PTY/spawn failure path reports an error notice and closes; verify `cargo test -p unicron-server --test terminal` passes.

## 3. Dashboard terminal UI and E2E

- [x] 3.1 Add serde-defaulted `terminal_enabled: bool` to `BoardData`, populate it in `AppServices::board()`, and verify board JSON/SSR includes false by default and true when enabled with unit/integration tests.
- [x] 3.2 Build the dashboard terminal UI per design D5: accessible topbar toggle and dismissible panel only rendered when `terminal_enabled`, theme-token styling for light/dark, status/error/exit area, and `terminal.js` for on-demand local xterm loading, fit/resize, WebSocket lifecycle, binary I/O, and Escape/close teardown; verify SSR unit tests cover enabled/disabled markup and `cargo check` passes for both SSR and hydrate (`cargo clippy -p unicron-server --no-default-features --features hydrate --lib --target wasm32-unknown-unknown -- -D warnings`).
- [x] 3.3 Add Playwright E2E coverage: enabled dashboard opens the terminal, runs a unique command visible in output, closes via button/Escape and tears down the socket; disabled dashboard hides the terminal control; verify terminal follows theme and fits narrow viewport; configure the dev E2E server to enable the terminal for this spec; verify the relevant Playwright tests pass.

## 4. Integration validation, docs, and archive

- [x] 4.1 Run `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, hydrate clippy, and `cargo test --workspace`; record and fix all failures.
- [x] 4.2 Validate the change strictly with `openspec validate host-shell-terminal --strict`, sync/archive the change into `openspec/specs/` per the OpenSpec workflow, and verify archive completes without leaving active-change artifacts.
- [x] 4.3 Review the final diff against `main`, write/update `README.md` notes if behavior changed during implementation, commit on the change branch, and open a pull request for review (no PR watcher).
