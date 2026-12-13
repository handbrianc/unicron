# Tasks

## 1. Proxy foundation

- [x] 1.1 Add the reqwest `stream` feature to `crates/server/Cargo.toml` and expose the client's base URL and basic-auth pair via an accessor on `OpenCodeClient` (`crates/opencode-client/src/lib.rs`). Verify: `cargo build -p unicron-server -p unicron-opencode-client` compiles.
- [x] 1.2 New `crates/server/src/proxy.rs` (ssr): a fallback handler that forwards unmatched requests to the OpenCode base URL — method, path, query, end-to-end headers preserved, hop-by-hop headers stripped, `x-forwarded-host`/`x-forwarded-proto` added, credentials injected when held, request body buffered to an 8 MB cap, response streamed back. Unreachable upstream → 502 naming the endpoint; WebSocket-upgrade requests → 501 with an explanation. Verify: new `crates/server/tests/proxy.rs` covers forwarding (method/path/query/body/headers round-trip against a stub upstream on an ephemeral port), SSE streaming, auth injection (present when credentials are set, absent when not), 502, and 501.
- [x] 1.3 Wire the fallback into `build_router` (`crates/server/src/serve.rs`), after the dashboard's own routes. Verify: `cargo test -p unicron-server --test proxy` passes and `cargo test -p unicron-server --test api` still passes (board routes keep working).

## 2. Factory documents over HTTP

- [x] 2.1 Serve `GET /api/files/openspec/{*path}` from the factory project: resolve inside `{project}/openspec/`, refuse paths escaping it (canonicalize, no `..`/symlink escapes), text content types by extension, 404 when missing. Verify: `crates/server/tests/api.rs` cases — config.yaml content served, `..`/escaped paths refused, missing file 404.

## 3. Board URLs

- [x] 3.1 `crates/server/src/app/board.rs`: the OpenCode deep-link base becomes empty (same-origin) when OpenChamber is unset — `{base}/session/{id}` yields `/session/{id}`; delete the `0.0.0.0`/`[::]` rewrite; the factory-rule line links to `/api/files/openspec/config.yaml` instead of rendering `file://` text. Update the dto field docs (`crates/server/src/dto.rs`). Verify: `cargo build -p unicron-server` and a grep shows no `file://` URL is built in server code.
- [x] 3.2 Update `e2e/tests/board.spec.ts`: the deep-link assertion expects a same-origin href (`/session/…`) that loads through the proxy, and the missing-proposal state renders the factory rule as a link to `/api/files/openspec/config.yaml`. Verify: the Playwright deep-link and missing-proposal tests pass against the e2e stack.

## 4. Deployment and docs

- [x] 4.1 `docker-compose.yml`: drop the `127.0.0.1:4096` publish and rewrite its comment (deep links flow through the dashboard); `README.md`: the URL story — same-origin deep links, the proxy (including the WebSocket limitation and the 502 path), `/api/files/openspec/`, and the note that the credentialed proxy is covered by the existing unauthenticated-dashboard warning. Verify: `docker compose config` parses; README's Quickstart needs no published OpenCode port.

## 5. Integration checks

- [x] 5.1 Full verification pass: `cargo fmt`, `cargo clippy --workspace --all-targets`, `cargo test` (workspace), the hydrate build `cargo clippy -p unicron-server --no-default-features --features hydrate --lib`, and `openspec validate --changes`. Verify: all green; no `file://` string remains in `crates/server/src` or the e2e assertions beyond intentional ones.
