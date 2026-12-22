# Proposal

## Why

The last end-to-end HelloWorld run preserved quality (all gates passed, tests
and exact CLI bytes passed, Lean proof verified) and cut processed tokens 61.5%
from the recorded baseline, but transcript evaluation found three remaining
avoidable overheads: the two-turn bestpractices selection phase consumed ~19%
of processed tokens and ~36% of model-turn wall time; the document catalog
alone was ~13k characters per role; and agents loaded redundant guidance and
re-ran suites. These costs recur on every ticket while selected guidance
quality must not regress.

## What Changes

- **Compact document catalogs**: document selection prompts show a bounded
  first-paragraph summary excerpt (word-boundary truncated, ellipsis-marked)
  instead of the full summary, in both the document catalog and the
  selected-document headers of the piece catalog. Document ids, titles, paths,
  piece ids, lengths, and totals remain exact and deterministic.
- **Selection prompt economy**: the piece-pruning prompt continues to state
  the configured character budget and necessity ordering, but tells the agent
  the runner applies its ordered selection as a budget prefix, so it need not
  compute exact cumulative sums and should prefer fewer genuinely necessary
  pieces over filling the budget. The deterministic prefix budget and warning
  behavior are unchanged.
- **Leaner operating rules**: task prompts for every role add concise rules to
  avoid redundant reading (use at most one OpenSpec workflow guide — skill or
  command — prefer `openspec instructions` over full CLI help, bound long
  reads) and to avoid duplicate build/test work within a role unless inputs
  changed.
- **Documentation**: update README and OpenSpec configuration baseline notes
  to describe compact catalog excerpts and the refined selection/operating
  prompt behavior.

Out of scope (recorded as follow-ups, not implemented here): default changes
to `UNICRON_BESTPRACTICES_PIECE_BUDGET_CHARS`, default selection-model/variant
configuration, and trimming OpenCode's advertised skill/MCP/tool surface
(these require operator testing or live OpenCode catalog validation).

## Capabilities

### New Capabilities

### Modified Capabilities

- `factory-configuration`: the sidecar document catalog requirement now
  specifies compact, bounded summary excerpts in document and piece catalogs
  while keeping exact deterministic ids and lengths.
- `agent-orchestration`: the bestpractices selection requirement and the
  operating-rules requirement now direct necessity-ordered, non-arithmetic
  selection that prefers fewer pieces, plus redundant-reading and duplicate
  build/test avoidance rules.

## Impact

- `crates/config/src/library.rs`: compact summary helper and catalog rendering
  with unit tests.
- `crates/orchestrator/src/runner.rs`: selection prompt wording and task
  operating rules with runner prompt tests.
- `README.md` and `openspec/config.yaml`: documented behavior and implemented
  baseline notes.
- No schema, gate, proof-format, config-key, or dependency changes.
