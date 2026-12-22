# Spec Delta

## ADDED Requirements

### Requirement: Compose persists OpenCode state in named volumes

The Compose deployment SHALL persist the app service's OpenCode state in
named Docker volumes so sessions, messages, and the OpenCode database survive
app container recreation, and SHALL expose the volumes at the non-root
OpenCode data and cache directories (`/home/unicron/.local/share/opencode` and
`/home/unicron/.cache/opencode`). The OpenCode global configuration file
mount SHALL remain independent of these volumes (the volumes SHALL NOT shadow
`/home/unicron/.config/opencode`). The e2e Compose services SHALL use separate
isolated state (their own named volumes or ephemeral storage) so e2e runs
never share or corrupt production OpenCode state. `README.md` SHALL document
the durable volumes and how to preserve or reset them.

#### Scenario: OpenCode data is stored on a named volume
- **WHEN** the Compose app service starts
- **THEN** a named volume is mounted at `/home/unicron/.local/share/opencode` and a cache volume at `/home/unicron/.cache/opencode`

#### Scenario: OpenCode data survives app container recreation
- **WHEN** the app container is recreated without deleting volumes
- **THEN** the OpenCode data volume contents remain available

#### Scenario: Provider config mount is not shadowed
- **WHEN** a provider config is bind-mounted at `/home/unicron/.config/opencode/opencode.json`
- **THEN** the OpenCode data and cache volumes do not cover or hide that config path

#### Scenario: E2E state is isolated
- **WHEN** the e2e Compose profile runs
- **THEN** its OpenCode services use isolated e2e state rather than the production OpenCode data volume

### Requirement: Runtime images carry OCI provenance metadata

The Dockerfile SHALL accept build arguments for source revision, source
location, version, and creation timestamp and SHALL emit standard OCI image
labels (`org.opencontainers.image.revision`, `org.opencontainers.image.source`,
`org.opencontainers.image.version`, `org.opencontainers.image.created`) on
the runtime targets (including `app`, `e2e`, and `unicron`). When an argument
is unset the image SHALL carry a deterministic non-empty default (`unknown`
or the crate version) rather than omitting the label. The image labels SHALL
be observable with `docker image inspect` and SHALL identify the built
revision and source when provided.

#### Scenario: Provenance args become image labels
- **WHEN** the image is built with explicit revision, source, version, and created build arguments
- **THEN** `docker image inspect` shows those values in the corresponding `org.opencontainers.image.*` labels

#### Scenario: Unset provenance args yield non-empty defaults
- **WHEN** the image is built without provenance build arguments
- **THEN** the OCI labels are still present with non-empty default values

#### Scenario: Runtime targets carry labels
- **WHEN** the `app`, `e2e`, and `unicron` targets are built
- **THEN** each carries the OCI provenance labels

### Requirement: Deployment documentation matches image contents

`README.md` SHALL accurately describe what the Compose app image contains and
does not contain: it SHALL NOT claim that application-project SDKs or build
toolchains (such as OpenJDK or Maven) are installed in the image, and SHALL
document the pinned bootstrap CLIs, the OpenCode CLI, the non-root runtime
user, the persistent OpenCode volumes, and how to pass build provenance
arguments when building images.

#### Scenario: README does not claim shipped application SDKs
- **WHEN** a reader checks the README's description of the Compose image
- **THEN** it states that application-project SDKs and build toolchains are not baked into the image and does not claim OpenJDK or Maven are installed

#### Scenario: README documents volumes and build provenance
- **WHEN** a reader seeks deployment guidance in the README
- **THEN** it documents the OpenCode named volumes, the UID/GID runtime identity, and the build provenance build arguments
