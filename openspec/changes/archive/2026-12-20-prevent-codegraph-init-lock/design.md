# Design

## Context

`SystemProjectBootstrapper::ensure` runs the bootstrap steps in marker
dependency order: git, OpenSpec, OpenCode `/init`, `codegraph install`,
`oh-my-opencode-slim` config, then `codegraph init`.

The observed live failure showed OpenCode connecting the project's CodeGraph
MCP server immediately after the config writes, while `codegraph init` was
still scanning and parsing files. CodeGraph's fresh-index fast path switches
the SQLite database to `journal_mode = MEMORY`; with the MCP process holding
the database open, the store worker's pragma fails with `database is locked`.

## Choice

Move `codegraph init --yes` ahead of `codegraph install` and the
`oh-my-opencode-slim` config write. The index has no dependency on either
OpenCode config change, and the config changes are precisely what makes
OpenCode's watcher load the CodeGraph MCP server for the project. Building the
index first leaves no MCP process to contend with during initialization; once
the index is complete and in WAL mode, OpenCode may connect normally.

The bootstrap report order and pending-creation progress order follow the same
sequence: `git init` → `openspec init` → OpenCode `/init` → `codegraph init`
→ `codegraph install` → `oh-my-opencode-slim`.

## Alternatives

- Install the MCP config but disable `codegraph init`'s fast path via
  `CODEGRAPH_NO_FAST_INIT=1`: reduces the lock window but still lets a second
  writer contend with the initial index. Reordering removes the concurrent
  process entirely for the creation path.
- Delay only the plugin write until after init: still insufficient because
  `codegraph install` itself triggers OpenCode's config reload and MCP launch.
