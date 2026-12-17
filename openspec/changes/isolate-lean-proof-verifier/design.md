# Design

## Execution boundary

Use Bubblewrap (`bwrap`) as a required runtime dependency. Each Lean process
gets a private mount, PID, IPC, UTS, and network namespace; the host project
tree and application secrets are not mounted. System and Lean toolchain files
are read-only. The generated trusted modules are mounted read-only while the
authored proof is compiled. The generated checker is then run from the
read-only trusted directory with the compiled proof mounted read-only.
Missing or unusable Bubblewrap fails closed.

Only the trusted checker's own output may satisfy the success marker. Output
from compiling the authored proof is never an acceptance signal.

## Deadline and scheduling

The synchronous core verifier uses a single wall-clock budget for version
lookup, compilation, and checking. It polls child processes, kills and reaps
the sandbox process on expiry, and bounds captured output. The orchestrator
runs verification in Tokio's blocking pool so Lean cannot stall executor
workers.

## Trade-offs

This requires Linux with Bubblewrap namespace support. Other platforms and
container runtimes that deny the required namespaces fail closed until
configured to provide the sandbox.
