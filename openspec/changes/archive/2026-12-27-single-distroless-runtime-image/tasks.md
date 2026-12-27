# Tasks

## 1. Lean checker and pruned library inputs

- [x] 1.1 Remove `deriving Repr` from `crates/core/lean/Unicron/Intent.lean` and `crates/core/lean/Unicron/PrdDiscovery.lean`; update `generate_check_module` and `generate_prd_check_module` to emit `#print axioms` for every checker theorem without importing `Lean`/`Lean.Elab.Command`/`run_cmd`.
- [x] 1.2 Add trusted axiom-report parsing in `crates/core/src/intent_proof.rs` (expected theorem names must appear; only `propext`, `Quot.sound`, `Classical.choice` allowed; reject with `forbidden axiom` otherwise) and use it in both intent and PRD verification, emitting the verification marker only after validation.
- [x] 1.3 Update affected core tests for the checker output and for proofs that previously imported full Lean/run_cmd (sorry/custom-axiom rejection remains; untrusted overwrite attempts fail closed); verify targeted `cargo test -p unicron-core intent_proof prd_discovery`.

## 2. Runtime image build

- [x] 2.1 Add `docker/lean/Init.lean` and `docker/lean/modules.txt` (minimal Lean 4.37.0 Init closure) and rewrite `lean-toolchain` to compile the custom Init, copy only listed modules, strip `libleanshared`, and smoke-test `by decide` + `#print axioms`.
- [x] 2.2 Add `postgres-toolchain` (PostgreSQL 17 payload without LLVM JIT/bitcode, ldd libs, ICU data, stripped) and `nats-toolchain` (stripped NATS server) stages; add entrypoint scripts `docker/postgres-entrypoint.sh` and update `docker/runtime-entrypoint.sh` for root init/drop and projects volume root ownership.
- [x] 2.3 Rewrite `Dockerfile` to a single `FROM scratch AS unicron` runtime stage: include unicron/verifier binaries, assets, baked config, tooling with CodeGraph bundled Node (no Debian Node/npm), pruned CodeGraph tree, stripped binaries where safe (OpenCode upstream binary kept unstripped to preserve its Bun standalone payload), PostgreSQL/NATS payloads, pruned Lean, entrypoints; remove `app`/`verifier`/`e2e`/`stub` targets and e2e fixture/stub copies.
- [x] 2.4 Build the `unicron` image and verify content/size constraints: no stub/demo fixture/source maps/tree-sitter-wasms/nodejs/Lean full library/.ilean/libLLVM, only minimal Lean closure `.ir` retained; PostgreSQL and NATS binaries and Lean present; provenance labels build correctly.

## 3. Compose deployment

- [x] 3.1 Rewrite `docker-compose.yml` so every service (`app`, `postgres`, `nats`, `lean-verifier`, `e2e-app`, `e2e-lean-verifier`) uses the single `unicron:local` build/image with shared provenance args; remove `projects-init`; implement `postgres`/`nats` services with healthchecks and persistent volumes.
- [x] 3.2 Update `app` service to root entrypoint with `UNICRON_UID/GID` env and `UNICRON_PROJECTS_SOURCE`, preserving projects bind mount, OpenCode volumes, verifier socket, ports, and environment variables.
- [x] 3.3 Update e2e profile/harness (`docker-compose.yml`, `e2e/compose-global-setup.ts`, `e2e/compose-global-teardown.ts`) to use the shared image, run the stub on host, mount the factory at the same absolute path, and clean up the stub/process state; validate `docker compose --profile e2e config`.

## 4. CI, docs, and specs

- [x] 4.1 Update `.github/workflows/ci.yml` image job for target `unicron`, single-image/shared-service assertions, forbidden payload absence, folded binary presence, and provenance checks.
- [x] 4.2 Update `README.md` container/image/quickstart/volume/e2e/toolchain sections to describe the single image, entrypoint init, folded PostgreSQL/NATS, host-run e2e stub, and pruned tooling.
- [x] 4.3 Update `openspec/config.yaml` context and sync delta specs into `openspec/specs/`; validate `openspec validate --changes --strict` / specs.

## 5. Verification and closeout

- [x] 5.1 Run `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, hydrate clippy where available, and targeted/full `cargo test --workspace` (noting DB/NATS-backed tests may skip when unavailable).
- [x] 5.2 Smoke-test the built image: run unicron binary/version, node/openspec/codegraph/opencode versions, pruned Lean proof + axiom validation, postgres initdb/start/database creation, nats server startup, and runtime entrypoint privilege drop; run a Compose stack smoke if feasible.
- [x] 5.3 Complete task checkboxes, sync specs, archive the change, commit on `change/single-distroless-image`, and prepare/push branch and PR per repo workflow.
