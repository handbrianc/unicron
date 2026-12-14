# Proposal: create-a-hello-world-application-in-java

## Why

The factory project (this repository) is a Rust workspace: five crates, the
`unicron` CLI/board binary, and `cargo` as the only build and test runner. The
tree contains no Java source, JVM toolchain, build file, or Java dependency
(the only "java" spellings in the tree are the word `JavaScript` in the
board's SSR comments), and no archived OpenSpec change has produced a Java
deliverable. The ticket asks for a simple Hello World application in Java, and
this change delivers exactly that: a self-contained, runnable Java console
program with tests, added to the repository as an example artifact.

It is worth an atomic ticket rather than a throwaway file for two reasons.
First, it is the factory's first delivered *application* in a second language:
the Definition of Done (unit and integration results recorded in
`test-results.json`) must hold for a build that `cargo` does not run, which
proves the harness rather than exercising it on its home turf. Second, a
minimal Java skeleton with a network-free build and test path is reusable —
the next Java-shaped ticket starts from a known-good example instead of
inventing one.

The Rust product is untouched: no crate, binary, image, or board surface
changes.

## Scope interpretation

"Application" is read as a **console application** that prints the greeting,
placed under `examples/java-hello-world/` and deliberately outside the cargo
workspace. It is not a Spring/service application, not a change to unicron's
declared Rust stack, and not a new repository or a second factory project.
Those readings would be different (and much larger) tickets; if review wants
one of them, this proposal is the wrong shape and should be replaced before
approval. The exact output contract is `Hello, World!` on one line.

## What Changes

- Add `examples/java-hello-world/`, a self-contained Java 17+ console
  application in package `com.unicron.hello`: `Greeter` (the greeting as a
  pure function) and `App` (the entry point that prints it).
- Add `build.sh`, a dependency-free build and test driver with `build`,
  `test`, `run`, and `clean` targets: `javac` compiles, a manifest jar is
  packaged, and `java` runs it. No Maven, Gradle, JUnit, or network access is
  required at build or test time.
- Add unit and integration tests as small Java programs that exit non-zero on
  failure: the unit test asserts the greeting contract; the integration test
  spawns the packaged jar and asserts exit code 0, exactly one line of stdout
  equal to `Hello, World!`, and empty stderr.
- Add a scoped `.gitignore` for the example's `build/` output and a `README.md`
  documenting the JDK prerequisite, the commands, the layout, and the fact
  that the example is not part of the Rust workspace.
- Provision a JDK as an environment prerequisite for the verification run (the
  current host has none); the observed version is recorded in the verifier's
  results summaries and the PR description. No committed artifact depends on
  the host's package manager.

## INVEST check

| Letter | How this proposal satisfies it |
| --- | --- |
| **I**ndependent | No dependency on another ticket, on the Rust crates, or on the factory's runtime. It can land before or after any other work. |
| **N**egotiable | The observable contract (the greeting, one line, exit 0) is fixed. Build tooling (plain `javac` vs a build tool) and the example's placement are the negotiable parts; design D1/D2 records the proposed choice and the alternatives rejected. |
| **V**aluable | Delivers the requested Java application and gives the factory a minimal, non-Rust deliverable proven through its own gates. |
| **E**stimable | Seven files total — four Java sources, one build script, a README, and a scoped `.gitignore`; every task names its exact file and verification command. |
| **S**mall | One outcome: a runnable, tested Hello World example. No product code, no schema, no UI, no deployment change. |
| **T**estable | Unit assertion on the greeting; process-level integration assertion on stdout, stderr, and exit code; `cargo test --workspace` unchanged as the no-regression check. Deliberate-defect runs prove both tests can fail. |

## Acceptance criteria

- On a host with JDK 17+ (and no Maven/Gradle/network), `cd
  examples/java-hello-world && ./build.sh test` exits 0.
- `./build.sh run` prints exactly one line, `Hello, World!`, and exits 0.
- The unit test fails when the greeting is mutated (for example
  `Hello, world!`), and the integration test fails when the program prints
  anything other than the single expected line; both pass again when reverted.
- `cargo test --workspace` remains green, and the cargo target list is
  unchanged (the example directory is not a cargo target).
- Unit and integration results are recorded for the Definition of Done gate;
  browser E2E is not applicable (the ticket is not dashboard-facing).
- The change's diff touches only `examples/java-hello-world/` plus this
  OpenSpec change directory.

## Capabilities

### New Capabilities

None. The example is not a runtime capability of unicron and changes no
observable behavior of the product; `skip_specs: true` is recorded in the
change's `.openspec.yaml`.

### Modified Capabilities

None. No delta to `agent-orchestration`, `factory-configuration`,
`kanban-board`, `service-proxy`, `session-linkage`, or `ticket-management`.

## Impact

- **Files added** (all under `examples/java-hello-world/`):
  `build.sh`, `README.md`, `.gitignore`,
  `src/main/java/com/unicron/hello/Greeter.java`,
  `src/main/java/com/unicron/hello/App.java`,
  `src/test/java/com/unicron/hello/GreeterTest.java`,
  `src/test/java/com/unicron/hello/AppIntegrationTest.java`.
- **Files changed**: none outside the new directory and this change directory.
  `Cargo.toml`, the crates, `Dockerfile`, `docker-compose.yml`, `.github/`,
  and the root `README.md` are untouched.
- **Environment**: a JDK (17+, 21 LTS preferred) must be installed for the
  verification run; it is a host prerequisite, not a committed dependency.
- **Workflow**: implement on a branch/worktree created for this change, land
  through a PR against `main`, and archive with `skip_specs: true` (no spec
  deltas to sync).
- **Definition of Ready (for the human reviewer)**: proposal (this file),
  atomic breakdown (`tasks.md`), and current-state documentation
  (`design.md`) are present; the remaining DoR criterion is the human
  approval recorded on the ticket.

## Definition of Ready status

| DoR criterion | Status |
| --- | --- |
| Proposal linked and in INVEST format | Met — this file |
| Implementation broken down atomically | Met — `tasks.md`, one deliverable with ordered, independently verifiable tasks |
| Current-state documentation written | Met — `design.md` §1, seeded into the ticket by the change link |
| Proposal approved by a human | Pending review |

## Non-goals

- Changing unicron's declared Rust stack, workspace membership, Docker image,
  Compose services, or CI (there is no `.github/workflows/` today).
- Adopting Maven, Gradle, JUnit, or any JVM dependency manager in this ticket.
- Publishing or signing the jar, or building for any target other than the
  verification host.
- Fixing the stale root `AGENTS.md` (it still describes a single `src/main.rs`);
  that drift is noted in `design.md` as a follow-up, not done here.

## Risks

- **JDK absence.** No JDK is installed on the planning host; verification
  cannot produce honest test results without one. Mitigation: task 1.1
  provisions a JDK and records the version; if it cannot be provisioned, the
  ticket escalates rather than recording unverified results.
- **Ambiguity of "application".** Mitigated by the scope-interpretation
  section; the reviewer should reject the interpretation at approval if it is
  wrong, before any code is written.
- **Example mistaken for cargo examples.** A subdirectory without `main.rs` is
  not a cargo target; task 4.2 verifies the target list is unchanged.
