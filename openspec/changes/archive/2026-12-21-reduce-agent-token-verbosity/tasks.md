# Tasks

## 1. Config and sidecar library

- [x] 1.1 Add piece character-length metadata and total-length rendering to
  `crates/config/src/library.rs` (`SidecarPiece::char_count`, catalog heading
  sizes and total line) and export helpers from `crates/config/src/lib.rs`;
  verify `cargo test -p unicron-config library` covers per-piece and total
  sizes and updated exact catalog expectations
- [x] 1.2 Add environment-only piece-budget parsing
  (`UNICRON_BESTPRACTICES_PIECE_BUDGET_CHARS`, positive integer, empty = unset,
  invalid/zero startup error naming the variable) mirroring
  `runner_poll_ms` in `crates/config/src/config.rs`, add the orchestrator
  default constant `DEFAULT_PIECE_BUDGET_CHARS = 12_000`; verify unit tests
  cover default, override, empty, non-numeric, and zero cases
- [x] 1.3 Accept optional `#variant` model selectors in `validate_model`
  (single `#`, non-empty whitespace-free provider/model/variant, existing
  `<provider>/<model>` rules) and add optional `selection_model` on
  `DefaultsConfig` and `RoleConfig` with resolution precedence role override >
  instance default > role model fallback plus provenance; verify config tests
  cover valid/invalid variants, precedence, fallback, and `config check`
  provenance
- [x] 1.4 Thread resolved selection models and the piece budget into
  orchestrator wiring: extend `RoleModels`/`RunnerOptions` and resolve
  `piece_budget_chars` in `crates/server/src/real.rs` before services connect;
  verify `cargo test -p unicron-orchestrator models` and server wiring tests
  compile and pass
- [x] 1.5 Document the piece budget variable, `#variant` selector,
  `selection_model` config/fallback, and provenance reporting in `README.md`
  and module docs; verify documented examples parse via tests or a config
  check run

## 2. OpenCode client, gateway, and stub

- [x] 2.1 Extend `model_ref` in `crates/orchestrator/src/gateway.rs` to parse
  `<provider>/<model>#<variant>` into `ModelRef.variant` while preserving
  nested `/` in model ids; verify gateway tests cover no variant, variant,
  nested model ids, and invalid references
- [x] 2.2 Add `OpenCodeClient::switch_model(session_id, &ModelRef)` posting to
  `/api/session/{id}/model` in `crates/opencode-client/src/lib.rs` with
  wire-level tests (request path/body/decode and error mapping)
- [x] 2.3 Extend the session gateway port and implementations with
  `switch_model` (OpenCode gateway calls the client; in-memory gateway records
  the active model for tests; default errors when unsupported); verify gateway
  port tests and in-memory runner stack compile and record model changes
- [x] 2.4 Update `crates/server/examples/stub_opencode.rs` to accept
  `POST /api/session/{id}/model`, record switched models, and keep tool-free
  selection/task flows working; verify stub-backed API/E2E smoke tests pass

## 3. Runner prompt economy and selection flow

- [x] 3.1 Enforce the piece budget in `crates/orchestrator/src/runner.rs`:
  render piece lengths/total and budget in the pruning prompt, apply resolved
  pieces in selection order until the budget would be exceeded, omit the
  over-budget piece and all later selections with a warning, and log kept/
  omitted counts and char totals; verify runner tests cover within-budget,
  over-budget prefix omission, exact-fit, and empty selections
- [x] 3.2 Implement selection-model switching in `run_step`: switch to the
  configured selection model before the first tool-free selection prompt,
  restore the task model before the task prompt, and fail the step naming any
  switch/restore failure without delivering later prompts; verify runner tests
  cover configured/unconfigured selection models, none selections, and both
  failure paths
- [x] 3.3 Update selection prompts to require only the marker line, no prose
  explanations, necessity-ordered piece ids, and budget adherence; verify
  runner prompt tests assert the new wording while parser semantics remain
  unchanged
- [x] 3.4 Avoid repeating ticket artifacts in task prompts when selection
  turns already delivered them in the same session (keep applied pieces,
  verifier retry context, role instructions, step ask, verdict protocol);
  preserve full context when no selection turns ran; verify runner tests cover
  both paths and the task-transcript slicing still finds the task prompt
- [x] 3.5 Deduplicate rendered ticket context so a current-state doc appearing
  in supplemental docs is included once (and exact duplicate supplemental docs
  collapse); verify `runner` prompt tests with duplicated design/supplemental
  content assert one copy
- [x] 3.6 Add concise operating rules to task prompts (pinned versions, single
  default decisions, no re-deriving ticket facts, bounded environment probes
  with fallback, CodeGraph scope/direct-read fallback, `cmp`/`sha256sum` byte
  checks) and planner pinning of exact dependency/plugin/command versions in
  `design.md`; verify prompt tests assert each rule for relevant roles
- [x] 3.7 Update `openspec/config.yaml` baseline notes and `README.md` for
  budgeted selection, selection models/variants, prompt economy, and planner
  version pinning; verify `openspec validate reduce-agent-token-verbosity
  --strict` remains clean for the artifacts

## 4. Transcript mirror and fallback

- [x] 4.1 Stop mirroring `session.reasoning.ended` in
  `crates/orchestrator/src/mirror.rs` while keeping assistant text and run
  markers; verify mirror/runner tests assert reasoning events create no stored
  entry and text/run markers still mirror
- [x] 4.2 Filter `speaker = "reasoning"` entries when
  `crates/server/src/state/mod.rs` builds fallback transcript responses from
  the mirror store; verify server tests cover old rows filtered out while
  prompts, assistant text, and run markers remain
- [x] 4.3 Document the live-vs-mirrored reasoning behavior in `README.md` and
  module docs; verify docs match the session-linkage spec wording and e2e
  transcript tests still pass

## 5. Agent definitions, app image, and docs

- [x] 5.1 Add permission rules denying `generate_image`, `generate_video`,
  `browser`, `question`, and `subagent` to fresh role definitions in
  `crates/config/src/agents.rs`; verify agent-definition tests assert each
  denial, required tools stay allowed, and existing definitions are skipped
  without force
- [x] 5.2 Add `diffutils` to `app-toolchain` and copy `uname`, `cmp`, `od`,
  and `base64` (plus ELF deps) into the `app` rootfs in `Dockerfile`; verify
  `docker build --target app` succeeds and a container smoke check runs
  `uname`, `cmp`, `od`, and `base64` while `unicron` minimal target stays free
  of SDKs
- [x] 5.3 Update `openspec/config.yaml` implemented-baseline notes and
  `README.md` for restricted role capabilities, app image utilities, and
  transcript mirror behavior; verify docs match the implemented behavior and
  spec deltas

## 6. Integration verification and measurement

- [x] 6.1 Run `cargo fmt --check`, `cargo clippy --workspace --all-targets`,
  and `cargo clippy -p unicron-server --no-default-features --features hydrate
  --lib`; verify all clean
- [x] 6.2 Run `cargo test --workspace` (including config, orchestrator,
  opencode-client, server fallback tests); verify all green and any
  Postgres/NATS-skipped messages are expected
- [x] 6.3 Run the compose/browser E2E suite (or stub-backed board flow where
  Compose unavailable) and verify board transcripts, tool-free selection
  turns, and model-switch stub paths pass
- [x] 6.4 On the updated stack, rerun the HelloWorld ticket scenario and record
  per-role model turns, tool calls, processed tokens, cache reads, reasoning
  tokens, wall time, and quality gates; verify gates pass, unit/integration
  tests pass, exact CLI bytes match, Lean proof verifies, and compare against
  the baseline (66 turns, 101 tool calls, 2.95M processed, 42,155 reasoning,
  17m28s)

## 7. Archive and PR lifecycle

- [x] 7.1 Sync delta specs into `openspec/specs/`, archive
  `reduce-agent-token-verbosity`, commit on
  `change/reduce-agent-token-verbosity`, push, and open a PR; verify
  `openspec status`/archive output and PR references the measurement results
