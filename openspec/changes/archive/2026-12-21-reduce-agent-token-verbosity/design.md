# Design

## Context

See `proposal.md` — Why and the capability specs for required behavior. The
current implementation is grounded in:

- `crates/config/src/library.rs`: documents and pieces, `document_catalog()`,
  `catalog_for_documents()`, `resolve_pieces()`.
- `crates/config/src/config.rs`: per-role/default model resolution, validation,
  environment-only tuning parsers (`pg_max_connections`, `runner_poll_ms`),
  provenance reporting.
- `crates/orchestrator/src/runner.rs`: two tool-free selection prompts
  (`unicron-documents:` then `unicron-pieces:`), prompt rendering
  (`push_ticket_details`, `build_prompt_with_sections`), and role step flow.
- `crates/orchestrator/src/gateway.rs` + `crates/opencode-client`: OpenCode
  session creation, permissions toggling for tool-free prompts, message reads.
  `ModelRef` already has an optional `variant` field, but the gateway parses
  only `<provider>/<model>`.
- `crates/orchestrator/src/mirror.rs`: persisted mirror entries for assistant
  text, reasoning, and idle markers; `crates/server/src/state/mod.rs` uses the
  mirror as fallback when OpenCode is unreachable.
- `crates/config/src/agents.rs`: seeded role agent definitions; bootstrap
  skips existing files unless forced.
- `Dockerfile`: scratch `app` runtime copies selected utilities; `uname` and
  `cmp` are currently absent, producing the repeated `/opt/.../mvn: uname: not
  found` warning and limiting byte verification.

OpenCode V2 docs confirm model selectors support `provider/model#variant`,
`POST /api/session/{id}/model` changes the model for the next model call, and
agent permissions can deny actions such as `generate_image`, `browser`,
`question`, and `subagent`.

## Goals / Non-Goals

**Goals:**
- Reduce generated reasoning tokens, cached context, and selection-turn count
  or cost without mutating role tasks, gates, or verification evidence.
- Make token-related knobs operator-tunable (piece budget, selection model,
  per-role variants) with safe defaults and no breaking config changes.
- Keep role behavior deterministic and auditable; preserve live reasoning
  visibility while trimming persisted transcript bloat.

**Non-Goals:**
- Do not change the ticket pipeline, gate criteria, proof format, or
  test-results schema.
- Do not edit sidecar bestpractices content or repository guidance; selection
  remains agent-driven from sidecar pieces.
- Do not install application-project SDKs/toolchains in the app image.
- Do not merge implementer and verifier roles or remove any independent
  verification step.
- Do not retroactively delete existing mirrored rows; fallback reads filter
  them.

## Decisions

### D1 — Piece sizes and budget enforcement

`SidecarPiece` exposes a character count (`text.chars().count()`, consistent
with UTF-8/user-facing markdown length) via a helper/method.
`catalog_for_documents()` renders each piece heading with its length (for
example `[id] heading (1234c)`) and a final total line with the summed length
of all listed pieces; tests that assert exact catalog text are updated.

`DEFAULT_PIECE_BUDGET_CHARS = 12_000` lives in the orchestrator (next to
runner tuning). `crates/config` adds `ENV_BESTPRACTICES_PIECE_BUDGET_CHARS =
"UNICRON_BESTPRACTICES_PIECE_BUDGET_CHARS"` and a parser
`piece_budget_chars(env, default)` mirroring `runner_poll_ms`: empty = unset,
non-numeric or zero = startup error naming the variable. `server/src/real.rs`
resolves it before any backing service connects and passes it in
`RunnerOptions` as `piece_budget_chars` (default `12_000` in
`RunnerOptions::default`).

The piece-pruning prompt includes the budget and asks for ids ordered by
necessity. The runner resolves pieces via existing `resolve_pieces()` (dedupe
+ ancestor subsumption preserved), then applies a prefix budget: accumulate
pieces in selected order; at the first piece whose length would exceed the
remaining budget, omit it and all later selections, log a warning with omitted
ids/count and kept total chars, and render only kept pieces. If `none` or
empty selection, nothing is applied. The total/selected lengths are logged for
measurement.

Alternative considered: reject over-budget selection as a step failure. That
turns a cost guardrail into a reliability failure; prefix trimming with a
warning preserves progress and existing unknown-id tolerance. Ordering by
necessity makes the deterministic truncation predictable.

### D2 — Model variants and selection model

`validate_model()` accepts optional `#variant`: split at the single `#`
(more than one `#` rejected); provider/model/variant non-empty and
whitespace-free, provider/model includes the existing `/` rule. `model_ref()`
in `gateway.rs` parses `<provider>/<model>#<variant>` into `ModelRef` with
`variant: Some(...)`, preserving model ids with extra `/` segments (split
provider at first `/`, variant at last/first `#`; validate model id does not
contain `#` beyond separator).

Config structs gain optional `selection_model: Option<String>` on
`DefaultsConfig` and `RoleConfig`; existing `deny_unknown_fields` stays
backward compatible. Validation applies `validate_model` to every configured
selection model. Add accessors returning both value and source: role override >
instance default > role model fallback (`None` value means use role model;
`config check` reports "selection model: role override|instance default|role
model fallback"). `RoleModels` stores each role's task model and optional
selection model.

`OpenCodeClient` gains `switch_model(session_id, &ModelRef)` posting
`{"model": ...}` to `/api/session/{id}/model` (204 expected). Add a
`SessionGateway::switch_model(&self, session_id, model: Option<&str>)` port
method (default backend error for gateways that do not support it, like
`send_prompt_without_tools`; in-memory gateway records/switches its model in
tests). In `run_step`:

1. Session opens with the role task model (existing behavior).
2. If library is non-empty and selection model exists, call `switch_model` to
   the selection model before the document-selection prompt. Failure fails the
   step naming the switch failure and sends no prompt.
3. Run existing document/piece selection flow, including `none`/unknown/
   protocol paths.
4. Before delivering the task prompt, restore the task model via
   `switch_model`; failure fails the step naming the restore failure and sends
   no task prompt.
5. With no library or no selection model, no switch calls occur.

Note: selection turns stay in the same session, preserving ticket context and
audit linkage; model switching changes only the next model call per OpenCode
API. Stub OpenCode accepts `POST /api/session/{id}/model` and records model
switches so integration/E2E flows remain compatible.

### D3 — Prompt economy and deduplication

- When selection turns ran (library non-empty), the task prompt omits the
  repeated ticket intro/proposal/supplemental/current-state details already
  present in earlier user messages of the same session. It includes the
  applied pieces (if any), any verifier retry failure section, role-specific
  instructions (verdict grammar, planner/gatekeeper/verifier specifics), the
  step ask, and verdict protocol. A short line tells the agent to use the
  ticket context already in the session.
- When no library is configured/loaded, `build_prompt_with_sections` keeps
  delivering full ticket context as today.
- `push_ticket_details` deduplicates artifacts: if current-state documentation
  content equals one of the supplemental docs (by trimmed content), include it
  only once; also dedupe exact duplicate supplemental doc contents. This
  removes the design.md duplication observed in prompts without changing the
  ticket's stored link/UI docs.
- Selection prompts add: reply with only the marker line, do not include prose
  or explanations, and for pieces order ids by necessity and stay within the
  stated budget.
- A shared, concise operating-rules paragraph is included in task prompts:
  honor pinned versions, choose one default when spec determines it, don't
  re-derive ticket facts, don't probe speculatively and fall back once after a
  missing utility, use CodeGraph only for non-trivial symbol lookup and read
  directly for small/new repos or missing source, and use `cmp`/`sha256sum`
  byte checks. The planner branch adds: `design.md` must pin exact versions of
  direct dependencies, build/test plugins, and named toolchain commands, or
  the exact project-provided resolution rule. Implementer/verifier/gatekeeper
  prompts direct using those pins instead of researching latest.
- Operating rules live in the runner prompt builder, not project AGENTS.md or
  sidecar content, preserving the sidecar as the single guardrail source and
  not rewriting existing project AGENTS.md.

### D4 — Lean role agent permissions

`crates/config/src/agents.rs` role frontmatter adds permission rules denying
`generate_image`, `generate_video`, `browser`, `question`, and `subagent`
actions with resource `*`. All other actions remain allowed by OpenCode's
default policy, including `read`, `edit`, `glob`, `grep`, `shell`, `skill`,
`webfetch`, `websearch`, `execute`, and MCP tools (`codegraph`/`context7`).
These deny capabilities roles do not use and reduce exposed catalog surface
while preserving needed work tools. Bootstrap's existing skip-existing
behavior is preserved, so hand-tuned/older project definitions are not
overwritten; fresh installs and `unicron init` get the updated definitions.

Note: OpenCode permission action names for media/browser follow the V2 docs;
implementation validates the generated definitions against a live OpenCode
tool catalog during apply and falls back to the documented action spelling if
a plugin exposes a different action name. No guarantee is made that every
upstream plugin stops listing tools; the objective is denying unused
capabilities and shrinking the advertised catalog where supported.

### D5 — Mirrored transcripts omit reasoning

`mirror.rs::transcript_entry` stops mapping `SessionReasoningEnded` events to
persisted entries (returns `None`); text-ended and execution run markers are
unchanged. Live transcript reads through `server/src/state/mapping.rs` keep
mapping OpenCode `KnownContent::Reasoning` parts to `TranscriptPart::Reasoning`
(UI collapsible rendering unchanged). On fallback in
`server/src/state/mod.rs::transcript`, filter out entries whose `speaker` is
`reasoning` when converting mirrored rows into `TranscriptMessage`s, so old
database rows are also hidden from fallback responses. Existing mirror/runner
tests asserting reasoning mirroring are updated to assert it is skipped;
server fallback tests cover filtering.

Alternative considered: add an API query flag/UI toggle for reasoning. That
changes UI/session-linkage surface for no LLM-token benefit; live reasoning is
already collapsed and can remain from OpenCode, while the mirror only serves
as snapshot fallback. Skipping mirror persistence directly removes the 94%
transcript character bloat with minimal behavior change.

### D6 — App image utilities

Extend `app-toolchain` apt install with `diffutils` (for `cmp`; coreutils
provides `uname`/`od`/`base64` in Debian) and add `uname`, `cmp`, `od`,
`base64` to the rootfs copy loop and `copy_elf_deps` binary list. This stays
within the stack-agnostic rule: general POSIX/core inspection utilities, not
language SDKs. The default minimal `unicron` target remains unchanged; the
`app`/`e2e` images get them. Build/run smoke commands verify `uname`, `cmp`,
`od`, `base64` exist and the Maven wrapper's `uname` warning disappears.

### D7 — Test and measurement strategy

- Config tests: piece lengths/totals catalog; budget env parser
  default/override/invalid/zero/empty; model reference `#variant` validation;
  selection model resolution precedence/provenance.
- Orchestrator tests: selection model switch/restore calls and failure paths;
  piece catalog budget text; over-budget prefix omission/warning; prompt
  context omission after selection vs full context without selection; dedupe
  of duplicated current-state doc; operating-rule/planner-pin text; mirror
  reasoning skip.
- OpenCode-client/gateway/server tests: model variant wire encode/decode,
  switch-model client request, stub endpoint, fallback reasoning filter,
  agent definition permission frontmatter.
- After apply, run the HelloWorld flow on the updated stack (or stub where
  live model unavailable) and compare with the baseline: 66 model turns, 101
  tool calls, 2,951,028 processed tokens, 2,637,872 cache reads, 42,155
  reasoning tokens, 17m28s wall time; quality checks remain all gates passed,
  unit/integration tests pass, exact CLI bytes, Lean proof verified. Record
  results in the change/PR notes.

## Risks / Trade-offs

- **Budget truncation drops useful guidance** → prompt exposes sizes/budget
  and asks for necessity order; default is generous for small tickets;
  operator override; log omitted ids; monitor gate outcomes.
- **Selection model/variant unresolvable** → OpenCode switch failure fails the
  step clearly naming the model; config validates syntax only (variant
  availability is provider-specific); README documents valid model/variant
  examples and operators can leave selection_model unset.
- **Task prompt relying on earlier selection context** → same-session history
  is retained and OpenCode doesn't discard it in a step; if compaction occurs
  the summary retains ticket requirements; no-library path still sends full
  context. Add explicit "ticket context already above" sentence.
- **Denied capabilities break a future role need** → permissions are in role
  definitions and can be hand-tuned/extended; current roles do not use media,
  browser, questions, or subagents; bootstrap preserves existing definitions.
- **Mirrored fallback loses raw reasoning** → intentional reduction of stored
  transcript bloat; live OpenCode transcript retains reasoning and deep links
  still show it; raw reasoning remains available in OpenCode data while
  retained.
- **Dockerfile utility additions** → small packages/binaries; verify app
  target build and runtime smoke; minimal target unchanged.

## Migration Plan

No persistent schema migration. Existing `unicron.toml` files work unchanged:
new optional `selection_model` fields default to role model; model ids without
`#` behave as before; new env var defaults to 12,000 chars. Old mirrored
reasoning rows remain in Postgres but fallback API filters them; no data loss
of text/run markers. To roll back, revert the change branch; config/env are
backward compatible, agent definitions only affect fresh installs, and Docker
image returns to prior utility set.
