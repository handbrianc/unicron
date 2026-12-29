# Tasks

## 1. CLI wrapper and bridge lifecycle

- [x] 1.1 Add `src/compose.rs` with `.env` loading, env precedence, bridge
  endpoint/map/token resolution, path expansion, and pure plan types.
- [x] 1.2 Implement reachability probe (`HostToolBackend::probe`) reuse path.
- [x] 1.3 Implement cross-platform detached `host-bridge` spawn (Unix
  `setsid`, Windows creation flags), log/PID files, readiness polling with
  early-exit/timeout handling, and cleanup on failure.
- [x] 1.4 Add `Command::Up` / `UpArgs` to `src/main.rs` to ensure the bridge
  and forward trailing args and status to `docker compose up`.

## 2. Server startup warning

- [x] 2.1 Probe a configured external host bridge with a bounded wait at
  `unicron serve` startup and log a non-fatal warning naming endpoint and
  remediation when unreachable.

## 3. Tests

- [x] 3.1 Add `src/compose.rs` unit tests for env/.env precedence, endpoint
  and map resolution, TCP token/bind derivation, and error cases.
- [x] 3.2 Add `tests/compose_up.rs` Unix integration test with a fake Docker
  script proving the bridge starts before `docker compose up`, stays reachable
  via `host-exec`, and is reused on a second run (with cleanup).

## 4. Documentation and OpenSpec context

- [x] 4.1 Update `README.md` quickstart and host tool bridge section to use
  `unicron up -d` and document auto-start, TCP settings, logs/PIDs, and manual
  fallback.
- [x] 4.2 Update `openspec/config.yaml` project context with the Compose
  bridge auto-start behavior.

## 5. Validation

- [x] 5.1 Run `cargo fmt --all --check`, workspace clippy, relevant tests,
  OpenSpec validation, then archive the change and open a PR.
