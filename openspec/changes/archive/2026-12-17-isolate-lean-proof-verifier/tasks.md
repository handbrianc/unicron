# Tasks

- [x] 1. Add a dedicated verifier service with a private Unix-socket protocol and fail-closed client.
- [x] 2. Separate trusted checker inputs from authored proof output and drop Lean to an unprivileged UID.
- [x] 3. Add a total process deadline, child termination/reaping, and bounded output.
- [x] 4. Run orchestrator proof verification in Tokio's blocking pool.
- [x] 5. Add regressions for checker tampering and process timeout; run targeted checks.
- [x] 6. Sync the intent-proof spec and archive this change.
