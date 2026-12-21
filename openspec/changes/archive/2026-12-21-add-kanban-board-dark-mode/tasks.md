# Tasks

## 1. Planning

- [x] 1.1 Create branch `feat/kanban-dark-mode` and OpenSpec change
  `add-kanban-board-dark-mode`.
- [x] 1.2 Write proposal, kanban-board spec delta, design, and these tasks;
  validate with `openspec validate add-kanban-board-dark-mode --strict`.

## 2. Theme tokens and CSS

- [x] 2.1 Add shared semantic color tokens and dark palette definitions for
  system preference and explicit `data-theme="dark"`/`"light"` overrides,
  including `color-scheme` on the root.
- [x] 2.2 Audit every color literal in `board.css` and route it through tokens
  (user-message tint, shadows, active-dot ring, focus ring, status surfaces,
  chips/badges, progress panel, drill-down, transcript and parts).
- [x] 2.3 Add visible keyboard focus styling for controls and cards that works
  in both appearances; keep reduced-motion rules intact.

## 3. Theme bootstrap and toggle

- [x] 3.1 Add a pre-paint inline head bootstrap script that applies a stored
  `"light"`/`"dark"` choice to the document root with storage access guarded
  by `try/catch`, leaving the attribute unset when no choice is stored.
- [x] 3.2 Add a hydrated theme toggle button in the topbar with deterministic
  SSR, post-hydration synchronization of accessible name/`aria-pressed`,
  immediate switching, storage persistence, storage-failure tolerance, and
  system-preference change listening while no explicit choice is stored.
- [x] 3.3 Add the minimal `web-sys` features needed for document/root theme
  attributes, storage, and `matchMedia`; style the toggle for light/dark
  appearances and small screens.

## 4. Tests

- [x] 4.1 Add focused server tests that the rendered shell includes the theme
  bootstrap ahead of styles/hydration and that the stylesheet defines both
  appearances and semantic tokens.
- [x] 4.2 Add Playwright E2E coverage for system dark/light defaults, toggle
  switching and persistence, explicit override over OS preference, pre-paint
  stored-dark application, no-JavaScript dark fallback, storage failure
  tolerance, and dark blocked/active visual distinction.

## 5. Verification and archive

- [x] 5.1 Run `cargo fmt --all --check`, SSR and hydrate `cargo clippy` checks,
  and `cargo test -p unicron-server`; resolve failures.
- [x] 5.2 Run the focused Playwright board suite when the local browser/build
  tooling is available, or record the exact environment limitation and rely on
  the compile/unit checks.
- [x] 5.3 Sync the kanban-board spec, archive the change, update
  `openspec/config.yaml` context and README if surfaced behavior warrants it.
