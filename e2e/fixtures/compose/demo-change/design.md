# Design — compose demo change

## Current state

The board renders the seven pipeline columns; agents are invoked through
work triggers on the NATS queue and their transcripts are mirrored from the
session store.

## Change

The stub implementer answers every prompt; the flow exercises the escalation
engine (three consecutive implementer failures escalate to
`repeatedly_failing_loop`), the human approval recording, and the resume
path. The Definition of Done intentionally stays unmet (no test results are
recorded), so the ticket waits in `verifying`.
