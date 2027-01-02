# kanban-board Specification

## Purpose

The Kanban board is the factory's visual control plane: it shows every ticket's position in the left-to-right pipeline, makes blocked work that needs a human impossible to miss, and lets anyone drill into a story's proposal and documentation.

## Requirements

### Requirement: Board renders the pipeline as left-to-right columns

The board SHALL display all nineteen role-backed statuses as left-to-right
columns in lifecycle order. The existing statuses cover Product Manager
(`idea`), Software Architect (`proposed`), Delivery Manager (`ready`), Software
Engineer (`implementing`), QA Engineer (`verifying`), Head of Engineering / CTO
(`done`), and Engineering Manager / human escalation (`blocked`). The additional
role statuses SHALL be `ux_researcher` (UX Researcher), `product_designer`
(Product Designer), `frontend_engineer` (Frontend Engineer), `data_engineer`
(Data Engineer), `ai_ml_engineer` (AI/ML Engineer), `platform_engineer`
(Platform Engineer), `security_engineer` (Security Engineer),
`technical_writer` (Technical Writer), `devops_release_engineer` (DevOps /
Release Engineer), `site_reliability_engineer` (Site Reliability Engineer),
`support_engineer` (Support Engineer), and `privacy_compliance_engineer`
(Privacy & Compliance Engineer). Each ticket SHALL render as a card in its
current status column.

#### Scenario: Board loads with tickets
- **WHEN** a user opens the dashboard
- **THEN** all nineteen columns appear in lifecycle order and every active ticket is rendered as a card in its status column

#### Scenario: Role statuses have readable labels
- **WHEN** the board renders the new role columns
- **THEN** each column title shows the role's human-readable job title (for example `UX Researcher`, `AI/ML Engineer`, and `Privacy & Compliance Engineer`) while its `data-column` attribute remains the snake_case status slug

#### Scenario: Empty board
- **WHEN** no tickets exist
- **THEN** the board renders all nineteen columns with an empty-state hint explaining how to create the first ticket

### Requirement: Board updates live

The board SHALL reflect ticket state changes without a manual page reload, and SHALL visibly mark tickets whose linked agent session is currently generating. When state changes arrive in rapid succession — for example while the orchestrator moves a ticket through several factory stages — the board SHALL serialize and coalesce its refreshes so every open view converges on the latest server state and an older response never overwrites a newer one.

#### Scenario: Ticket moves between columns
- **WHEN** a ticket's status changes on the server
- **THEN** any open board view shows the card in the new column without a manual reload

#### Scenario: Rapid stage transitions converge on the latest state
- **WHEN** the orchestrator moves a ticket through multiple pipeline stages within a short burst of events
- **THEN** the open board converges on the ticket's latest column and state without a manual reload and without regressing to an earlier stage

#### Scenario: Active work indicator
- **WHEN** an agent session linked to a ticket is generating
- **THEN** the ticket's card shows an active-work indicator

### Requirement: Story drill-down shows proposal and documentation

Opening a ticket SHALL show a drill-down view containing the ticket's OpenSpec proposal (INVEST format), its supplemental documentation, and its linked sessions.

#### Scenario: Drill into a prepared ticket
- **WHEN** a user opens a ticket whose proposal and supplemental docs exist
- **THEN** the drill-down renders the proposal content and the supplemental documents

#### Scenario: Ticket without proposal
- **WHEN** a user opens a ticket that has no proposal attached
- **THEN** the drill-down states that no proposal exists and links the factory rule requiring one before code is written — a working HTTP URL served by the dashboard, never a `file://` path

### Requirement: Blocked tickets are distinct and actionable

Blocked tickets SHALL be visually distinct from flowing work, SHALL show the escalation reason and which human-in-the-loop case triggered it, and a human SHALL be able to resume or stop a blocked ticket from the board.

#### Scenario: Escalated ticket appears blocked
- **WHEN** a ticket escalates to blocked
- **THEN** the card appears in the blocked column with the escalation reason and the triggering case

#### Scenario: Human unblocks
- **WHEN** a human resolves a blocked ticket and resumes it
- **THEN** the ticket returns to the appropriate pipeline status and the board reflects the change

### Requirement: Dashboard binds to localhost by default

The dashboard SHALL bind to loopback by default and SHALL NOT listen on a non-loopback interface unless explicitly configured.

#### Scenario: Default bind
- **WHEN** `unicron serve` starts with default configuration
- **THEN** the dashboard is reachable only from the local machine

#### Scenario: Explicit exposure
- **WHEN** configuration requests a non-loopback bind
- **THEN** the dashboard listens on that interface and the startup log records that it is unauthenticated

### Requirement: The board creates and shows the factory project

The board SHALL let the operator create a factory project by name (the name
becomes the project's top-level folder on the projects root) whenever no
binding blocks it, SHALL show the active project, and SHALL render a
prominent create-project form while the instance is unbound. Creating a
ticket without a bound project SHALL be refused with guidance to create a
project first. When a project is bound, the board SHALL render a PRD
discovery panel with a native multi-file input accepting Markdown, PDF, Word,
PowerPoint, Excel, draw.io, web, and XML formats, a submit control, and a
result/error area; submitting valid documents SHALL show the verified proof
summary, present candidates in evaluated work order with their rank/stage and
promotion progress (promoted versus remaining candidates), and refresh the
board so promoted idea tickets appear in the `idea` column. Because verified
discoveries auto-promote in controlled batches, the panel SHALL present
automatic promotion as the primary flow: it SHALL state that no selection is
required, that batches of up to 32 continue in evaluated work order as earlier
tickets finish, and that only the earliest unfinished ticket is worked at a
time. Automatic progress SHALL refresh live as promoted tickets appear without
a manual reload. Explicit selection/promote controls for manual batches SHALL
remain available only inside an optional, default-collapsed manual override
disclosure so the default panel does not ask the operator to pick candidates.
Board ticket summaries SHALL show persisted work order and order cards by it
within their status columns.

#### Scenario: Unbound board invites project creation
- **WHEN** the instance has no active project and a projects root is configured
- **THEN** the board shows the create-project form; a ticket creation attempt
  is refused with "no factory project bound" guidance

#### Scenario: Bound board shows the project and allows another
- **WHEN** the instance has an active project
- **THEN** the board shows its path and offers project creation, and a
  successful creation rebinds the board immediately

#### Scenario: PRD discovery upload creates idea cards
- **WHEN** the operator uploads PRD documents from the bound board's discovery panel and the proof verifies
- **THEN** the board shows the proof outcome, evaluated work order, automatic promotion progress without requiring candidate selection, and promoted idea tickets appear in the `idea` column without a manual reload while progress updates live

#### Scenario: Manual batch promotion stays optional
- **WHEN** a verified discovery result renders
- **THEN** the candidate list and automatic progress are visible, while selection checkboxes and the promote button are inside a default-collapsed optional manual override disclosure

#### Scenario: Refused PRD discovery shows the refusal
- **WHEN** the operator uploads an unsupported document or the proof is refused
- **THEN** the panel shows the named refusal and no idea tickets are added

#### Scenario: Board reflects work-order cards
- **WHEN** tickets carry persisted work-order ranks
- **THEN** the board renders cards in execution/work order and surfaces the rank so the operator can see which ticket is next

### Requirement: Board exposes the auto-approve proposals toggle

The board settings SHALL expose the auto-approve proposals toggle and a
persisted host terminal opt-out control. Each control SHALL reflect its
persisted setting, persist changes through the settings API, and show pending
or error states. The terminal control SHALL also show effective state and any
explicit environment override.

#### Scenario: Toggle reflects persisted setting

- **WHEN** the board loads with auto-approval and terminal opt-out settings stored
- **THEN** the controls reflect the persisted values and the effective terminal state

#### Scenario: Toggle persists a change

- **WHEN** the operator changes a settings toggle
- **THEN** the dashboard calls the settings API, persists the value, and reflects the updated state without reload

#### Scenario: Terminal setting toggle respects environment override

- **WHEN** `UNICRON_TERMINAL` is explicitly set and overrides the persisted opt-out
- **THEN** the terminal setting control shows the effective state and explains that the environment override takes precedence

### Requirement: The board shows project-creation progress

While a project creation is underway, the board SHALL show a visible status
indication naming the project and the bootstrap activity currently executing.
The indication SHALL update as bootstrap steps advance and SHALL clear when
creation succeeds or fails. A pending project left behind without an active
creation request SHALL be shown as paused at its current step with guidance to
submit the same name again to resume.

#### Scenario: Creation underway shows the current activity
- **WHEN** the operator submits a project name and the server is bootstrapping it
- **THEN** the board shows a progress indicator naming the project and describing the current bootstrap step, and keeps the submit control disabled until the attempt settles

#### Scenario: Long-running OpenCode init is explained
- **WHEN** project bootstrap is running OpenCode `/init` to generate `AGENTS.md`
- **THEN** the progress indication says that step is running and that it may take a few minutes

#### Scenario: Progress follows bootstrap steps without a reload
- **WHEN** the pending project folder gains the next bootstrap marker
- **THEN** an open board updates the displayed activity without a manual page reload

#### Scenario: Progress clears on completion or failure
- **WHEN** project creation succeeds or fails
- **THEN** the progress indication disappears and the board shows the bound project or the error respectively

#### Scenario: Interrupted creation is shown as paused
- **WHEN** a pending project folder exists without an active creation request
- **THEN** the board shows the last bootstrap step and tells the operator to submit the same project name again to resume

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

### Requirement: Open ticket drill-down follows live state changes

An open ticket drill-down SHALL reflect live changes to that ticket — including its status, escalation, approval, sessions, test results, and intent proof — without closing the drawer or reloading the page. Live board events SHALL refresh the open drill-down for its ticket, SHALL NOT open a drill-down when none is open, and a slow response SHALL NOT replace a different ticket's drill-down that the user has since opened.

#### Scenario: Open drill-down shows runner-driven escalation
- **WHEN** a user has the drill-down open for a ticket and the orchestrator changes that ticket's state (for example escalates it to blocked)
- **THEN** the open drill-down updates its status and escalation content without the user closing or reopening it or reloading the page

#### Scenario: Closed drill-down stays closed
- **WHEN** a ticket state changes while no drill-down is open
- **THEN** the board updates the card and no drill-down panel opens

#### Scenario: Stale drill-down response does not replace another ticket
- **WHEN** a drill-down refresh for one ticket is in flight and the user opens a different ticket before the response arrives
- **THEN** the first response is discarded and the newly opened ticket's drill-down stays displayed

### Requirement: Session list shows model, effort, and closed state

The ticket drill-down's session list SHALL show each session's task model and
effort level next to its role and session id, and SHALL label closed sessions
as closed based on persisted state. A non-closed session SHALL show its
OpenCode deep link, while a closed session SHALL NOT show a dead OpenCode deep
link. The existing model and effort display SHALL preserve the documented
transcript selectors (`.msg-model`, `.msg-effort`,
`.msg-model-switched`).

#### Scenario: Session row shows model and effort badges
- **WHEN** a user opens a ticket drill-down containing a session with a recorded model and variant
- **THEN** the session row displays the model and effort level, and closed sessions are visibly labeled closed

#### Scenario: Closed session stays closed after reload
- **WHEN** a user reloads a ticket drill-down whose session was closed before the server restarted
- **THEN** the session row still shows the closed state and no longer offers an OpenCode deep link

### Requirement: Drill-down shows verification plan, lifecycle, and honest suite evidence

The ticket drill-down SHALL expose the ticket's verification plan (planned
suite commands, runnable status, evidence, test paths, environment summary),
the latest refused Definition of Ready evaluation (every unmet criterion and
its timestamp when the latest readiness gate result was refused), the recorded
project lifecycle report (archived/synced/committed/cleaned state, verified
project Lean proof change ids, CodeGraph update state, and guidance update
state, or failure reason), each recorded suite's execution status, evidence and
residual risk, and whether a bestpractices audit record reused or rebuilt
project memory. Suite rows SHALL distinguish executed pass/fail from
inapplicable, not-run, and manual states rather than showing only a boolean
pass/fail chip.

#### Scenario: Verification plan visible before implementation
- **WHEN** a ticket carries an attached verification plan
- **THEN** the drill-down shows the planned suites and whether each is runnable with its evidence summary

#### Scenario: Readiness refusal visible in drill-down
- **WHEN** a ready ticket's latest Definition of Ready evaluation was refused
- **THEN** the drill-down renders a Definition of Ready failure section listing every unmet criterion and the refusal timestamp

#### Scenario: No readiness refusal section when approved
- **WHEN** a ticket's latest Definition of Ready evaluation was approved or none exists
- **THEN** the drill-down does not render a Definition of Ready failure section

#### Scenario: Lifecycle outcome visible after done
- **WHEN** a ticket completes lifecycle finalization
- **THEN** the drill-down shows the archived change, synced specs, commit/branch, cleaned artifacts, verified project Lean proofs, CodeGraph update state, and guidance update state, or the lifecycle failure reason

#### Scenario: Suite status and residual risk rendered honestly
- **WHEN** a ticket records executed, inapplicable, not-run, or manual suite results
- **THEN** the drill-down renders the explicit status, evidence references, and residual risk rather than treating every recorded suite as passed

### Requirement: Transcript tool blocks show exit, truncation, and output reference

The transcript pane SHALL render a structured tool call's exit status when
present, mark truncated output distinctly, and display the stored
`output_ref` so a reviewer can identify the source invocation. Tool blocks
reconstructed from closed-session fallback data SHALL use the same rendering
as live tool blocks without breaking the existing tool block selectors.

#### Scenario: Fallback tool block shows recorded details
- **WHEN** the closed-session fallback serves a transcript whose stored tool record includes exit status, truncated output, and output reference
- **THEN** the transcript pane renders the tool block with those details

#### Scenario: Existing tool block selectors remain stable
- **WHEN** a live or fallback transcript renders a tool part
- **THEN** it keeps the existing tool block name/status/input/output/error markup and selectors

### Requirement: Transcript renders normalized newest-first messages

The transcript pane SHALL display messages in reverse chronological order
with the most recent entry at the top regardless of the server's raw ordering,
SHALL suppress blank or unrenderable rows, and SHALL present a session's
system prompt as a collapsed detail block instead of an empty or raw row.
Assistant model/effort labels, model-switch entries, tool output, run markers,
inline subagent transcripts, and live updates SHALL remain visible as
specified.

#### Scenario: Out-of-order response renders newest-first

- **WHEN** the transcript API returns messages in non-chronological order
- **THEN** the pane renders them newest-first by timestamp with the most
  recent entry at the top

#### Scenario: Blank message rows are not rendered

- **WHEN** a message has an unknown or generic kind with no renderable text or parts
- **THEN** the pane renders no blank row for it

#### Scenario: System prompt appears collapsed

- **WHEN** a transcript contains a system prompt message
- **THEN** the pane presents it as a collapsed detail block that the user can expand

### Requirement: The board shows only the active project's stories and lets the operator switch projects

The board SHALL render tickets belonging to the active factory project only.
Tickets stamped to another project (or legacy tickets whose boot-fallback
project is not active) SHALL NOT appear on the board. The project strip SHALL
list the existing projects under the projects root and SHALL let the operator
activate another project, after which the board refetches and shows that
project's own stories. The project path referenced in the project strip SHALL
be the same project whose tickets and code work are active.

#### Scenario: Create a new project and see an empty independent board
- **WHEN** the operator creates a second project after tickets existed in the first project
- **THEN** the board refetches to the second project's path and shows no tickets from the first project

#### Scenario: New ticket appears only in its own project's board
- **WHEN** the operator creates a ticket while a project is active
- **THEN** the ticket is stamped to that active project, reserved inside that project's OpenSpec changes, and appears on that project's board only

#### Scenario: Switch to an existing project shows its own stories
- **WHEN** the operator activates another existing project from the project strip
- **THEN** the board refetches and displays only that project's tickets, and ticket actions operate on that project's tickets

#### Scenario: Stale cross-project action is refused
- **WHEN** a ticket action targets a ticket that is not in the active project
- **THEN** the action is refused with a clear project mismatch error and no code or status mutation happens in the other project

#### Scenario: Project list in board data
- **WHEN** the board payload is read while a projects root is configured
- **THEN** it includes the existing project names and paths alongside the active project path

### Requirement: Role columns are routing lanes with governing agents

The board's nineteen statuses SHALL form the ticket lifecycle routing order left to right. Every non-terminal, non-blocked status SHALL advance to the next board status on this lifecycle chain, and every such status SHALL have a governing agent role: existing statuses keep the planner (`idea`), gatekeeper (`proposed`), implementer (`ready`, `implementing`), and verifier (`verifying`), while each of the twelve specialist role statuses invokes its own role agent (`ux_researcher`, `product_designer`, `frontend_engineer`, `data_engineer`, `ai_ml_engineer`, `platform_engineer`, `security_engineer`, `technical_writer`, `devops_release_engineer`, `site_reliability_engineer`, `support_engineer`, `privacy_compliance_engineer`). `blocked` remains the human-escalation lane entered only through escalation and invokes no autonomous agent; `done` remains terminal and invokes no autonomous agent.

#### Scenario: Ticket advances to the next board status

- **WHEN** a ticket advances from a non-terminal, non-blocked status
- **THEN** it moves to the next column in board lifecycle order (for example `idea` → `ux_researcher`, `implementing` → `frontend_engineer`, `verifying` → `devops_release_engineer`, `privacy_compliance_engineer` → `done`), never skipping a specialist role column

#### Scenario: Role status has a governing agent

- **WHEN** a ticket occupies any non-terminal, non-blocked role status
- **THEN** that status's configured governing agent role is invoked for the ticket

#### Scenario: Role status offers an advance action

- **WHEN** the board renders a ticket in any non-terminal, non-blocked status, including the twelve specialist role statuses
- **THEN** the board offers the advance action targeting the next lifecycle status on the board

#### Scenario: Not-needed role work advances the ticket

- **WHEN** a status's governing agent determines the ticket is not needed for its role
- **THEN** the ticket moves to the next status on the board without that role performing its deliverable work

#### Scenario: Blocked and done remain special columns

- **WHEN** a ticket is in `blocked` or `done`
- **THEN** no autonomous agent runs and no automatic advance occurs; `blocked` waits for human escalation handling and `done` is terminal

### Requirement: Ticket drill-down shows project-memory audit records

The ticket drill-down SHALL render a bestpractices audit section for each
role step recorded on the ticket, showing the step role and outcome, the
needfulness decision and skip reason when present, the selection and task
models with effort levels, project memory version and path, whether project
memory was reused or rebuilt, selected documents, kept pieces with their
attestation status and evidence or reason, omitted pieces with reasons
(`duplicate_subsumed` or `unknown`), total kept characters as a metric,
flagged missing attestations, and the verifier's QA adherence result. The
drill-down SHALL NOT render any bestpractices budget usage or over-budget
omission reason. When a ticket has no audit records the section SHALL state
that no bestpractices audit records exist.

#### Scenario: Audit record renders memory and pieces

- **WHEN** a user opens a ticket drill-down with a completed role step that recorded project memory guardrails
- **THEN** the bestpractices audit section shows the models, memory
  version/path and reused/rebuilt state, selected documents, kept pieces with
  attestation status, kept character total, and any omitted pieces

#### Scenario: Legacy over-budget omission renders safely

- **WHEN** an older audit record contains a legacy `over_budget` omission
- **THEN** it decodes as an unknown omission and the drill-down renders it
  without failing or presenting any budget line

#### Scenario: Memory reuse or rebuild state is visible

- **WHEN** a role step's bestpractices audit record reused or rebuilt project memory
- **THEN** the drill-down identifies the memory version/path and whether it was reused or rebuilt

#### Scenario: Missing attestation is flagged in the drill-down

- **WHEN** a recorded step has a kept piece without an attestation
- **THEN** the drill-down visibly flags that piece as missing attestation

#### Scenario: Verifier QA result is shown

- **WHEN** a verifier step recorded a QA adherence result
- **THEN** the audit section shows whether QA adherence passed, failed, or was missing

#### Scenario: Empty audit state

- **WHEN** a ticket has no bestpractices audit records
- **THEN** the drill-down states that no bestpractices audit records exist

#### Scenario: Open drill-down refreshes audit on live ticket changes

- **WHEN** an open ticket drill-down receives a live update for its ticket carrying new bestpractices audit records
- **THEN** the audit section updates without closing or reloading the drawer

### Requirement: Drill-down shows ticket changed files and a side-by-side diff

The ticket drill-down SHALL present a "Changed files" section for tickets with
a linked OpenSpec change, listing files with status and addition/deletion
counts from the ticket's baseline/head diff (including working-tree files for
active tickets). Selecting a text file SHALL open a responsive two-column
side-by-side diff view with line numbers, added/deleted/context highlighting,
accessible labels, and truncation/binary indicators when applicable. Paths
SHALL stay confined to the project repository and internal directories SHALL be
excluded from selection.

#### Scenario: Drill-down lists changed files

- **WHEN** a user opens a ticket whose linked change changed repository files
- **THEN** the drill-down shows the changed-file list with each path's status and stats

#### Scenario: Selecting a file shows side-by-side diff

- **WHEN** the user selects a changed text file
- **THEN** the drill-down renders old and new columns with line numbers and added, deleted, and context markers

#### Scenario: Binary or truncated file renders honest state

- **WHEN** a selected changed file is binary or exceeds response limits
- **THEN** the drill-down shows a binary/truncated notice instead of rendering incomplete diff content

#### Scenario: Changed-files section handles missing or empty diff state

- **WHEN** a ticket has no linked change, no diff baseline, or no changed files
- **THEN** the drill-down shows a clear empty state without breaking other ticket content

### Requirement: Board exposes a persisted host terminal opt-out

The dashboard settings SHALL expose a host terminal opt-out control showing
effective state and whether an environment override applies. Toggling the
setting SHALL persist the preference, update the terminal control visibility
and endpoint behavior immediately, and survive reload; an explicit environment
override SHALL disable the control with an explanation.

#### Scenario: Toggle hides host terminal and persists

- **WHEN** the operator enables the terminal opt-out with no explicit environment override
- **THEN** the dashboard hides the host terminal control, terminal endpoint requests are refused, and the setting remains enabled after reload

#### Scenario: Environment override explains disabled control

- **WHEN** `UNICRON_TERMINAL` explicitly forces the terminal on or off
- **THEN** the settings control reflects the effective state and indicates that the environment override takes precedence

### Requirement: PRD panel presents grouped promotion candidates

The PRD discovery panel SHALL show derived promotion groups, member idea
counts, and promotion progress in terms of grouped tickets while retaining
selection of idea candidates. Selecting a candidate SHALL promote its whole
group and the board SHALL show the resulting broader ticket carrying all
member intents, without mutating or hiding any candidate/intent coverage.

#### Scenario: Grouped candidate displays member relationships

- **WHEN** a verified discovery contains related candidates in one derived group
- **THEN** the PRD panel shows the group and its member idea count alongside the candidates

#### Scenario: Selecting one member promotes the whole group

- **WHEN** the operator selects one candidate in a derived group and promotes
- **THEN** one broader idea ticket is created carrying every member intent and constraint while unselected groups remain unpromoted

### Requirement: Active-window copy reflects concurrent admission

Board and PRD automation copy SHALL describe the configured active-ticket
window and note that blocked tickets do not pause later work; copy SHALL NOT
claim that only the single earliest unfinished ticket can ever run.

#### Scenario: Board copy names active window

- **WHEN** the board renders the PRD or ordering hints with concurrency enabled
- **THEN** the text describes the first configured active tickets in work order rather than "only the earliest ticket"

### Requirement: PRD discovery panel deletes intents before promotion

The PRD discovery panel SHALL render a delete control for each unpromoted idea
candidate row, SHALL hide or disable deletion for promoted candidates, and
SHALL disable delete controls while a deletion request is pending. Activating
the control SHALL call the discovery deletion endpoint, replace the displayed
result with the returned record so candidate, group, and progress counts update
without reloading, and surface any structured refusal as an error. Deletion
SHALL NOT create, modify, or remove tickets by itself.

#### Scenario: Unpromoted candidate exposes delete control

- **WHEN** a verified discovery renders active unpromoted idea candidates
- **THEN** each unpromoted candidate row exposes an accessible delete control and promoted candidates do not

#### Scenario: Deletion updates the panel preview

- **WHEN** the operator activates delete on an unpromoted candidate
- **THEN** the panel removes that candidate and its covered intent count from the preview, updates group and progress counts, and reports the deletion outcome

#### Scenario: Failed deletion surfaces error

- **WHEN** the server refuses a deletion request
- **THEN** the panel clears the pending state and displays the structured error without fabricating a changed preview
