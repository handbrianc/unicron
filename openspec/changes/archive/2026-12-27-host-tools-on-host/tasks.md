# Tasks

- [x] 1.1 Core: add `host_tool_installation` escalation case, typed host-tool install request on escalation/block info, audit outcome, migration 0010, and core tests.
- [x] 1.2 Server host tools: implement bridge operations (probe/run/install with path maps, package plans, sudo stdin password), Unix-socket transport, direct local backend, and host bridge server/client tests.
- [x] 1.3 CLI: add `unicron host-bridge` and `unicron host-exec` subcommands and Dockerfile PATH shims for tar/zip/unzip/jar/java/javac/mvn.
- [x] 1.4 Orchestrator: add `host-tool-missing` verdict parsing, prompt protocol/operating rules, provisioning port/outcome kinds, runner/engine retry and escalation handling, and tests.
- [x] 1.5 Server wiring/API: inject host-tool backend, add approve endpoint and Leptos server function with request-scoped sudo password redaction/validation, resume-on-success/failure-stays-blocked, and API tests.
- [x] 1.6 UI: render host-tool install request, approve button, and sudo password field in blocked drill-down; add Playwright coverage.
- [x] 1.7 Compose/docs: socket env/mount, README host bridge/tooling docs, config context update.
- [x] 1.8 Validate (fmt, clippy, hydrate clippy, workspace tests, Playwright, openspec strict), archive change, commit, push, open PR.
