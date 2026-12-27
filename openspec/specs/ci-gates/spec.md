# ci-gates Specification

## Purpose
Repository CI continuously verifies Rust quality, workspace and hydrate
compilation, tests, OpenSpec artifacts, dashboard browser behavior, and
container image provenance so defects and deployment drift are caught before
merge.

## Requirements

### Requirement: CI validates Rust formatting and linting

The repository CI workflow SHALL run Rust formatting and lint checks for pull
requests and pushes to `main`, failing the run on formatting drift or
clippy warnings. The lint lane SHALL cover the workspace server targets and
the hydrate (WASM islands) target for the server crate.

#### Scenario: Formatting drift fails CI
- **WHEN** a pull request contains unformatted Rust code
- **THEN** the CI formatting check fails

#### Scenario: Clippy warning fails CI
- **WHEN** a pull request introduces a clippy warning in a workspace target or the hydrate target
- **THEN** the CI lint check fails with warnings denied

### Requirement: CI compiles and tests the Rust workspace

The repository CI workflow SHALL compile the workspace, compile the server's
hydrate feature for the wasm target, and run the Rust workspace test suite on
pull requests and pushes to `main`, failing the run on compilation or test
failure.

#### Scenario: Workspace tests run in CI
- **WHEN** a pull request is opened
- **THEN** the workflow runs `cargo test --workspace` and fails if any test fails

#### Scenario: Hydrate compilation is checked
- **WHEN** a pull request changes server UI or wire types shared with WASM
- **THEN** the workflow compiles the server hydrate feature for the wasm target and fails on compilation errors

### Requirement: CI validates OpenSpec specifications

The repository CI workflow SHALL validate the OpenSpec specifications and
active change artifacts on pull requests and pushes to `main`, failing the run
when validation fails.

#### Scenario: Invalid spec fails CI
- **WHEN** a pull request contains an invalid OpenSpec specification or change artifact
- **THEN** the OpenSpec validation step fails

#### Scenario: Valid specs and changes pass
- **WHEN** all specs and active changes validate strictly
- **THEN** the OpenSpec validation step passes

### Requirement: CI runs dashboard browser tests

The repository CI workflow SHALL install the browser test runtime and run the
Playwright dashboard test suite against the dev harness on pull requests and
pushes to `main`, failing the run on browser test failures.

#### Scenario: Browser regression fails CI
- **WHEN** a pull request breaks a dashboard browser behavior covered by Playwright
- **THEN** the CI browser test step fails

#### Scenario: Browser suite passes
- **WHEN** the dashboard browser suite passes in CI
- **THEN** the browser test step succeeds

### Requirement: CI verifies container image provenance labels

The repository CI workflow SHALL build the single runtime image target
`unicron` with explicit provenance build arguments and inspect the resulting
image to verify that the OCI revision, source, version, and created labels are
present, failing the run when any label is missing or does not match the
supplied arguments.

#### Scenario: Missing provenance label fails CI
- **WHEN** a runtime image is built without the expected OCI provenance labels or with mismatched label values
- **THEN** the image label verification step fails

#### Scenario: Provenance labels pass CI
- **WHEN** the runtime image carries all expected OCI provenance labels matching the build arguments
- **THEN** the image label verification step succeeds

### Requirement: CI runs on pull requests and main pushes

The repository CI workflow SHALL trigger on pull requests targeting `main`
and on pushes to `main`, and SHALL cancel superseded runs for the same
pull request or ref while keeping runs for different refs independent.

#### Scenario: Pull request triggers CI
- **WHEN** a pull request targeting `main` is opened or updated
- **THEN** the CI workflow runs

#### Scenario: Push to main triggers CI
- **WHEN** commits are pushed to `main`
- **THEN** the CI workflow runs

#### Scenario: Superseded run is cancelled
- **WHEN** a new commit is pushed to the same pull request while an earlier CI run is in progress
- **THEN** the superseded run is cancelled and the newer run completes

### Requirement: CI validates single-image runtime composition

The repository CI workflow SHALL verify the Compose deployment uses one shared
runtime image target and SHALL build that single `unicron` image target and
inspect it to verify that it excludes e2e/test artifacts and debug payloads.
The verification SHALL fail the run when any runtime target other than
`unicron` is required, when any Compose service references a different image,
when e2e Compose services are not gated behind the opt-in `e2e` profile, or
when the built image contains forbidden payloads (the e2e stub binary, demo
fixture, dependency test directories or test files, source maps/type
declarations, unstripped oversized debug payloads, unpruned Lean libraries or
`.ilean` files (minimal closure `.ir` files are allowed), LLVM JIT, or
duplicate Node/CodeGraph payloads).

#### Scenario: Compose uses one image target and no init/stub service
- **WHEN** CI renders the default and e2e Compose configuration
- **THEN** it fails unless the default configuration excludes the e2e services, every service builds or references the same `unicron` image, the e2e services are behind the `e2e` profile, no `projects-init` service exists, no external `postgres`/`nats` images are referenced, the `postgres` and `nats` services use the shared in-image entrypoints with `UNICRON_UID`/`UNICRON_GID` configured, and the required OpenCode named volumes remain configured

#### Scenario: Runtime image contains no e2e or debug payload
- **WHEN** CI builds the `unicron` image and inspects it
- **THEN** the check fails if it finds `/usr/local/bin/stub_opencode`, `/app/factory`, dependency test directories or test files under `node_modules`, CodeGraph's duplicate `tree-sitter-wasms` tree, `/usr/share/nodejs`, full Lean/Std libraries, Lean `.ilean` files, oversized unpruned Lean module/IR sets, LLVM JIT, or debug/type artifacts

#### Scenario: Runtime image contains folded services
- **WHEN** CI builds the `unicron` image
- **THEN** it verifies the PostgreSQL initdb/postgres/psql binaries, the NATS server binary, the pruned Lean binary, and the `runtime-entrypoint`, `postgres-entrypoint`, and `nats-entrypoint` entrypoints are present and executable in the same image
