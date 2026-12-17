# Design

## Execution boundary

Run verification in a dedicated Compose container with `network_mode: none`,
a read-only root filesystem, a read-only project volume, and explicit CPU,
memory, PID, and scratch limits. The application and verifier exchange a
length-bounded JSON request and result over a private named-volume Unix
socket. Only the worker has Lean installed; it receives no application
environment or network connection.

The worker runs as root only to drop authored Lean processes to a dedicated
unprivileged UID. Trusted generated modules remain root-owned; the authored
proof is compiled in a private UID-owned directory. A process-wide lock
prevents concurrent jobs from sharing that UID's scratch space. The trusted
checker runs under the same unprivileged UID and can read, but not change,
root-owned checker inputs. Missing worker configuration, privilege dropping,
or socket access fails closed.

Only the trusted checker's own output may satisfy the success marker. Output
from compiling the authored proof is never an acceptance signal.

## Deadline and scheduling

The synchronous core verifier uses a single wall-clock budget for version
lookup, compilation, and checking. It polls child processes, kills and reaps
the sandbox process on expiry, and bounds captured output. The orchestrator
runs verification in Tokio's blocking pool so Lean cannot stall executor
workers.

## Trade-offs

This isolation requires a Linux Compose deployment and Unix-domain sockets.
Other deployments need an equivalent isolated verifier service; they fail
closed rather than running authored Lean in the application process.
