# Tasks: honest-step-completion

## 1. Honest verdicts

- [x] 1.1 Gateway wait result carries the terminal outcome: idle-clean,
  idle-errored (with the error payload), and the existing timeout cases.
  The stub serves an errored-run variant. Verify: wiremock tests cover all
  three outcomes reaching the runner.
- [x] 1.2 Runner mapping: an errored run, an empty transcript, and an
  assistant message without a verdict line all record `Failed` — never
  `Completed` — and count toward the consecutive-failure threshold.
  Verify: unit tests for each case plus the escalation interaction
  (threshold block fires on repeated errored runs).
- [x] 1.3 Stub and e2e fixtures emit verdict lines; audit the workspace
  tests for reliance on the lenient fallback. Verify: `cargo test
  --workspace` and the Playwright suite green with the flip in place.

## 2. Draft linking

- [x] 2.1 Planner prompt documents the verdict format with the change id;
  the runner parses the id from a `completed` verdict on the planner role.
  Verify: unit tests for the parse (present, absent, non-planner role).
- [x] 2.2 Directory-diff fallback: the runner snapshots the factory's
  `openspec/changes/` before the step and, when the verdict carries no id,
  attaches the exactly-one newly created directory with a `proposal.md`;
  zero or several leave the link unset. Verify: unit tests for the
  one/zero/many cases.
- [x] 2.3 Attach mutation: setting the ticket's change link and re-deriving
  the gate inputs reuses the create-with-change derivation; the runner
  calls it after a `completed` verdict and before the advance attempt.
  Verify: integration test — a raw-idea ticket whose planner completes
  with a draft advances to `proposed` (blocked: proposal approval) on the
  same completion flow, with the link visible on the ticket.
- [x] 2.4 Gatekeeper prompt at `proposed` leaves the human-approval gate
  to the system (a passing review ends with `ok` while approval is
  pending; found live: the reviewer enforced the gate itself and reported
  `failed`, one attempt even tried to block the ticket through the API).
  Verify: unit test on the gatekeeper prompt at `proposed`.

## 3. Gates and proof

- [x] 3.1 Full gates: `cargo fmt --check`, `cargo clippy --workspace
  --all-targets`, `cargo test --workspace`, the Playwright suite
  (`cd e2e && npm test`), and `openspec validate --changes --strict`.
- [x] 3.2 Live Compose proof on a fresh stack: a raw-idea ticket's planner
  drafts a change on the shipped default model; the ticket links the
  draft and advances to `proposed` (blocked: proposal approval); after
  approval the pipeline advances through its steps. Verify: exactly one
  session per step, the link on the board, no `Completed` without a real
  transcript. Landed 2026-12-13 on `litellm/GLM-5.3-Flash`: planner
  (draft+link+verdict ok, first try) → gatekeeper ok → blocked
  `proposal_approval` → approve+resume → implementer (runbook committed
  on a change branch) → verifier ok → `verifying`. Exactly one session
  per step (4), link on the board, real transcripts throughout. The
  final `verifying → done` is refused by the DoD gate (unmet: test
  results recorded) — pre-existing gap, nothing in the shipped product
  attaches `test_results`; left standing as evidence.
- [x] 3.3 Errored-run proof at the integration level (wiremock errored
  run): the step records `Failed` with the provider error on the ticket
  and the threshold block fires on repetition. Verify: the ticket's
  failure history shows the error, not a completion.
