# Design: honest-step-completion

## Context

The planner-model-config proof (2026-12-11/12) showed both defects live:
every run that day ended with OpenCode's `provider.free-limit` error, and
the runner still recorded `Completed` — the leg-B ticket ran
gatekeeper → implementer → verifier to `verifying` with zero bytes written
to the factory. Leg A's planner draft (after the limit reset) proved the
opposite half: the draft lands in `openspec/changes/<id>/`, but the ticket
has no link, so the advance is refused and the ticket stays `idea`.

## Decisions

### D1 — The wait result carries the terminal outcome

The completion poll already fetches the session detail each tick; the
terminal `idle` message there carries `outcome: "failed"` and the error
payload (observed in the proof's raw session dump). The gateway's wait
result is extended to return the terminal outcome — idle-clean, idle-
errored (with the error), or the existing timeout cases — instead of a
bare idle signal. The runner maps an errored outcome straight to
`Verdict::Failed` without consulting the transcript, so the error's cause
(reported on the ticket) does not depend on what the mirror preserved.

### D2 — No verdict marker is a failed step

`parse_verdict`'s fallback flips from `Completed` to `Failed` for both
empty cases: no assistant message, and an assistant message without a
verdict line. A finished-but-silent run is a protocol violation, and the
escalation engine (consecutive-failure counter, threshold block) is the
existing handler for that. The e2e stub must emit verdict lines after this
change — today's flow may silently rely on the lenient fallback, so the
stub and its fixtures are updated in the same change and the Playwright
suite re-run.

### D3 — The change id rides the verdict line

The planner's prompt is extended: the final verdict line carries the
drafted change id, e.g. `unicron-verdict: ok: planner-draft-proof` (the
existing `unicron-verdict:<head>:<detail>` shape — no new marker, and no
new head: `ok` is the completion head every role already reports, so an
unrecognized head stays a failed step under D2). The runner parses the
detail when the role is the planner and the head is `ok`; a detail that
cannot be a change id counts as no id, and the directory diff decides
instead.

The gatekeeper at `proposed` gets the mirror-image clarification (found
live on the proof stack: the reviewer read the absent human approval as
an unmet DoR criterion and reported `failed: DoR not met - human
proposal approval is absent`, which the escalation engine counts as a
failed review step — one attempt even tried to block the ticket through
the API). The approval gate belongs to the runner's gate decider, not
the reviewer: when the review criteria pass, the gatekeeper ends with
`ok` even though the ticket is not approved yet, and the system blocks
it for proposal approval on its own.

### D4 — Directory-diff fallback, exactly-one rule

Before the step starts, the runner snapshots the factory's
`openspec/changes/` listing (or equivalently uses the step's start time as
an mtime floor). After completion, if the verdict carried no id, the
change directories newly created during the step are considered; exactly
one with a `proposal.md` is attached, zero or several leave the link
unset. Models are flaky (D1 exists because of that), so the fallback must
not depend on the model's cooperation, and it must never guess.

### D5 — Attach reuses the create-with-change path

Setting the link is a server mutation that mirrors `ticket create --change`:
write the change id on the ticket and re-derive the gate inputs from the
factory's on-disk artifacts (proposal present, checklist atomicity, design
current-state doc). Reusing that derivation keeps the gate inputs
identical to a human-created linked ticket. The runner calls it after a
`completed` verdict and before the advance attempt, so the same completion
flow that today records a refusal instead records the advance.

### D6 — Interplay with the in-flight guard

The attach lands in the same step-end save as the verdict, so the
reconcile's in-flight guard ("session newer than the ticket's last save")
sees the save immediately; no extra window opens. If the attach fails
(e.g. the draft directory vanished), the step still completes with the
refusal recorded — matching today's behavior for a missing link.

## Risks

- The lenient `Completed` fallback may be load-bearing in tests beyond the
  stub; the workspace test suite is re-run with the flip and every newly
  failing case is either a fixture needing a marker or a real expectation
  change.
- A planner that drafts but forgets the id AND touches no new directory
  leaves the ticket unlinked — the refusal path is preserved and the
  failure is visible on the ticket rather than silent.
