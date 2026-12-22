# Spec Delta

## MODIFIED Requirements

### Requirement: A step's verdict reflects the run's outcome

A step SHALL be recorded as completed only when its transcript yields an
explicit verdict line. A run that ended in error (the session's terminal
outcome carries an error), a transcript with no assistant message, and an
assistant message without a verdict line SHALL all be recorded as a
failed step — never as completed — with the failure surfaced on the
ticket and counted toward the consecutive-failure threshold. The task prompt
SHALL direct the agent to write the verdict as a plain final line without
backticks, code fences, or surrounding markup. The runner SHALL parse the
last verdict line of the last assistant message, accepting a verdict line
wrapped in one matching pair of inline-code backticks as that line while
still treating missing or unrecognized verdict lines as failures.

#### Scenario: Provider error ends the run

- **WHEN** the session's terminal outcome reports an error (for example
  the provider refuses the request with a usage limit)
- **THEN** the step is recorded as failed with the error surfaced on the
  ticket, and the failure counts toward the consecutive-failure threshold

#### Scenario: Run finishes without a verdict line

- **WHEN** the run finishes without an error but the transcript's
  assistant messages contain no verdict line (or there is no assistant
  message at all)
- **THEN** the step is recorded as failed rather than completed

#### Scenario: Backtick-wrapped verdict line is still recognized

- **WHEN** the last assistant message ends with a recognized verdict line
  wrapped in one matching pair of inline-code backticks
- **THEN** the runner parses that line as the step's verdict

### Requirement: Role prompts carry token-economical operating rules

Task prompts SHALL include concise operating rules covering: honor exact
versions pinned in the proposal/design instead of researching latest; choose a
single default when requirements already determine the choice rather than
enumerating alternatives; do not re-derive facts already present in the ticket
context; do not probe speculatively for environment tools and after a missing
tool fall back once to a simpler available approach; avoid redundant reading
by relying on the ticket context and change artifacts already in the session,
not opening OpenSpec workflow-guide skills or CLI help unless a required step
is otherwise unclear, preferring `openspec instructions` when CLI guidance is
needed, and bounding long file or shell output; avoid duplicate work by not
re-running the same build/test command within a role unless inputs changed;
use CodeGraph for symbol lookup in non-trivial indexed codebases and read
known paths directly for tiny or new workspaces or when CodeGraph output omits
the source; and prefer `cmp`/`sha256sum`-style byte checks over shell-capture
tricks. The planner task prompt SHALL additionally direct the planner to
record exact pinned versions of direct dependencies, build/test plugins, and
named toolchain commands in `design.md`, or the project-provided exact
version-resolution rule.

#### Scenario: Task prompt includes operating rules

- **WHEN** a role task prompt is built for any role
- **THEN** it includes concise operating rules for pinned versions, prompt
  decisions, environment probes, redundant workflow-document reading,
  duplicate build/test runs, CodeGraph scope, and byte checks

#### Scenario: Planner pins versions for downstream roles

- **WHEN** the planner task prompt is built
- **THEN** it directs the planner to record exact pinned versions of direct
  dependencies, build/test plugins, and named toolchain commands in
  `design.md`, or the project-provided exact version-resolution rule when no
  pin is chosen

#### Scenario: Downstream roles use pinned versions

- **WHEN** the implementer, verifier, or gatekeeper task prompt is built for a
  design that pins versions
- **THEN** it directs the role to use those pinned versions and not re-research
  latest versions unless a pin is missing or incompatible
