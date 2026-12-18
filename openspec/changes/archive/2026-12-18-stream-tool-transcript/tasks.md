# Tasks: stream-tool-transcript

## 1. OpenSpec planning

- [x] 1.1 Create change branch `change/stream-tool-transcript` and OpenSpec
  change `stream-tool-transcript`
- [x] 1.2 Write proposal, session-linkage spec delta, design, and these tasks;
  validate with `openspec validate stream-tool-transcript --strict`

## 2. OpenCode client

- [x] 2.1 `crates/opencode-client/src/types/event.rs`: type
  `session.tool.input.delta`, `session.tool.durable`,
  `session.message.content.updated`, and `experimental.job.updated`
  (job info incl. `kind`, `sessionID`, `childSessionID`, `status`), exposing
  them in `KnownEvent` kind/session helpers
- [x] 2.2 `crates/opencode-client/src/lib.rs`: add
  `get_shell_output(shell_id, cursor, limit, directory)` with
  `x-opencode-directory` percent-encoded header and query params; unit tests
  for event decode and wiremock tests for the shell-output request/decode
- [x] 2.3 Add decode tests covering the new event payloads and unknown-event
  fallback

## 3. Server transcript model and passive enrichment

- [x] 3.1 `crates/server/src/dto.rs`: add `TranscriptPart`
  (text/reasoning/tool/subagent) and `parts` on `TranscriptMessage`;
  add `live` on `TranscriptData` (serde defaults for compatibility)
- [x] 3.2 `crates/server/src/state/mapping.rs`: map assistant content parts to
  structured transcript parts (text, reasoning, tool status/input/output/error,
  subagent fields) while keeping `text` compatibility; helpers for tool
  content text/error/pretty input
- [x] 3.3 `crates/server/src/state/mod.rs` (and mapping helpers): make the
  passive transcript read enrich running shell tools with live shell output
  and embed subagent child transcripts (resolved from metadata sessionID),
  set subagent status from active sessions/terminal idle, bound recursion, and
  compute `live`; keep mirrored-store fallback working
- [x] 3.4 Add server API/unit tests for structured tool parts, reasoning,
  live running shell output enrichment, subagent nested transcript/live flag,
  and graceful degradation when shell/child reads fail

## 4. Relay live update hints

- [x] 4.1 `crates/server/src/relay.rs`: publish `TranscriptUpdated` on all
  tool streaming events, `message.content.updated`, and job updates; track
  child→parent mappings from `session.created`/`experimental.job.updated` and
  resolve child-session content events to the linked parent session (cached
  and via `get_session` fallback)
- [x] 4.2 Add relay tests (stub OpenCode HTTP/SSE server) verifying tool
  streaming/content/child events publish transcript updates for the linked
  parent session

## 5. Board transcript UI

- [x] 5.1 `crates/server/src/app/board.rs`: render assistant parts
  (text, reasoning, tool with input/output/error/status, subagent with nested
  child transcript recursively) with live status markers; preserve existing
  `.msg-*` selectors for user/plain messages
- [x] 5.2 Add hydrate-only passive polling while the transcript pane is open
  and `live` is true (interval refetch, cleanup on pane close/unmount)
- [x] 5.3 `crates/server/assets/board.css`: style reasoning, tool, subagent,
  nested transcript, and live status states

## 6. Stub and E2E

- [x] 6.1 `crates/server/examples/stub_opencode.rs`: add shell output
  endpoint/state, streaming tool events, and a simulated subagent child
  session with streaming child output and job updates, driven by `/stub/emit`
- [x] 6.2 `e2e/tests/board.spec.ts`: add browser E2E asserting a running
  tool's output appears/grows and a subagent's child output streams in the
  transcript pane without reload; keep existing 7.4 assertions green

## 7. Verification and archive

- [x] 7.1 `cargo fmt --check`, `cargo clippy --workspace --all-targets`,
  `cargo clippy -p unicron-server --no-default-features --features hydrate --lib`
- [x] 7.2 `cargo test --workspace` and local browser e2e (`npx playwright
  test`, local profile) green
- [x] 7.3 Update `openspec/config.yaml` implemented-baseline context note;
  sync specs and archive change; commit on branch and open PR after checks
