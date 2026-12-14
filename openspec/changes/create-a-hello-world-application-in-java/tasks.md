# Tasks: create-a-hello-world-application-in-java

One deliverable: a runnable, tested Java Hello World console application at
`examples/java-hello-world/`, outside the cargo workspace. Each task is small
enough to review on its own and names its verification. Do not start task 2
until 1.1 and 1.2 pass; do not mark the change implemented until task 4 and
the verifier's task 5 are complete.

## 1. Prerequisite and skeleton

- [ ] 1.1 **JDK available (environment, not committed).** Confirm
  `javac -version` reports 17 or newer. If absent, install a headless JDK with
  the host package manager (JDK 21 LTS preferred) and record the exact
  `javac -version` string in the verifier's results summaries and the PR
  description. Do not add a JDK path, installer, or package-manager call to
  the repository.
  **Verify:** `javac -version` and `java -version` both succeed; the strings
  are recorded as described.

- [ ] 1.2 **Create the example skeleton.** Add
  `examples/java-hello-world/` with `src/main/java/com/unicron/hello/`,
  `src/test/java/com/unicron/hello/`, and a local `.gitignore` containing
  only `build/`. Add no build files yet.
  **Verify:** the four paths exist; `git status --short` shows only the new
  example tree; `cargo metadata --no-deps --format-version 1` lists the same
  targets as before (no Java target appears).

## 2. Application

- [ ] 2.1 **Implement `Greeter`.** `com.unicron.hello.Greeter` exposes one
  pure function returning the exact greeting `Hello, World!` (one public
  constant for the text, no I/O, no locale, no configuration).
  **Verify:** `javac --release 17` compiles the class; a scratch `jshell` or
  one-line runner prints the exact string (scratch work is deleted, not
  committed).

- [ ] 2.2 **Implement `App`.** `com.unicron.hello.App.main` prints
  `Greeter.greet()` with `println` (greeting plus the platform line
  separator), writes nothing to stderr, and returns normally.
  **Verify:** compiling and running the two classes directly prints exactly
  one line, `Hello, World!`, and exits 0.

## 3. Tests and build driver

- [ ] 3.1 **Write `build.sh` build/clean.** POSIX shell, executable, with
  `build` and `clean`: `javac --release 17 -d build/classes` over the main
  sources, then `jar --create --file build/java-hello-world.jar
  --main-class com.unicron.hello.App -C build/classes .`; `clean` removes
  `build/`. Fail fast (`set -eu`) and exit non-zero on any compiler error.
  **Verify:** `./build.sh build` produces `build/java-hello-world.jar`;
  `java -jar build/java-hello-world.jar` prints the greeting; `./build.sh
  clean` removes `build/` entirely.

- [ ] 3.2 **Write the unit test.** `GreeterTest` (plain class with `main`,
  no framework) asserts: the greeting equals `Hello, World!` exactly; it is
  non-empty; repeated calls return identical strings. On success print one
  pass line and exit 0; on failure print the expected/actual and exit 1.
  **Verify:** `javac` compiles it; running it against 2.1 passes. Temporarily
  change the constant to `Hello, world!` and confirm it fails; revert.

- [ ] 3.3 **Write the integration test.** `AppIntegrationTest` (plain class
  with `main`) spawns `java -jar build/java-hello-world.jar` with
  `ProcessBuilder`, captures stdout and stderr separately, and asserts: exit
  code 0, stdout equals `Hello, World!` + `System.lineSeparator()` (exactly
  one line), stderr is empty. Print a pass line and exit 0, or the captured
  streams and a failure line, then exit 1.
  **Verify:** after `./build.sh build`, running the test class passes.
  Temporarily make `App` print a second line and confirm it fails; revert.

- [ ] 3.4 **Wire `test` and `run` into `build.sh`.** `test` compiles main and
  test sources under `--release 17` (`build/classes`, `build/test-classes`),
  builds the jar (3.1), runs `GreeterTest` then `AppIntegrationTest`, and
  exits non-zero if either fails; `run` builds if needed and executes the jar.
  Any build progress the script prints goes to stderr, so `run`'s stdout
  carries only the application's output.
  **Verify:** `./build.sh test` exits 0 with both pass lines; `./build.sh
  run` prints exactly one line to stdout and exits 0 (build chatter, if any,
  is on stderr); deliberately fail each suite once (injected defect, then
  revert) and confirm `./build.sh test` exits non-zero for each.

## 4. Documentation and boundary checks

- [ ] 4.1 **Write the example README.** `README.md` states: purpose (a
  minimal Java console example, not part of the Rust workspace); prerequisite
  (JDK 17+, 21 LTS preferred); the four commands (`build`, `test`, `run`,
  `clean`); expected output (`Hello, World!`, one line); layout; the
  no-Maven/no-network decision and why; how the example is verified. Keep it
  to the example directory; do not edit the root `README.md` or `AGENTS.md`.
  **Verify:** on a clean checkout with only a JDK, copy the README's commands
  verbatim and confirm each behaves as documented.

- [ ] 4.2 **Confirm the Rust boundary.** No changes outside
  `examples/java-hello-world/` (plus this change directory): check manifests,
  crates, `Dockerfile`, `docker-compose.yml`, `e2e/`, and `.github/` are
  untouched; confirm the cargo target list is unchanged; run the Rust gates.
  **Verify:** `git diff --stat` shows only the example and the change
  directory; `cargo metadata --no-deps --format-version 1` target names match
  the pre-change list; `cargo fmt --check && cargo clippy --workspace
  --all-targets && cargo test --workspace` is green (integration tests skip
  without Postgres/NATS, as today).

## 5. Verification (verifier step)

- [ ] 5.1 **Prove the suites and record the evidence.** Run from
  `examples/java-hello-world/`: `./build.sh test` and `./build.sh run`,
  capture the observed output and exit codes, and confirm task 3.4's
  defect-injection behaviour (a failing suite exits non-zero) was demonstrated.
  Write `test-results.json` into this change directory in the ticket's
  `TestResults` shape with `unit` and `integration` entries (`e2e` omitted:
  the ticket is not dashboard-facing); `passed` reflects the observed run,
  and each suite's summary names the command, the result, and the exact
  `javac -version` observed.
  **Verify:** `test-results.json` parses and its `unit` and `integration`
  entries are `passed: true` only when the corresponding runs actually passed;
  the Definition of Done gate reads it.

- [ ] 5.2 **Run the repository gates.** `cargo fmt --check`, `cargo clippy
  --workspace --all-targets`, `cargo test --workspace`; `openspec validate
  --all` when the CLI is available in this environment (it is absent on the
  2026-12-14 planning host; if still absent, record that explicitly rather
  than claiming a pass). On archive, `openspec validate --archived`.
  **Verify:** every available gate is green or its unavailability is recorded
  with the reason; `skip_specs: true` in `.openspec.yaml` is correct (no spec
  deltas in this change).

## 6. Lifecycle

- [ ] 6.1 **Land through the change lifecycle.** The work is committed on the
  branch/worktree created for this change (never directly on `main`), the
  OpenSpec change is archived with its `skip_specs: true` metadata, and the
  change reaches `main` only through a reviewed pull request whose description
  links this change id.
  **Verify:** the PR is open against `main`, its checklist is complete, and
  the archive directory contains this change with `proposal.md`, `design.md`,
  `tasks.md`, and `.openspec.yaml`.
