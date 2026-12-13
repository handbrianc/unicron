# Tasks: planner-model-config

## 1. Config crate — the override, provenance, and the new default

- [x] 1.1 Add `ENV_DEFAULT_MODEL = "UNICRON_DEFAULT_MODEL"` beside the other `ENV_*` constants and apply it in `apply_env_overrides`: a non-empty value replaces `[defaults].model`, an empty one is ignored (existing non-empty filter). Verify: unit test — env set beats the file value; env empty falls through.
- [x] 1.2 Add `default_model: ValueSource` to `ConfigSources`: `Env` when the override applied, `File` when `unicron.toml` set it, `Builtin` otherwise. Verify: unit test asserting the source for all three layers.
- [x] 1.3 Replace the retired model everywhere in the crate: the `DEFAULT_MODEL` constant, the `unicron init` template's `[defaults] model`, and the template test fixtures — `opencode/grok-code` → `opencode/deepseek-v4.1-flash-free`. Verify: `cargo test -p unicron-config` green and `grep -rn "grok-code" crates/` finds nothing.
- [x] 1.4 Share built-in fallback resolution between sessions and `unicron config check`, which reports the default model's source (environment / file / built-in default) alongside the endpoints' provenance. Verify: check-output tests covering an env-overridden, file-provided, and absent model.

## 2. Deployment wiring

- [x] 2.1 Dockerfile: the baked `/app/unicron.toml` `RUN printf` writes `opencode/deepseek-v4.1-flash-free`. Verify: `docker compose build app` succeeds and `docker compose run --rm --entrypoint cat app /app/unicron.toml` shows the new model.
- [x] 2.2 `docker-compose.yml` `app` service: `UNICRON_DEFAULT_MODEL: ${UNICRON_DEFAULT_MODEL:-}` with a comment naming `.env` as the override surface; `e2e-app` intentionally untouched. Verify: `docker compose config` passes empty values through and the e2e profile is unchanged.

## 3. Verification and docs

- [x] 3.1 Live Compose proof: rebuild the stack, create a ticket from the intake, and watch the planner session run with the shipped default — no `ModelUnavailableError` in the app/OpenCode logs, the planner's draft written into the factory repo, and the ticket single-flight while it runs. Verify: board API shows the session's effective model; the drafted change exists in the factory; the ticket holds one session and one recorded refusal. (The advance off `idea` needs the draft-linking mechanism — a separate change, per the 2026-12-11 scope decision.) *(Proven 2026-12-12: `planner-draft-proof` drafted into the factory ~2 min in on `opencode/deepseek-v4.1-flash-free`; one session, one refusal, no model errors.)*
- [x] 3.2 README: document `UNICRON_DEFAULT_MODEL` where the environment overrides and the Compose stack are described (out-of-the-box planner note, `.env` override, free-model rationale). Verify: `grep -n "UNICRON_DEFAULT_MODEL" README.md` hits.
- [x] 3.3 Update `openspec/config.yaml`'s context block (runtime-knobs / implemented-baseline paragraph) to record the model override and the new shipped default, per the project convention. Verify: the context block names `UNICRON_DEFAULT_MODEL`.
- [x] 3.4 Full gates: `cargo fmt --check`, `cargo clippy --workspace --all-targets`, `cargo test --workspace`, and the Playwright suite (`cd e2e && npm test`). Verify: all green, e2e still 8/8-style passing with the stub flow untouched.

## 4. Amendment: the runner waits for the agent run to finish

The live proof (task 3.1) surfaced a second out-of-the-box breaker in the
same flow: the shipped OpenCode build answers the prompt POST as soon as the
prompt is recorded (~8 ms, probed 2026-12-11) instead of holding it until
the run finishes. The step then read an empty transcript, parsed a
`Completed` verdict, and the idea→proposed advance was refused by the
proposal gate — the ticket parked in `idea` awaiting a human (reproduced
twice). The runner now waits for completion explicitly, and the reconcile no
longer piles up duplicate triggers while a step runs (4.5).

- [x] 4.1 Gateway completion poll: `OpenCodeSessionGateway::send_prompt`
  waits for the session detail's `time.idle` before returning — bounded
  wait, retried probes, 404 fails fast — and caps the prompt POST itself, a
  delivery timeout falling through to the poll instead of re-delivering.
  Verify: wiremock unit tests — busy→idle flip, never-idle timeout, slow
  delivery fall-through, deleted-session fail-fast.
- [x] 4.2 The e2e stub serves `GET /api/session/{id}` with `time.busy` /
  `time.idle` (set synchronously with the answer; the stub's step policy is
  untouched). Verify: the Playwright suite passes with the poll active
  against the stub.
- [x] 4.3 Spec delta for `agent-orchestration` (completion wait, bounded
  timeout, delivery fall-through) and design D5. Verify: `openspec validate
  --changes --strict`.
- [x] 4.4 Re-run the gates and the live proof: workspace tests, clippy/fmt,
  the Playwright suite; then a fresh Compose stack — the planner session
  runs the shipped default, the poll waits for the session's real end, and
  every step holds single-flight. Verify: board API shows the session's
  effective model; the factory holds the planner's draft; sessions and gate
  results stay at one per ticket. (The advance off `idea` is out of scope
  here — no attach mechanism; separate change per the 2026-12-11 scope
  decision.) *(Proven 2026-12-12 on the re-run: the save lands only after
  the run's real end; 1 session / 1 refusal on the idea ticket, 1 session
  per step on the pipeline leg.)*
- [x] 4.5 The reconcile holds a work trigger while the role's step is in
  flight: a session opened after the ticket's last save (within the
  gateway's step-duration bound) suppresses the re-derived trigger; past
  the bound it is a crashed step and the trigger flows again. Verify: unit
  tests on the guard, and the live proof shows one planner session for one
  idea ticket — not a per-interval pile-up.
