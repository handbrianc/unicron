# Design

## Context

See `proposal.md` — Why and `specs/kanban-board/spec.md` for the behavior
contract.

The board's styling already lives in `crates/server/assets/board.css` as
custom properties under `:root` (`--bg`, `--surface`, `--surface-muted`,
`--border`, `--text`, `--muted`, `--accent`, `--blocked`, `--blocked-bg`,
`--ok`), included inline by the SSR shell in `crates/server/src/app/mod.rs`.
Most components consume those tokens, but a few colors are hard-coded for the
light theme (`#e8f0fe` user-message tint, `rgba(...)` shadows and the active
dot ring). The shell is server-rendered and not hydrated; `BoardIsland` in
`crates/server/src/app/board.rs` is the hydrated island. There is no CSP
header, and the stylesheet is already inline, so an inline head bootstrap
script is available for pre-paint theme selection.

## Goals / Non-Goals

**Goals:**
- One token set per appearance, selected without any server round-trip.
- System preference works with JavaScript disabled; explicit override works
  with JavaScript and persists across reloads without a light flash.
- Toggle is a normal native button, deterministic during SSR/hydration, and
  fully keyboard-accessible.
- Dark palette keeps blocked, active, focus, and transcript states legible.

**Non-Goals:**
- No server-side theme persistence, account preference, or API change.
- No theme switching for the proxied OpenCode UI under `/opencode/`.
- No cross-tab synchronization requirement (a reload reads the stored choice).
- No automatic time-of-day light/dark scheduling.

## Decisions

### D1 — Token palettes with system-media and explicit-attribute selectors

Keep the existing light values as `:root` defaults and introduce semantic
tokens for every color currently hard-coded (for example user-message
background, shadow color, active-dot ring, focus ring). Define dark values
twice from one shared custom-property block: under
`@media (prefers-color-scheme: dark)` scoped to `:root:not([data-theme="light"])`
and under `:root[data-theme="dark"]`. Explicit light (`[data-theme="light"]`)
wins over a dark OS preference. Set `color-scheme: light` / `dark` so native
controls and scrollbars follow the appearance, and keep existing
`prefers-reduced-motion` rules intact.

Alternatives considered:
- CSS `light-dark()` with `color-scheme`: concise, but less explicit than
  media + attribute overrides and still needs the same attribute plumbing.
- Only `prefers-color-scheme` media queries: impossible to offer an explicit
  operator override.
- Only an explicit `data-theme` attribute: breaks the no-JavaScript system
  preference requirement.

### D2 — Pre-paint head bootstrap, then client-owned toggle

Add a small inline script in the shell `<head>` before the stylesheet and
hydration scripts. It reads the storage key `unicron-board-theme`, accepts only
`"light"` or `"dark"`, and sets `document.documentElement.dataset.theme` before
first paint. Access is wrapped in `try/catch` so blocked storage never breaks
the page; no stored/invalid value leaves the attribute unset so CSS follows the
system preference.

The toggle is a separate SSR/hydrated island rendered in the topbar (or a small
hydrated control in the board header) so the shell remains unhydrated. Its
first render is deterministic on server and client; after hydration an effect
reads the effective appearance from the root attribute / `matchMedia` and
updates the button's accessible label and `aria-pressed`. Clicking the button
computes the current effective appearance, flips it, sets `data-theme`, and
tries to persist the new value to `localStorage` (ignoring storage errors).
When no explicit choice is stored, a `matchMedia` change listener refreshes the
toggle state as the OS preference changes; CSS updates automatically.

Alternative considered: putting the toggle inside `BoardIsland` — workable,
but topbar placement keeps theme control visible regardless of board state and
avoids re-rendering the control with board data.

### D3 — Hydrate dependencies

Enable the minimal `web-sys` features needed for theme control (document/
element data attributes, `Storage`, `MediaQueryList` and its change event, and
`HtmlElement` for focus/aria updates if used). No new crate; `web-sys` is
already optional under the `hydrate` feature.

### D4 — Verification

- Server tests assert the rendered shell carries the theme bootstrap before the
  stylesheet/hydration assets and that CSS defines both appearances (focused
  checks; no browser needed).
- Playwright E2E in `e2e/tests/board.spec.ts`:
  - emulated `colorScheme: "dark"` and `"light"` with empty storage produce
    matching computed page/surface colors;
  - clicking the toggle flips the computed background and `aria-pressed`,
    persists across reload, and an explicit choice wins over the emulated OS
    preference;
  - a stored dark choice is applied on the root before paint (assert root
    `data-theme="dark"` immediately when navigation commits);
  - a JavaScript-disabled context with `colorScheme: "dark"` still renders
    dark surfaces;
  - blocked card and active-dot computed styles remain visibly distinct in
    dark appearance.

## Risks / Trade-offs

- **Hydration mismatch on the toggle label** → initial signal is identical on
  server and client; only a post-hydration effect synchronizes it with the
  browser's current theme.
- **Missed hard-coded light colors** → audit every color literal in
  `board.css`; convert shadows, message tint, and active-dot ring to tokens and
  check computed styles for the main surfaces in dark mode.
- **Storage exceptions (private mode, blocked cookies)** → every `localStorage`
  read/write is `try/catch` wrapped; the toggle still updates the in-page
  attribute when persistence fails.
- **System preference change while the page is open** → CSS media query
  updates immediately when no explicit theme is set; the toggle's listener
  keeps its accessible state accurate.
- **Inline script blocked by future CSP** → currently no CSP; if one is added,
  the bootstrap script needs a nonce/hash. The board remains usable either
  way, only the no-flash guarantee degrades.

## Migration Plan

No data migration. Deploying the frontend is enough; existing clients have no
stored theme and fall back to their OS preference until they use the toggle.
Rollback is a code revert of the CSS, shell bootstrap, toggle island, and
tests.

## Open Questions

None blocking; exact dark palette hues and toggle icon/label styling are visual
choices left to implementation and review.
