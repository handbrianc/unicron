# Design

## Context

Measured locally before the change:

- `unicron-app:latest` = 1.22 GB, including 291 MB of
  `@colbymchenry/codegraph` (with a duplicate 123 MB bundled Node and a 49 MB
  duplicate `tree-sitter-wasms` set), 271 MB `opencode`, ~160 MB Debian
  Node/npm + ICU, and a baked e2e demo fixture.
- `unicron-lean-verifier:latest` = 3.25 GB, of which `/opt/lean` is 2.48 GB:
  1.73 GB `.olean*`, 418 MB `.ir/.ir.sig`, 246 MB unstripped
  `libleanshared.so`.
- `postgres:17-alpine` = 439 MB (183 MB `libLLVM`, 31 MB ICU data, 24 MB
  bitcode, debug-info-bearing binaries), `nats:2-alpine` = 43 MB, plus the
  13 MB `projects-init` alpine image.

The single runtime image folds the required payloads once and removes the
e2e/debug/unused payloads. Built result: one `unicron:local` image with a
~1.0 GiB rootfs (`du -sh /` inside the container ~1011 MiB; Docker's image
store reports ~1.44 GB), used by every Compose service, replacing the
previous multi-image stack (roughly 6.5 GB total across app, verifier, e2e,
stub, Postgres, NATS, and init images).

## Goals / Non-Goals

**Goals:**

- Exactly one runtime image target `unicron`, `FROM scratch`, used by every
  Compose service.
- No separate init image/service; no e2e stub/fixture in the runtime image.
- PostgreSQL 17 and NATS binaries/runtime libraries included and runnable from
  the same image.
- Lean runtime pruned from 2.48 GB to the minimal Init closure needed to
  verify `Unicron.Intent` / `Unicron.PrdDiscovery` proofs, with debug symbols,
  `.ilean` files, and the full Lean/Std libraries dropped; only the closure's
  minimal `.ir`/`.ir.sig` files needed by the embedded libraries are kept.
- Keep non-root runtime identity and project mount ownership semantics, and
  keep the verifier's root/no-network/read-only isolation.

**Non-Goals:**

- No multi-architecture build (x86_64 remains the existing assumption).
- No change to factories' application toolchains (JDK/Maven/etc. stay out).
- No change to the verifier socket protocol, proof manifests, or axiom rules.
- No database/broker feature work beyond running the existing PostgreSQL 17
  and NATS JetStream services from the shared image.

## Decisions

### D1 — One runtime target, shared by every service

`Dockerfile` ends in a single `FROM scratch AS unicron` stage. Build-only
stages remain (`cargo-builder`, `assets-builder`, `app-toolchain`,
`lean-toolchain`, `postgres-toolchain`, `nats-toolchain`) and copy their
minimal payloads into the one runtime rootfs. The old `app`, `verifier`,
`e2e`, and `stub` targets are deleted.

`docker-compose.yml` gives every service the same `image: unicron:local` and
the same build anchor (`target: unicron`, provenance args). Services select
their role by command/entrypoint, not by a different image:

- `app`: default `runtime-entrypoint` + `unicron serve`.
- `postgres`: `postgres-entrypoint` (runs the in-image PostgreSQL server).
- `nats`: `entrypoint: []`, command `nats-server ...`.
- `lean-verifier`: `entrypoint: []`, command `intent-proof-verifier`.
- `e2e-app` / `e2e-lean-verifier`: same image, e2e environment/mounts.

### D2 — Minimal PostgreSQL 17 payload

`postgres-toolchain` starts from `postgres:17-alpine`, deletes
`usr/lib/libLLVM*`, `usr/local/lib/postgresql/bitcode`, `llvmjit.so`, and all
server/client binaries except `postgres`, `initdb`, `psql`, `pg_isready`,
`pg_ctl`, and `createdb`; keeps extension `.so`/SQL payloads used by
`initdb` and migrations; copies the ELF dependencies via `ldd`; keeps the
Alpine musl loader (`/lib/ld-musl-x86_64.so.1`) and ICU data
(`/usr/share/icu`); strips binaries and libraries. PostgreSQL runs with
`jit=off` (LLVM JIT removed) and `--no-locale --encoding=UTF8`.

`postgres-entrypoint` runs as root in Compose, resolves the runtime UID/GID
(default `UNICRON_UID`/`UNICRON_GID` or `1000:1000`), writes runtime
passwd/group entries, chowns the dedicated `pgdata` volume when needed, drops
to that UID/GID with `setpriv`, and on first start runs `initdb` with the
configured `unicron` role/password/database, creates the database, and execs
`postgres` in the foreground. Existing volumes are preserved; only the data
directory ownership is adjusted if required.

### D3 — NATS folded in

`nats-toolchain` copies and strips `/usr/local/bin/nats-server` from
`nats:2-alpine`. The `nats` Compose service runs it as UID `1000:1000` with
JetStream (`-js`), monitor port `8222`, and `/data` volume; no external NATS
image is pulled.

### D4 — Entrypoint replaces `projects-init`

`projects-init` (and its `alpine:3.22` image) is removed. The `app` service
runs the shared image's `runtime-entrypoint` as root; when
`UNICRON_PROJECTS_SOURCE` is the named volume marker `projects`, it chowns only
the volume root (`UNICRON_PROJECTS_ROOT`, default `/projects`) to the runtime
UID/GID, never a host bind mount and never recursively. It then writes the
runtime passwd/group entries for the actual numeric UID/GID and uses `setpriv`
to drop to that identity before exec'ing `unicron serve`. When started
non-root (e.g. direct `docker run --user`), the entrypoint keeps its existing
passwd/group update behavior and execs directly. The image still defaults to
`USER 1000:1000`.

### D5 — Lean runtime pruning and checker validation

Lean 4.37.0's `Init` module is replaced in the runtime with a small custom
`Init.olean` compiled from `docker/lean/Init.lean` (`prelude` + minimal
imports: `Init.Prelude`, `Init.Core`, `Init.Data.String.Basic`,
`Init.Data.List.Basic`, `Init.Data.Bool`, `Init.Data.Nat.Basic`). The
runtime copies only the transitive module closure listed in
`docker/lean/modules.txt` (`.olean`, `.olean.private`, `.olean.server`, plus
the closure's minimal `.ir`/`.ir.sig` compiler outputs — about 10.8 MB total;
tested without them, `Unicron/PrdDiscovery.lean` fails with `Unknown constant
List.foldl._at_.Array.appendList.spec_0`, so the closure's `.ir` files are
required), plus `bin/lean`, `libleanshared.so` (stripped from 247 MB to
~175 MB), and the small shared libraries. `.ilean` files and the full
`Lean`/`Std` libraries are dropped. `deriving Repr` is removed from
the embedded `Unicron.Intent` and `Unicron.PrdDiscovery` libraries because
proofs do not need it and it pulled heavy noncomputable/Repr modules.

Generated checkers no longer import `Lean`/`Lean.Elab.Command` or use
`run_cmd collectAxioms`. They emit theorem declarations plus
`#print axioms <full-name>` for each checker theorem. The trusted verifier
parses those lines in Rust: every expected theorem must appear; every listed
axiom must be in `{propext, Quot.sound, Classical.choice}`; otherwise fail
with `forbidden axiom`/missing theorem error. Only after this validation does
Rust emit the `UNICRON_PROOF_VERIFIED` / `UNICRON_PRD_DISCOVERY_VERIFIED`
marker into the returned output. This keeps kernel/soundness checks while
allowing the verifier to drop full Lean meta/Std libraries. `#print axioms`
and `by decide` work with the minimal Init closure.

### D6 — App/CodeGraph/OpenCode trimming

- Keep `opencode` binary (required to self-host OpenCode) as upstream ships
  it. It has no debug sections, and GNU strip corrupts its Bun standalone
  payload (the stripped binary loses the embedded script and `opencode serve`
  fails); the build asserts it has no `.debug` sections and smoke-runs
  `opencode --version` / `opencode serve --help`.
- Drop Debian Node, `/usr/share/nodejs`, and npm from the runtime rootfs.
  Point `/usr/local/bin/node` at CodeGraph's bundled Node 24 binary (the two
  pinned CLIs use it via `#!/usr/bin/env node`). Strip the bundled Node
  (118 MB -> ~101 MB).
- Remove CodeGraph's unused duplicate
  `.../lib/node_modules/tree-sitter-wasms` tree (~49 MB); keep the grammar
  `lib/dist/extraction/wasm` set used by `grammars.js`. Remove `.map` and
  `.d.ts` files from global node modules (~11 MB).
- Remove the e2e demo fixture copy from the runtime image (`/app/factory`).
- Keep git, CA certs, ssh config, shell/coreutils utilities, `setpriv`,
  `openspec`, `codegraph`, `opencode`, and basic verification utilities
  (`uname`, `cmp`, `od`, `base64`, ...). Reject application SDKs.
- Strip ELF binaries/libraries during the build stages where safe; final
  rootfs is assembled only from stripped/minimal payloads (except OpenCode's
  upstream Bun standalone binary, which has no debug sections but must not be
  stripped).

### D7 — E2E harness without an e2e image

The e2e Compose profile uses the same `unicron:local` image for `e2e-app` and
`e2e-lean-verifier`. The stub OpenCode server is built on the host via
`cargo build -p unicron-server --example stub_opencode` and launched by
`e2e/compose-global-setup.ts` as a detached host process under the test
runner identity; teardown kills it. The factory directory is bind-mounted at
the same absolute path in `e2e-app`, `e2e-lean-verifier`, and the host stub,
so project-relative writes work without `/app/factory` image copies.
`OPENCODE_BASE_URL` points at `host.docker.internal:<E2E_STUB_PORT>` and
`extra_hosts` maps `host.docker.internal` to the host gateway. The database
scratch setup/teardown still runs `psql` through the shared `postgres`
service.

### D8 — CI and documentation

CI builds `--target unicron`, verifies OCI labels, renders both Compose
profiles to assert every service shares the single image, no init/external
image services exist, required OpenCode volumes remain, and inspects the
image for forbidden e2e/debug payloads, bounded pruned Lean module/IR counts
(no `.ilean` or full Lean/Std libraries), and presence of postgres/nats/Lean
binaries. README and OpenSpec specs are updated to match.

## Risks / Mitigations

- **Pruned Lean might miss a module needed by a valid proof**: keep the custom
  Init import set minimal-but-sufficient for the documented `by decide`
  contract, include the full transitive closure in `modules.txt`, and verify
  with core intent-proof and PRD-discovery tests plus image smoke proofs.
- **PostgreSQL Alpine binaries need matching musl libs**: copy ldd dependencies
  and `/lib/ld-musl-x86_64.so.1`; test initdb + psql against a fresh volume.
- **Dropping Debian Node breaks OpenSpec/CodeGraph**: test both CLIs with the
  bundled Node symlink; CI image check can include a `--version` smoke.
- **Entrypoint root start vs non-root identity**: root is only used to fix
  volume root ownership and write runtime passwd/group entries; all long-living
  app/OpenCode processes are exec'd under `setpriv` with `UNICRON_UID/GID`.
- **Existing volumes from older images**: Postgres entrypoint handles ownership
  migration of the dedicated pgdata volume; projects volume root behavior is
  documented for explicit migration.
