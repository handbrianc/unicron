# Design

## Context

`check_definition_of_ready` validates the attached `VerificationPlan` through
`validate_planned_suite`. The `required` flag currently only controls whether a
missing suite refuses; when a suite is present, every field is checked the same
way regardless of whether the suite is optional. A non-dashboard ticket whose
planner included an explicit not-applicable browser E2E entry (`command:
"n/a"`, `runnable: false`, empty `test_paths`) therefore refused the gate on
E2E path and runnability criteria.

The refusal is recorded on the ticket as a `GateResult` and a `gate_failed`
event, but `TicketDetail` does not expose the latest refused Definition of Ready
result. The board drill-down shows the verification plan and other audit
sections without saying that the gate refused or which criteria are unmet.

## Goals / Non-Goals

**Goals:**

- Make optional browser E2E entries on non-dashboard tickets harmless when they
  are omitted or explicitly marked not applicable, without weakening required
  suites or repository-relative path safety.
- Make Definition of Ready refusal criteria specific enough to act on and show
  the latest refusal in the board drill-down and ticket detail API.
- Keep the wire DTO backward compatible with older fixtures.

**Non-Goals:**

- Changing how required suites are defined or how Definition of Done judges
  recorded results.
- Adding new database columns or migrations (gate results already persist on
  the ticket aggregate).
- Changing the runner's refused-ready escalation/wait semantics beyond log
  clarity.

## Decisions

### D1 — Optional suites validate only listed paths

`validate_planned_suite` keeps strict command, non-empty repository-relative
test-path, runnable, and evidence checks for required suites (unit and
integration always; browser E2E when dashboard-facing). When a suite is not
required:

- absent suite is accepted;
- present suite returns successfully after validating only its listed
  `test_paths` (a recorded absolute, escaping, URL-like, or `tmp/` path still
  refuses);
- an explicit not-applicable entry with `runnable: false` and no paths is
  accepted.

This preserves the existing path-safety guarantee for all named paths while
stopping optional E2E placeholders from refusing ready tickets.

### D2 — Specific refusal criteria

Refusal messages remain stable enough for existing tests but include concrete
details: the verification-plan input, the affected suite, missing fields, the
offending invalid path value(s), and recorded blocker evidence for unrunnable
required suites. This helps an operator fix the exact artifact or environment
gap instead of decoding a generic criterion.

### D3 — Expose the latest refused DoR result

Add a `GateRefusalDto` (`gate`, `unmet_criteria`, `decided_by`, `at`) to the
wire DTOs and a serde-defaulted `definition_of_ready_refusal` field to
`TicketDetail`, populated from the ticket's latest Definition of Ready
`GateResult` when it was refused. The board drill-down renders a dedicated
"Definition of Ready failed" section listing every criterion and the timestamp.
Once a later approval succeeds, the latest result is approved and the field is
absent.

### D4 — Clarify optional browser E2E in prompts

The shared verification-plan prompt shape states that browser E2E is included
for dashboard-facing tickets and may be omitted or explicitly marked not
applicable otherwise. The prompt keeps the exact snake_case schema and
repository-relative path warning.

## Risks / Trade-offs

- **Optional suite carries a typo or invalid path** → listed optional paths are
  still validated, so invalid paths continue to refuse the gate with the
  offending value named.
- **Older persisted/fixture ticket detail JSON lacks the new refusal field** →
  the DTO field is serde-defaulted to `None`.
- **Refusal details could become noisy in the UI** → the section appears only
  when the latest DoR result was refused, and lists only the unmet criteria.

## Migration Plan

No database migration. The refusal is derived from already persisted gate
results; deploy the server binary and WASM dashboard asset update. Rollback is
reverting the change; old rows decode unchanged.
