# Tasks: enable-opencode-terminal

## 1. OpenSpec planning

- [x] 1.1 Create change branch `change/enable-opencode-terminal` and OpenSpec change `2026-12-21-enable-opencode-terminal`
- [x] 1.2 Write proposal, capability spec delta, design, and these tasks

## 2. Implementation

- [x] 2.1 Enable Axum `ws`, add `tokio-tungstenite` (rustls webpki roots) and `base64` dependencies wired under `ssr`
- [x] 2.2 Implement WebSocket upgrade detection, upstream handshake with mount stripping/auth/header forwarding, subprotocol relay, and message bridge in `crates/server/src/proxy.rs`
- [x] 2.3 Keep non-WebSocket upgrades refused with `501` and return `502` naming the endpoint when the upstream WebSocket handshake fails
- [x] 2.4 Update proxy integration tests for terminal tunneling, mount/query preservation, credentials injection, upstream failure, and non-WebSocket refusal

## 3. Documentation, verification, and archive

- [x] 3.1 Update `README.md` and sync `openspec/specs/service-proxy/spec.md`
- [x] 3.2 Run `cargo fmt --all --check`, `cargo clippy --workspace --all-targets`, hydrate clippy, and `cargo test --workspace`
- [x] 3.3 Validate OpenSpec change with `openspec validate 2026-12-21-enable-opencode-terminal --strict` and archive the change
