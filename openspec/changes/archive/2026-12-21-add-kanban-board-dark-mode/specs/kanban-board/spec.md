# Spec Delta

## ADDED Requirements

### Requirement: Board supports dark and light appearances

The dashboard SHALL render the entire board experience — shell, toolbar,
project panels, columns, cards, blocked and escalation states, drill-down,
docs, transcript, and creation-progress panels — in both a light appearance
and a dark appearance. Every surface SHALL derive its colors from the active
appearance, preserving readable contrast, visible focus, distinct blocked
styling, and a visible active-work indicator in both appearances.

#### Scenario: Readable dark appearance
- **WHEN** the board is shown in dark appearance with tickets, a blocked
  ticket, and open drill-down or transcript panes
- **THEN** every board surface uses the dark palette, text remains readable
  against its background, blocked tickets remain visually distinct from
  flowing work, and the active-work indicator remains visible

#### Scenario: Readable light appearance
- **WHEN** the board is shown in light appearance
- **THEN** the board keeps its existing light look and all surfaces use the
  light palette

### Requirement: Board follows the system color-scheme preference

With no explicit operator choice stored, the dashboard SHALL select dark
appearance when the operating system prefers dark colors and light appearance
when it prefers light colors, including when JavaScript is unavailable.

#### Scenario: System prefers dark
- **WHEN** a user opens the board with no stored theme choice and the system
  color-scheme preference is dark
- **THEN** the board renders in dark appearance

#### Scenario: System prefers light
- **WHEN** a user opens the board with no stored theme choice and the system
  color-scheme preference is light
- **THEN** the board renders in light appearance

#### Scenario: Dark appearance without JavaScript
- **WHEN** a user opens the board in a browser with JavaScript disabled and
  the system color-scheme preference is dark
- **THEN** the board and its controls remain readable in dark appearance

### Requirement: Operator can toggle and persist the board theme

The dashboard SHALL provide a visible, keyboard-operable native button that
switches the board between light and dark appearance and conveys its current
state through an accessible name and pressed state. An explicit choice made
through the toggle SHALL override the system preference and persist across
reloads in the same browser. A stored dark choice SHALL be applied before the
board paints, so reloading does not flash the light appearance.

#### Scenario: Toggle switches appearance immediately
- **WHEN** the user activates the theme toggle
- **THEN** the board switches immediately to the opposite appearance without
  a page reload and the toggle's accessible state reflects the change

#### Scenario: Explicit choice overrides the system preference
- **WHEN** the user has chosen light appearance through the toggle while the
  system prefers dark, or dark appearance while the system prefers light
- **THEN** the board keeps the operator's chosen appearance across reloads

#### Scenario: Stored dark theme applies before paint
- **WHEN** the user has stored a dark choice and reloads the board
- **THEN** the document is marked for dark appearance before the board content
  is painted, with no light-theme flash

#### Scenario: Unavailable storage still allows toggling
- **WHEN** browser storage is unavailable or rejects access
- **THEN** the toggle still switches the board appearance for the current page
  without breaking the board
