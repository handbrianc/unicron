# Design — compose demo change

## Current state

The board renders the seven pipeline columns; agents are invoked through
work triggers on the NATS queue and their transcripts are mirrored from the
session store.

## Change

The stub implementer answers every prompt; the flow exercises the escalation
engine (three consecutive implementer failures escalate to
`repeatedly_failing_loop`), the human approval recording, and the resume
path. The stub verifier records honest executed suite results (status,
repository-relative evidence paths, output_ref logs under `evidence/`), the
`intent-proof.json` claims manifest, and `proofs/IntentProofs.lean`; the
runner verifies the Lean proof, runs the post-Done lifecycle (archive, synced
specs, AGENTS.md guidance block, git commit), and the ticket reaches `done`.
