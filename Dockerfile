# Build stage: compile the workspace (the dashboard binary and the stub
# OpenCode example) and the WASM islands bundle the SSR server serves from
# dist/pkg/.
FROM rust:1.97 AS builder
WORKDIR /build
# Manifests and sources; layer-cached on manifest change only for now.
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
COPY src ./src
# Compile-time-checked queries resolve from the committed .sqlx/ cache
# (crates/core/.sqlx, inside the copied crates/ tree). Registry and target
# directories are BuildKit cache mounts: source-only edits (the stub example,
# the server) rebuild incrementally instead of from scratch. Cache-mounted
# content is not part of the stage's filesystem, so the binaries are copied
# out to /out within the same RUN for the runtime stage's COPY.
ENV SQLX_OFFLINE=true
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/build/target \
    cargo build --release -p unicron \
    && cargo build --release -p unicron --bin intent-proof-verifier \
    && cargo build --release -p unicron-server --example stub_opencode \
    && mkdir -p /out \
    && cp target/release/unicron target/release/intent-proof-verifier \
        target/release/examples/stub_opencode /out/

# WASM islands (trunk): the board's hydrate bundle into dist/pkg/.
RUN rustup target add wasm32-unknown-unknown
ADD https://github.com/trunk-rs/trunk/releases/download/v0.22.2/trunk-x86_64-unknown-linux-gnu.tar.gz /tmp/trunk.tar.gz
RUN tar -xzf /tmp/trunk.tar.gz -C /usr/local/bin && chmod +x /usr/local/bin/trunk
COPY Trunk.toml index.html ./
RUN --mount=type=cache,target=/build/target \
    trunk build --release

# Runtime stage: minimal image with the binaries, the board assets, a baked
# configuration, and the demo OpenSpec change the full-flow E2E runs on.
# trixie matches the builder's glibc (rust:1.97 is trixie-based; bookworm's
# 2.36 predates the 2.39+ symbols the release binaries need).
FROM debian:trixie-slim
# Git and SSH are used to read configured remote bestpractices sidecars.
# Node/npm carry the two project-bootstrap CLIs: OpenSpec (`openspec init`)
# and CodeGraph (`codegraph install`/`codegraph init`), both pinned. Lean
# 4.37.0 machine-checks intent proofs in the dedicated verifier container;
# the worker resolves UNICRON_LEAN_BIN or `lean` on PATH. OpenJDK 21 and
# Maven 3.9 let Java factory projects build and test inside the app container
# (verified at image build time).
RUN apt-get update \
    && apt-get install -y --no-install-recommends \
        ca-certificates curl git nodejs npm openssh-client \
        openjdk-21-jdk-headless maven util-linux zstd \
    && java -version \
    && javac -version \
    && mvn -version \
    && npm install -g @fission-ai/openspec@1.13.2 @colbymchenry/codegraph@1.6.0 \
    && openspec --version \
    && codegraph --version \
    && curl -sSfL https://github.com/leanprover/lean4/releases/download/v4.37.0/lean-4.37.0-linux.tar.zst -o /tmp/lean.tar.zst \
    && echo "7b808df6098591a7f3ce1d473e7a6d55043683fc9fb35242db744ce871f25a43  /tmp/lean.tar.zst" | sha256sum -c - \
    && mkdir -p /opt/lean \
    && tar --zstd -xf /tmp/lean.tar.zst -C /opt/lean --strip-components=1 \
    && /opt/lean/bin/lean --version \
    && rm /tmp/lean.tar.zst \
    && npm cache clean --force \
    && rm -rf /root/.npm /var/lib/apt/lists/*
ENV PATH="/opt/lean/bin:${PATH}"
COPY --from=builder /out/unicron /usr/local/bin/unicron
COPY --from=builder /out/intent-proof-verifier /usr/local/bin/intent-proof-verifier
COPY --from=builder /out/stub_opencode /usr/local/bin/stub_opencode
# The OpenCode v2 CLI (most recent release at build time — the /latest URL):
# `unicron serve` spawns `opencode serve` itself when nothing answers at the
# configured endpoint, so the image carries the binary it would invoke.
# x86_64 — the same platform assumption the trunk download above bakes in.
ADD https://opencode.ai/update/api/latest/cli/opencode/opencode-linux-x64.tar.gz /tmp/opencode.tar.gz
RUN tar -xzf /tmp/opencode.tar.gz -C /usr/local/bin \
    && chmod +x /usr/local/bin/opencode \
    && rm /tmp/opencode.tar.gz
WORKDIR /app
COPY --from=builder /build/dist /app/dist
COPY e2e/fixtures/compose/demo-change /app/factory/openspec/changes/demo-change
# The baked configuration: the shipped default model (a free-tier catalog
# model, so agent sessions run without credentials — the compose `app`
# service overrides it via UNICRON_DEFAULT_MODEL), and the orchestration
# threshold tuned to the stub's step policy — the engine escalates when
# consecutive failures EXCEED the threshold, so a threshold of 2 escalates
# exactly on the 3rd failed implementer step. No project binding is baked:
# the compose `app` service configures the projects root
# (UNICRON_PROJECTS_ROOT) and the e2e app pins its factory via
# UNICRON_PROJECT_PATH; a container with neither refuses to start with a
# message naming both.
RUN printf '[defaults]\nmodel = "opencode/deepseek-v4.1-flash-free"\n\n[sidecar]\nsource = "https://github.com/handbrianc/bestpractices"\n\n[orchestration]\nfailure_threshold = 2\n' > /app/unicron.toml
EXPOSE 8080
CMD ["unicron", "serve"]
