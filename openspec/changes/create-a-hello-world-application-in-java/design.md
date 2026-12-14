# Design: create-a-hello-world-application-in-java

## 1. Current state (as observed 2026-12-14)

This section is the ticket's current-state documentation: the Definition of
Ready gate seeds `current_state_doc` from this file when the change is linked,
and the implementer reads it before touching the tree.

### 1.1 The factory project

- The repository is **unicron**, a Rust workspace. Root `Cargo.toml` declares
  the `unicron` binary and workspace members `crates/core`, `crates/config`,
  `crates/opencode-client`, `crates/orchestrator`, `crates/server`
  (`edition = "2024"`, resolver 2). The root `src/` holds only `main.rs` and
  `cli.rs`.
- Build and test are `cargo build` / `cargo test --workspace`; formatting and
  lint are `cargo fmt --check` and `cargo clippy --workspace --all-targets`.
  Integration tests that need Postgres/NATS skip with a notice when the
  services are unreachable, so `cargo test --workspace` passes on a fresh
  clone (recorded in `openspec/config.yaml`, "Implemented baseline").
- Browser E2E is Playwright under `e2e/` (`cd e2e && npm test`, plus the
  Compose profile); it covers board behavior only.
- There is **no** `examples/` directory today, and no Java source, build file,
  JVM toolchain, or Java dependency anywhere in the source tree, manifests,
  Dockerfile, Compose, or project docs (searched 2026-12-14; the only "java"
  spellings in the tree are the word `JavaScript` in the board's SSR
  comments).
- `.github/` contains only `pull_request_template.md` — there is no CI
  workflow to update. The `Dockerfile` is a Rust builder (`rust:1.97`) onto
  Debian trixie, and `docker-compose.yml` runs Postgres, NATS, and the app;
  none of them carry a JDK.
- The root `AGENTS.md` is **stale** relative to the tree: it describes a
  scaffolded single-file binary with "no test suite" and no external
  dependencies, while the workspace has five crates and extensive tests. It
  is not a reliable current-state source; the specs, `config.yaml`, and the
  code are. Fixing it is out of scope (see §7).

### 1.2 Gate mechanics this change must satisfy

- **Definition of Ready** (`crates/core/src/gate.rs`): the ticket must link a
  proposal, be approved by a human, carry an atomicity verdict, and carry
  non-empty current-state documentation. The server derives the atomicity
  verdict from the change's `checklist.md` or `tasks.md` (presence is the
  breakdown evidence) and the current-state doc from this `design.md`
  (`crates/server/src/state/mod.rs`, `derive_ready_inputs`).
- **Definition of Done**: the verifier runs the suites and writes
  `test-results.json` into this change directory in the ticket's
  `TestResults` shape (`unit`, `integration`, optional `e2e`; each a
  `{passed, summary, output_ref?}` object); the runner attaches it before the
  advance attempt. `e2e` is required only when the ticket is
  dashboard-facing. This ticket is not dashboard-facing.
- The gates are pure over ticket state: nothing in them inspects the Java
  code. The evidence contract is the recorded results file, not a checkmark.

### 1.3 Toolchain state on the planning host (Debian 13 trixie)

- `java`, `javac`, `mvn`, and `gradle` are **absent**. `apt-get` is present
  and the Debian and Maven Central package hosts are reachable, so installing
  a headless JDK is feasible.
- The build and test path chosen below requires only a JDK: no dependency
  download at build or test time, so verification does not depend on Maven
  Central staying reachable.

### 1.4 Guidance precedence observed during planning

The planner session carries the bestpractices sidecar's guidance (its
`AGENTS.md` and volume set, including Vol 22 role foundations). That guidance
describes the **sidecar's own Markdown library**, not this repository; the
factory project's real layout is the Rust workspace above. Precedence for this
change: this repository's specs, `config.yaml`, and observed code win; the
sidecar's role and workflow principles are advisory and were used as such
(atomic change, current-state documentation, test evidence). Planning basis:
Vol 0 (precedence and tiers), Vol 10 (test strategy), Vol 12 (change
atomicity), Vol 22 (planner role). Workload tier: local example, no production
surface and no Tier 0-1 exposure.

## 2. Goals / Non-goals

**Goals**
- A runnable Java Hello World console application with tests, verifiable on a
  host that has only a JDK.
- Zero impact on the Rust workspace, its build, its tests, the image, and the
  board.
- Documentation that lets the next Java-shaped ticket start from this example
  without re-deriving the toolchain.

**Non-goals**
- Adopting Maven/Gradle/JUnit or any JVM dependency manager.
- Any change to unicron's declared stack, workspace, Docker, Compose, or CI.
- Publishing/signing the artifact, cross-platform packaging, or Windows
  support for `build.sh`.
- Fixing the stale root `AGENTS.md`.

## 3. Decisions

### D1 — `examples/java-hello-world/`, outside the cargo workspace

The example is a sibling of the product, not a member of it. `examples/` is
readable for what it is, and cargo auto-discovers only `examples/*.rs` and
`examples/*/main.rs` directories, so a Java tree without `main.rs` is not a
cargo target. Alternatives rejected: a new workspace crate (would force cargo
to own a non-Rust build); a root-level `hello-world/` (implies a second
product); a separate repository (a different factory project — not available
under this ticket's binding and out of scope).

### D2 — JDK-only build (`build.sh`), no build tool or test framework

`build.sh` drives `javac`/`jar`/`java` directly with `build`, `test`, `run`,
and `clean` targets. Rationale: the smallest atomic footprint, and a build and
test path with **no third-party downloads**, which is also the most honest
smoke test of the factory's non-Rust path. Alternatives rejected: Maven or
Gradle + JUnit (adds a tool to install, a dependency graph to download, and
version drift for a seven-file example; negotiable later if the example grows).
The script targets POSIX shell on Linux/macOS; Windows is out of scope.

### D3 — The observable contract is one line: `Hello, World!`

`Greeter.greet()` returns `Hello, World!` as a pure function (no I/O, no
locale, no configuration). `App.main` prints it via `println`, i.e. the
greeting followed by the platform line separator, and returns normally (exit
0). The integration test asserts against `"Hello, World!" +
System.lineSeparator()` so the check is exact and portable rather than
hard-coding `\n`. The capital `W` and the comma are part of the contract; the
ticket's "Hello World" wording is normalized to the conventional spelling in
one decided place rather than left ambiguous.

### D4 — Two test layers, both process-verifiable

- **Unit** (`GreeterTest`): asserts the exact greeting, that it is non-empty,
  and that repeated calls are identical (determinism). Pure, no process spawn.
- **Integration** (`AppIntegrationTest`): builds nothing itself; it runs the
  packaged jar with `ProcessBuilder`, captures stdout and stderr separately,
  and asserts exit code 0, stdout equal to the single expected line, and empty
  stderr. This is the end-to-end proof that the artifact a user would run does
  what the application promises.
- Both are plain Java classes with `main`, print a one-line result, and call
  `System.exit(1)` on failure, so `build.sh test` propagates the exit code.
  No framework, no reflection, no test discovery magic.
- Each test is proven able to fail: task 3.4 injects a deliberate defect in
  the greeting (unit) and in `App`'s output (integration), confirms the
  relevant suite fails, then reverts. This keeps the Definition of Done's
  "tests pass" from being satisfied by a test that cannot fail.
- No browser E2E: the ticket is not dashboard-facing, and the board is not
  touched.

### D5 — JDK 17+ is an environment prerequisite; 21 LTS preferred

Sources use only language features available at 17; `build.sh` compiles with
`--release 17` so the produced classes do not depend on a newer host JDK. The
verification run records `javac -version` in the verifier's `test-results.json`
summaries and in the PR description. No JDK path, package manager command, or
network dependency is committed. If no JDK can be provisioned, verification
must fail visibly rather than record unverified results.

### D6 — The Rust tree is untouched; no-regression is part of the contract

No change to `Cargo.toml`, any crate, `Dockerfile`, `docker-compose.yml`,
`e2e/`, or `.github/`. The example carries its own `.gitignore` for `build/`.
Verification confirms cargo's target list is unchanged and
`cargo test --workspace` stays green. This keeps the change atomic and makes
the "don't restructure the product for an example" boundary checkable in
review. `openspec/config.yaml`'s stack context is also untouched: no stack
decision is made here — the example is documented in its own README, and
promoting Java to a product stack would be an estate decision (see §7).

### D7 — Documentation ships with the change, scoped to the example

`examples/java-hello-world/README.md` states the purpose, the JDK
prerequisite, the four commands, the expected output, the layout, why the
example is not in the cargo workspace, and how to verify it. Root `README.md`
and `AGENTS.md` are not edited: the example does not change how unicron is
built or run, and the stale-`AGENTS.md` repair is a separate documentation
change (see §7). A reader who lands in the example directory gets everything
needed without touching the product docs.

### D8 — Packaging is a manifest jar

`build.sh build` compiles to `build/classes/` and packages
`build/java-hello-world.jar` with `Main-Class: com.unicron.hello.App` in the
manifest, so `java -jar build/java-hello-world.jar` is the runnable artifact
the integration test exercises and the README documents. `build/` is ignored
by git and removed by `clean`.

### D9 — Definition of Done evidence for a non-cargo suite

The verifier writes `test-results.json` in this change directory with
`unit` and `integration` entries (`e2e` omitted/null), each carrying the
observed command summary and an `output_ref` when a run is captured. The
results are the verifier's observed output; the implementer does not
pre-fill them. This is the same evidence contract the cargo-based tickets use,
applied to `./build.sh test`.

## 4. Risks / trade-offs

- **JDK provisioning can fail** (no package, no network, no permissions).
  Verification then has no honest result; the ticket escalates through the
  failing-tests path instead of recording a green suite. No workaround that
  fakes a JVM is acceptable.
- **A Java tree in a Rust repo invites scope creep** (someone adds it to
  Docker or CI "while here"). D6 and the diff-scope acceptance criterion make
  the boundary explicit; a future decision to support Java as a product stack
  is an estate decision, not this ticket.
- **Hand-rolled tests are less standard than JUnit.** Accepted for one
  module: they assert real output and can demonstrably fail, which is what the
  gate needs. If the example grows, adopting Maven + JUnit is a clean
  follow-up because the contract is already process-level.
- **`build.sh` is POSIX-only.** Stated in the README; cross-platform support
  is not a hello-world concern.
- **The stale root `AGENTS.md`** will keep misleading agents until fixed; this
  change explicitly does not rely on it and records the drift (§7).

## 5. Verification plan

Run on a host with JDK 17+:

1. `javac -version` → 17 or newer (record the exact string).
2. `cd examples/java-hello-world && ./build.sh test` → exit 0; both suites
   report pass.
3. `./build.sh run` → exactly one line, `Hello, World!`; exit 0.
4. Defect injection: change the greeting to `Hello, world!` → unit fails;
   revert. Make `App` print an extra line → integration fails; revert. Both
   green again.
5. `cargo metadata --no-deps --format-version 1` → the target list is the same
   as before the change (no Java target appears); `cargo test --workspace` →
   green, with the usual skips when Postgres/NATS are absent.
6. `git diff --stat` (branch vs `main`) → only the example directory and this
   change directory.
7. Verifier records `test-results.json` (unit + integration; no e2e) and the
   DoD gate reads it.
8. When the OpenSpec CLI is available in the implementing/verifying
   environment: `openspec validate --all`, and `openspec validate
   --archived` before archiving. (The CLI is not installed on the planning
   host as of 2026-12-14; structural validation here is by inspection, and
   `skip_specs: true` is recorded because the change has no spec deltas.)

## 6. Rollout / rollback

The change is additive and off the product path: rollout is the merged PR.
Rollback is deleting `examples/java-hello-world/`; no data, schema, image, or
runtime state is involved. Archiving records `skip_specs: true`, so no main
spec is synced.

## 7. Follow-ups (not this ticket)

- Repair the root `AGENTS.md` (single-file scaffold description, "no test
  suite" claim) and any other stale development documentation in a dedicated
  documentation change.
- If Java becomes a supported product stack rather than an example, decide the
  build tool, toolchain provisioning, CI job, and image contents as an
  estate-level change — do not grow them implicitly inside this example.

## 8. Open questions

None. The greeting, placement, toolchain, test layers, and evidence shape are
decided; the only pending input is the human Definition-of-Ready approval,
which the reviewer should use to confirm the scope interpretation in
`proposal.md` before any code is written.
