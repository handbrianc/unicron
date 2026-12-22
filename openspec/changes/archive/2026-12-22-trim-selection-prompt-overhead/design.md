# Design

## Context

See `proposal.md` — Why. Current implementation boundaries:

- `crates/config/src/library.rs`: `SidecarDocument.summary` holds the full
  first prose paragraph; `document_catalog()` and `catalog_for_documents()`
  render that full summary under each document heading. Piece headings,
  character lengths, and totals are rendered unchanged.
- `crates/orchestrator/src/runner.rs`: `build_piece_selection_prompt()`
  currently states the budget and asks the model to keep the combined
  selection within it, which invites exact-size arithmetic. `build_task_prompt()`
  carries the shared `## Operating rules` block for every role. The
  deterministic `apply_piece_budget()` prefix trim and `DEFAULT_PIECE_BUDGET_CHARS
  = 12_000` are already in place.
- `README.md` and `openspec/config.yaml` document the token-efficient prompt
  behavior.

## Goals / Non-Goals

**Goals:**
- Cut the repeated document-catalog prompt size with bounded summary excerpts
  without losing document identity, titles, paths, or piece selection fidelity.
- Reduce budget-arithmetic and over-selection reasoning in the piece-pruning
  turn solely through prompt wording; the deterministic prefix budget remains
  the enforcement mechanism.
- Add operating rules that remove the observed redundant workflow-guide reads
  and duplicate build/test runs per role.

**Non-Goals:**
- No change to the piece budget default, budget/trim semantics, parser, model
  defaults/variants, or selection-turn count.
- No change to OpenCode's advertised skills/MCP/tool surface or role agent
  permissions; those require live catalog validation and are a follow-up.
- No change to gate criteria, test-results schema, or intent-proof format.

## Decisions

### D1 — Bounded catalog summary excerpts

Add a public constant `DOCUMENT_CATALOG_SUMMARY_MAX_CHARS = 160` and a helper
`compact_summary(summary, max_chars)` in `crates/config/src/library.rs`.
`SidecarDocument.summary` stays the full first-paragraph summary; both
`document_catalog()` and the document headers in
`catalog_for_documents()` render `compact_summary(&document.summary, cap)`.
When the summary fits within the cap, it is rendered unchanged; otherwise it
is cut to at most `cap` characters at the last whitespace boundary inside the
prefix and ends with `…` (single character), so output length never exceeds the
cap and words are not cut mid-token. If no whitespace boundary exists in the
prefix, the prefix is hard-truncated at the character cap including the
ellipsis.

Alternative considered: truncate at parse time in `document_summary`. Rejected
because the full summary remains useful to other consumers and tests, and the
catalog is the only prompt surface that needs budgeting.

### D2 — Piece-selection prompt economy

Keep the budget statement and necessity-ordering directive in
`build_piece_selection_prompt()`, but replace the “keep combined selection
within the budget” wording with: the runner applies the ordered selection as
a budget prefix, so the agent need not compute exact sums; select only pieces
genuinely necessary and prefer fewer pieces over filling the budget. No code
path changes: `parse_piece_selection()`, `resolve_pieces()`,
`apply_piece_budget()`, warnings, and default budget stay identical.

Alternative considered: auto-truncate at the parser without mentioning budget
prefix semantics. Rejected because the prompt must stay predictable: the model
needs to know the leader-first ordering it produces is what gets applied.

### D3 — Shared operating-rule additions

Add two bullets to the shared `## Operating rules` block in
`build_task_prompt()`:

1. Avoid redundant reading: use at most one OpenSpec workflow guide (skill or
   command) for the step, prefer `openspec instructions` over exploring full
   CLI help, and bound long file/shell output.
2. Avoid duplicate work: do not re-run the same build/test suite within a role
   unless inputs changed.

The “within a role” phrasing preserves independent verifier execution.

Alternative considered: encode these only in role agent definitions. Rejected
because role prompts already centralize operating rules, existing definition
files are preserved by bootstrap, and the rules are generic across roles.

### D4 — Documentation updates

Update `README.md` token/selection description and the `openspec/config.yaml`
implemented-baseline token-efficient-agent-runs note to mention compact catalog
summaries, prefix-budget prompt economy, and the refined operating rules.

## Risks / Trade-offs

- **Truncation hides distinguishing context for similarly named volumes** →
  160-character excerpt preserves the opening purpose sentence(s), while ids
  and titles remain exact; tests assert word-boundary truncation and cap.
- **Encouraging fewer pieces could drop useful guidance** → deterministic
  prefix budget and selection ordering still apply; gate/proof/test behavior
  is unchanged; operators can still tune `UNICRON_BESTPRACTICES_PIECE_BUDGET_CHARS`.
- **Operating rules add a few prompt characters** → small one-time prompt cost
  relative to removing full duplicate workflow guides and redundant suite runs.

## Migration Plan

No migration. Existing configs, prompts, parsers, budgets, and persistence are
backward compatible. Rollback is reverting the branch.

## Open Questions

None.
