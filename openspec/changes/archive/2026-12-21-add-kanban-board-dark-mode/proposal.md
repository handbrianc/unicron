# Proposal

## Why

The factory board is currently light-only: its CSS tokens, overlays, and
hard-coded accent tints assume a bright background, so operators working in a
dark environment get a glaring page and cannot choose an appearance. A dark
theme makes the board comfortable around the clock while keeping ticket
status, blocked escalation, and live activity legible.

## What Changes

- Give the board a complete dark palette driven by the existing CSS custom
  properties, covering the page shell, toolbar, project panels, columns,
  cards, blocked/escalation states, drill-down, transcript, and live
  indicators.
- Follow the operating system's `prefers-color-scheme` preference by default,
  and add a visible, keyboard-accessible theme toggle to the board that
  switches between light and dark appearances.
- Persist an explicit toggle choice in the browser across reloads, and apply a
  stored dark choice before first paint so reloads do not flash the light
  theme.
- Keep the board readable without JavaScript: server-rendered HTML and CSS
  still honor the system color-scheme preference when no script runs, and the
  toggle remains an ordinary button for progressive enhancement.
- Cover the behavior with browser E2E tests for system preference, toggle,
  persistence, no-flash, and no-JavaScript fallback, plus server-side checks
  that the rendered shell carries the theme bootstrap.

## Capabilities

### New Capabilities

(none)

### Modified Capabilities

- `kanban-board`: the dashboard renders the whole board in a dark or light
  theme, follows the system color-scheme by default, offers a persistent theme
  toggle, and applies the chosen theme before first paint.

## Impact

- UI: `crates/server/assets/board.css` tokens and dark theme rules;
  `crates/server/src/app/mod.rs` shell/theme bootstrap; board island theme
  toggle and styling in `crates/server/src/app/board.rs`.
- Hydrate dependencies: `web-sys` features needed for document/storage access
  if not already enabled.
- Tests: Playwright board suite coverage in `e2e/tests/board.spec.ts` and
  server render tests for the shell theme bootstrap.
- No server API, database, or persistence-format changes.
