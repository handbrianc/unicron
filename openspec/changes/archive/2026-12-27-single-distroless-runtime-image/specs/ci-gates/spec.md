# ci-gates Delta

## ADDED Requirements

### Requirement: CI validates single-image runtime composition

The repository CI workflow SHALL verify the Compose deployment uses one shared
runtime image target and SHALL build that single `unicron` image target and
inspect it to verify that it excludes e2e/test artifacts and debug payloads.
The verification SHALL fail the run when any runtime target other than
`unicron` is required, when any Compose service references a different image,
or when the built image contains forbidden payloads (the e2e stub binary, demo
fixture, source maps/type declarations, unstripped oversized debug payloads,
unpruned Lean libraries or `.ilean` files (minimal closure `.ir` files are
allowed), LLVM JIT, or duplicate Node/CodeGraph payloads).

#### Scenario: Compose uses one image target and no init/stub service
- **WHEN** CI renders the default and e2e Compose configuration
- **THEN** it fails unless every service builds or references the same `unicron` image, no `projects-init` service exists, no external `postgres`/`nats` images are referenced, and the required OpenCode named volumes remain configured

#### Scenario: Runtime image contains no e2e or debug payload
- **WHEN** CI builds the `unicron` image and inspects it
- **THEN** the check fails if it finds `/usr/local/bin/stub_opencode`, `/app/factory`, CodeGraph's duplicate `tree-sitter-wasms` tree, `/usr/share/nodejs`, full Lean/Std libraries, Lean `.ilean` files, oversized unpruned Lean module/IR sets, LLVM JIT, or debug/type artifacts

#### Scenario: Runtime image contains folded services
- **WHEN** CI builds the `unicron` image
- **THEN** it verifies the PostgreSQL initdb/postgres/psql binaries, the NATS server binary, and the pruned Lean binary are present in the same image

## MODIFIED Requirements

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
