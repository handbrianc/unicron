# Spec Delta

## ADDED Requirements

### Requirement: Transcripts show streaming tool and subagent output

The transcript pane SHALL render each assistant message's structured parts —
text, reasoning, and tool invocations — and SHALL expose tool input, tool
output, errors, and status as they become available while the session or a
subagent is still working. Subagent invocations SHALL show the child session's
transcript inline, updating as child output streams in. The server SHALL read
this data passively from OpenCode and SHALL update the pane automatically
without a manual reload while any shown work is live.

#### Scenario: Running tool output streams into the pane
- **WHEN** a linked session invokes a tool whose output is still being produced
- **THEN** the transcript pane shows the tool's name, status, input, and
  growing output without a manual reload

#### Scenario: Tool completion and error are shown
- **WHEN** a tool invocation completes or fails
- **THEN** its block shows the completed status, result output, or error
  message

#### Scenario: Reasoning is shown
- **WHEN** an assistant message contains reasoning content
- **THEN** the transcript renders it distinctly from the final response text

#### Scenario: Subagent output streams inline
- **WHEN** an agent launches a subagent and the child session produces text or
  tool output while the parent transcript is open
- **THEN** the subagent block shows the child transcript inline and updates as
  the child output streams in

#### Scenario: Finished subagent output remains viewable
- **WHEN** the child session has finished
- **THEN** its transcript remains viewable inside the parent subagent block

#### Scenario: Viewing remains passive while polling
- **WHEN** the transcript pane refreshes while work is live
- **THEN** it only reads transcript, session, and shell-output data and sends
  no prompts, tool calls, or other writes to the session
