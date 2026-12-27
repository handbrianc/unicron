# Proposal

## Why

The Docker deployment currently pulls and builds five images: a 1.22 GB
`unicron-app`, a 3.25 GB `unicron-verifier` (2.48 GB of unpruned Lean runtime),
a separate `e2e` image, a `stub` image, plus `postgres:17-alpine`,
`nats:2-alpine`, and an `alpine:3.22` one-shot `projects-init` image. The app
image also carries the e2e Compose fixture (`/app/factory`), Debian Node/npm
with its large system module tree, duplicate CodeGraph WASM grammars, and
unstripped/diagnostic artifacts. The result is several gigabytes across images
even though Unicron needs one self-contained runtime.

## What Changes

- Build **one** runtime image target, `unicron` (`FROM scratch`), and remove
  the separate `app`, `verifier`, `e2e`, and `stub` runtime targets. Every
  Compose service (`app`, `postgres`, `nats`, `lean-verifier`, and the e2e
  profile services) runs from that same image tag.
- Fold the minimal PostgreSQL 17 server/init/client binaries and supporting
  runtime libraries into the image, and run PostgreSQL as a Compose service
  from the same image. Remove LLVM JIT, bitcode, and unused build payloads
  from the PostgreSQL payload while keeping migrations and normal queries
  working.
- Fold the static NATS server binary into the same image and run NATS as a
  Compose service from that image.
- Eliminate the separate `projects-init` image/service: the `app` entrypoint
  performs the named `projects` volume root ownership setup when the container
  starts as root, then drops to the configured `UNICRON_UID`/`UNICRON_GID`
  before exec'ing the application. Host bind mounts are still never chowned.
- Remove e2e-only payload from the runtime image: no `stub_opencode` binary,
  no baked demo-change fixture, no `e2e` target. The e2e Compose harness
  builds/runs the stub server on the host and mounts the factory directory at
  the same absolute path in containers.
- Trim the runtime payload:
  - Prune Lean 4.37.0 to the minimal `Init` closure needed to compile and
    axiom-check `Unicron.Intent` / `Unicron.PrdDiscovery` proofs, strip the
    Lean shared library, retain only the closure's minimal `.ir`/`.ir.sig`
    files needed to compile the embedded libraries, and drop `.ilean` and
    unused modules.
  - Replace the generated Lean `run_cmd`/`collectAxioms` checker with
    `#print axioms` output validated by the trusted verifier in Rust.
  - Remove the embedded `deriving Repr` clauses from the Lean libraries from
    the verification path (not required by proofs) to shrink the closure.
  - Use the CodeGraph bundle's own Node runtime as the single Node runtime and
    drop Debian Node/npm and `/usr/share/nodejs`; prune CodeGraph's unused
    duplicate `tree-sitter-wasms`, source maps, and type declarations; strip
    bundled binaries where safe (OpenCode's upstream Bun standalone binary has
    no debug sections but must stay unstripped because stripping breaks its
    embedded payload).
  - Strip ELF binaries/libraries in the runtime rootfs and include only the
    runtime libraries the tools need. Keep Unicron's bootstrap/verification
    utilities (`git`, `openspec`, `codegraph`, `opencode`, `bash`, core POSIX
    utilities, CA certs) and the existing application-project toolchain
    exclusion.
- Update CI image checks, Compose configuration, README, and OpenSpec
  specifications for the single-image layout and size/content guarantees.

## Capabilities

### New Capabilities

(none)

### Modified Capabilities

- `factory-configuration`: single runtime image layout, folded PostgreSQL/NATS
  binaries and services, entrypoint-based projects volume initialization (no
  separate init image), non-root runtime identity, provenance metadata, and
  documentation alignment.
- `ci-gates`: image CI builds the single `unicron` runtime target, asserts
  one runtime target and shared image across Compose services, verifies
  provenance labels, and checks the runtime image excludes e2e/test artifacts
  and oversized debug payloads.
- `intent-proof`: generated checker emits `#print axioms`; the verifier
  validates reported axioms and emits the success marker only after allowed
  axioms are confirmed, using the pruned Lean runtime.

## Impact

- `Dockerfile`: rewritten multi-stage build producing one scratch runtime stage
  with pruned Lean, CodeGraph/OpenSpec/OpenCode tooling, PostgreSQL, NATS,
  and entrypoints.
- `docker-compose.yml`: all services use the shared `unicron:local` image;
  `projects-init` removed; PostgreSQL/NATS use in-image binaries; e2e stub runs
  on host; e2e app/verifier use same-path factory mounts.
- `docker/runtime-entrypoint.sh` (+ new postgres entrypoint): root init/drop
  logic for projects volume and PostgreSQL data volume.
- `crates/core/src/intent_proof.rs`, `crates/core/src/prd_discovery.rs`,
  `crates/core/lean/**`: minimal checker generation, axiom parse validation,
  trimmed Lean library imports.
- `.github/workflows/ci.yml`, `README.md`, `openspec/*` docs/specs, and
  `e2e/compose-global-setup.ts` / teardown harness.
