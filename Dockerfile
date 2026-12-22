# syntax=docker/dockerfile:1

# OCI provenance build arguments. Declared globally (before the first FROM)
# and re-declared inside each runtime stage so the OCI labels below resolve to
# deterministic non-empty defaults when the builder passes no --build-arg.
ARG BUILD_REVISION=unknown
ARG BUILD_SOURCE=unknown
ARG BUILD_VERSION=0.1.0
ARG BUILD_CREATED=unknown

# ---------------------------------------------------------------------------
# 1. Static Rust binaries (musl): the build host is Debian, the binaries are
#    fully static so every runtime image below can be `FROM scratch` with no
#    shared libc, dynamic loader, or package manager.
# ---------------------------------------------------------------------------
FROM rust:1.97 AS cargo-builder
RUN apt-get update \
    && apt-get install -y --no-install-recommends musl-tools \
    && rm -rf /var/lib/apt/lists/*
RUN rustup target add x86_64-unknown-linux-musl
WORKDIR /build
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
COPY src ./src
ENV SQLX_OFFLINE=true
# Compile-time-checked queries resolve from the committed .sqlx/ cache
# (crates/core/.sqlx, inside the copied crates/ tree). Registry and target
# directories are BuildKit cache mounts: source-only edits rebuild
# incrementally, and cache-mounted content is copied out to /out within the
# same RUN so later stages can COPY it.
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/build/target \
    cargo build --release --locked --target x86_64-unknown-linux-musl \
        -p unicron --bin unicron --bin intent-proof-verifier \
    && cargo build --release --locked --target x86_64-unknown-linux-musl \
        -p unicron-server --example stub_opencode \
    && mkdir -p /out/bin /out/empty-tmp \
    && install -m 0755 target/x86_64-unknown-linux-musl/release/unicron /out/bin/ \
    && install -m 0755 target/x86_64-unknown-linux-musl/release/intent-proof-verifier /out/bin/ \
    && install -m 0755 target/x86_64-unknown-linux-musl/release/examples/stub_opencode /out/bin/ \
    && strip /out/bin/unicron /out/bin/intent-proof-verifier /out/bin/stub_opencode \
    && chmod 1777 /out/empty-tmp \
    && printf '[defaults]\nmodel = "opencode/deepseek-v4.1-flash-free"\n\n[sidecar]\nsource = "https://github.com/handbrianc/bestpractices"\n\n[orchestration]\nfailure_threshold = 2\n' > /out/unicron.toml

# ---------------------------------------------------------------------------
# 2. WASM islands (trunk): the board's hydrate bundle into dist/pkg/.
# ---------------------------------------------------------------------------
FROM rust:1.97 AS assets-builder
# Trunk release pinned by version and SHA-256 for the x86_64-unknown-linux-gnu
# asset; the download is rejected if its digest does not match.
ARG TRUNK_VERSION=0.22.2
ARG TRUNK_SHA256=26fca8a9952e46cd7d8b8b9a2e2c1786c090fc14b8e10b6678ab4d0f9f1a385f
RUN rustup target add wasm32-unknown-unknown
ADD https://github.com/trunk-rs/trunk/releases/download/v${TRUNK_VERSION}/trunk-x86_64-unknown-linux-gnu.tar.gz /tmp/trunk.tar.gz
RUN echo "${TRUNK_SHA256}  /tmp/trunk.tar.gz" | sha256sum -c - \
    && tar -xzf /tmp/trunk.tar.gz -C /usr/local/bin \
    && chmod +x /usr/local/bin/trunk \
    && rm /tmp/trunk.tar.gz
WORKDIR /build
COPY Cargo.toml Cargo.lock Trunk.toml index.html ./
COPY crates ./crates
COPY src ./src
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,id=target-wasm,target=/build/target \
    trunk build --release

# ---------------------------------------------------------------------------
# 3. Minimal git + CA certificates rootfs for the slim Unicron runtime.
#    Git is Unicron's own runtime dependency: the sidecar loader clones the
#    configured bestpractices repository and project bootstrap runs `git init`.
#    Everything is copied with its shared libraries so the final image needs
#    no distro base.
# ---------------------------------------------------------------------------
FROM alpine:3.22 AS git-tools
RUN apk add --no-cache ca-certificates git openssh-client
RUN set -eux; \
    root=/out/rootfs; \
    install -d -m 0755 "$root" "$root/etc" "$root/etc/ssl/certs" "$root/etc/ssh" \
        "$root/usr" "$root/usr/bin" "$root/usr/libexec" "$root/usr/share" \
        "$root/bin" "$root/root" "$root/home"; \
    install -d -m 0700 "$root/root"; \
    install -d -m 0777 "$root/home/unicron" "$root/home/unicron/.config" \
        "$root/home/unicron/.config/opencode" \
        "$root/home/unicron/.local" "$root/home/unicron/.local/share" \
        "$root/home/unicron/.local/share/opencode" \
        "$root/home/unicron/.cache" "$root/home/unicron/.cache/opencode"; \
    cp -aL /etc/ssl/certs/ca-certificates.crt "$root/etc/ssl/certs/"; \
    ln -s certs/ca-certificates.crt "$root/etc/ssl/cert.pem"; \
    cp -a /etc/passwd "$root/etc/passwd.base"; \
    cp -a /etc/group "$root/etc/group.base"; \
    cp /etc/passwd "$root/home/unicron/.runtime-passwd"; \
    cp /etc/group "$root/home/unicron/.runtime-group"; \
    printf 'unicron:x:1000:1000:unicron:/home/unicron:/bin/sh\n' >> "$root/home/unicron/.runtime-passwd"; \
    printf 'unicron:x:1000:\n' >> "$root/home/unicron/.runtime-group"; \
    ln -s /home/unicron/.runtime-passwd "$root/etc/passwd"; \
    ln -s /home/unicron/.runtime-group "$root/etc/group"; \
    cp -a /etc/ssh/ssh_config "$root/etc/ssh/"; \
    install -D -m 0755 /usr/bin/git "$root/usr/bin/git"; \
    install -D -m 0755 /usr/bin/ssh "$root/usr/bin/ssh"; \
    cp -a /usr/libexec/git-core "$root/usr/libexec/"; \
    cp -a /usr/share/git-core "$root/usr/share/"; \
    install -D -m 0755 /bin/busybox "$root/bin/busybox"; \
    ln -s busybox "$root/bin/sh"; \
    ln -s busybox "$root/bin/env"; \
    ln -s ../../bin/busybox "$root/usr/bin/env"; \
    ln -s ../../bin/busybox "$root/usr/bin/test"; \
    for applet in awk basename cat chmod chown cp cut date dirname echo find grep head id ln ls mkdir mv pwd readlink realpath rm rmdir sed sleep sort stat tail touch tr true false uniq wc wget which xargs; do \
        ln -s ../../bin/busybox "$root/usr/bin/$applet"; \
    done; \
    copy_elf_deps() { \
        for f in "$@"; do \
            ldd "$f" 2>/dev/null \
                | awk '{for (i = 1; i <= NF; i++) if ($i ~ /^\//) print $i}' \
                | sort -u \
                | while read -r lib; do \
                    install -D -m 0755 "$(readlink -f "$lib")" "$root$lib"; \
                done; \
        done; \
    }; \
    copy_elf_deps /usr/bin/git /usr/bin/ssh /usr/libexec/git-core/* /bin/busybox

# ---------------------------------------------------------------------------
# 4. Full app runtime rootfs: Node/npm, pinned OpenSpec + CodeGraph CLIs, git,
#    SSH, and the OpenCode v2 CLI. Kept in its own stage so only the `app`
#    and `e2e` targets carry these tools; the default `unicron` target stays
#    minimal.
# ---------------------------------------------------------------------------
FROM debian:trixie-slim AS app-toolchain
RUN apt-get update \
    && apt-get install -y --no-install-recommends \
        ca-certificates curl diffutils git nodejs npm openssh-client util-linux \
    && npm install -g @fission-ai/openspec@1.13.2 @colbymchenry/codegraph@1.6.0 \
    && openspec --version \
    && codegraph --version \
    && npm cache clean --force \
    && rm -rf /root/.npm /var/lib/apt/lists/*
# The OpenCode v2 CLI (most recent release at build time — the /latest URL):
# `unicron serve` spawns `opencode serve` itself when nothing answers at the
# configured endpoint, so the image carries the binary it would invoke.
# x86_64 — the same platform assumption the trunk download above bakes in.
# This URL is intentionally unpinned; promote it to a build ARG next to
# TRUNK_VERSION if exact OpenCode provenance is required later.
ADD https://opencode.ai/update/api/latest/cli/opencode/opencode-linux-x64.tar.gz /tmp/opencode.tar.gz
RUN tar -xzf /tmp/opencode.tar.gz -C /usr/local/bin \
    && chmod +x /usr/local/bin/opencode \
    && rm /tmp/opencode.tar.gz
# Assemble a self-contained rootfs for the scratch runtime: binaries, Node's
# shared libraries, npm's module tree, git's helpers, CA certificates, and
# the few base-system files glibc/NSS and git expect. OpenCode also downloads
# its opencode-pty helper at runtime; that binary declares glibc's compatibility
# shims librt.so.1 and libutil.so.1 as NEEDED, which no ldd pass over the baked
# toolchain pulls in, so they are copied explicitly (otherwise the helper cannot
# start and terminal creation fails with a missing service.json).
RUN set -eux; \
    root=/out/rootfs; \
    install -d -m 0755 "$root" "$root/etc" "$root/etc/ssl/certs" "$root/etc/ssh" \
        "$root/usr" "$root/usr/bin" "$root/usr/local/bin" "$root/usr/lib" \
        "$root/usr/local/lib" "$root/usr/libexec" "$root/usr/share" \
        "$root/lib" "$root/lib64" "$root/bin" "$root/root" "$root/home"; \
    install -d -m 0700 "$root/root"; \
    install -d -m 0777 "$root/home/unicron" "$root/home/unicron/.config" \
        "$root/home/unicron/.config/opencode" \
        "$root/home/unicron/.local" "$root/home/unicron/.local/share" \
        "$root/home/unicron/.local/share/opencode" \
        "$root/home/unicron/.cache" "$root/home/unicron/.cache/opencode"; \
    cp -aL /etc/ssl/certs/ca-certificates.crt "$root/etc/ssl/certs/"; \
    ln -s certs/ca-certificates.crt "$root/etc/ssl/cert.pem"; \
    cp -a /etc/nsswitch.conf /etc/protocols /etc/services \
        "$root/etc/"; \
    cp -a /etc/passwd "$root/etc/passwd.base"; \
    cp -a /etc/group "$root/etc/group.base"; \
    cp /etc/passwd "$root/home/unicron/.runtime-passwd"; \
    cp /etc/group "$root/home/unicron/.runtime-group"; \
    printf 'unicron:x:1000:1000:unicron:/home/unicron:/bin/sh\n' >> "$root/home/unicron/.runtime-passwd"; \
    printf 'unicron:x:1000:\n' >> "$root/home/unicron/.runtime-group"; \
    ln -s /home/unicron/.runtime-passwd "$root/etc/passwd"; \
    ln -s /home/unicron/.runtime-group "$root/etc/group"; \
    cp -a /etc/ssh/ssh_config "$root/etc/ssh/"; \
    cp -a /usr/local/lib/node_modules "$root/usr/local/lib/"; \
    cp -a /usr/local/bin/openspec /usr/local/bin/codegraph /usr/local/bin/opencode \
        "$root/usr/local/bin/"; \
    cp -a /usr/lib/git-core "$root/usr/lib/"; \
    cp -a /usr/share/git-core "$root/usr/share/"; \
    cp -a /usr/share/nodejs "$root/usr/share/"; \
    cp -a /usr/bin/nodejs /usr/bin/npm "$root/usr/bin/"; \
    install -D -m 0755 /usr/bin/git "$root/usr/bin/git"; \
    install -D -m 0755 /usr/bin/node "$root/usr/bin/node"; \
    install -D -m 0755 /usr/bin/ssh "$root/usr/bin/ssh"; \
    install -D -m 0755 /usr/bin/env "$root/usr/bin/env"; \
    install -D -m 0755 /bin/bash "$root/bin/bash"; \
    install -D -m 0755 /bin/dash "$root/bin/dash"; \
    ln -s dash "$root/bin/sh"; \
    for tool in awk base64 basename cat chmod chown cmp cp cut date dirname echo false find grep head id install ln ls mkdir mktemp mv od pwd readlink realpath rm rmdir sed sha256sum sleep sort stat tail test touch tr true uname uniq wc xargs; do \
        if [ -x "/usr/bin/$tool" ]; then install -D -m 0755 "/usr/bin/$tool" "$root/usr/bin/$tool"; fi; \
    done; \
    copy_elf_deps() { \
        for f in "$@"; do \
            ldd "$f" 2>/dev/null \
                | awk '{for (i = 1; i <= NF; i++) if ($i ~ /^\//) print $i}' \
                | sort -u \
                | while read -r lib; do \
                    install -D -m 0755 "$(readlink -f "$lib")" "$root$lib"; \
                done; \
        done; \
    }; \
    copy_elf_deps /usr/bin/git /usr/bin/node /usr/bin/env /bin/bash /bin/dash \
        /usr/bin/ssh /usr/local/bin/opencode /usr/lib/git-core/* \
        /usr/bin/awk /usr/bin/base64 /usr/bin/basename /usr/bin/cat /usr/bin/chmod \
        /usr/bin/chown /usr/bin/cmp /usr/bin/cp /usr/bin/cut /usr/bin/date \
        /usr/bin/dirname /usr/bin/echo /usr/bin/false /usr/bin/find /usr/bin/grep \
        /usr/bin/head /usr/bin/id /usr/bin/install /usr/bin/ln /usr/bin/ls \
        /usr/bin/mkdir /usr/bin/mktemp /usr/bin/mv /usr/bin/od /usr/bin/pwd \
        /usr/bin/readlink /usr/bin/realpath /usr/bin/rm /usr/bin/rmdir /usr/bin/sed \
        /usr/bin/sha256sum /usr/bin/sleep /usr/bin/sort /usr/bin/stat /usr/bin/tail \
        /usr/bin/test /usr/bin/touch /usr/bin/tr /usr/bin/true /usr/bin/uname \
        /usr/bin/uniq /usr/bin/wc /usr/bin/xargs; \
    find /usr/local/lib/node_modules -name '*.node' -print0 \
        | xargs -0 -r ldd 2>/dev/null \
        | awk '{for (i = 1; i <= NF; i++) if ($i ~ /^\//) print $i}' \
        | sort -u \
        | while read -r lib; do \
            install -D -m 0755 "$(readlink -f "$lib")" "$root$lib"; \
        done; \
    cp -a /lib/x86_64-linux-gnu/libnss_*.so.2 "$root/lib/x86_64-linux-gnu/" 2>/dev/null || true; \
    install -D -m 0755 "$(readlink -f /usr/lib/x86_64-linux-gnu/librt.so.1)" \
        "$root/lib/x86_64-linux-gnu/librt.so.1"; \
    install -D -m 0755 "$(readlink -f /usr/lib/x86_64-linux-gnu/libutil.so.1)" \
        "$root/lib/x86_64-linux-gnu/libutil.so.1"

# ---------------------------------------------------------------------------
# 5. Pruned Lean toolchain for the isolated verifier. Lean is the verifier's
#    only heavy dependency and is only needed by the `verifier`/`e2e` targets.
#    The old runtime baked all 3+ GB of Lean (Lake, static archives, all
#    compiler tooling, .ilean files). Verification imports Init, Std, and Lean
#    (the checker inspects axioms with Lean.Elab.Command), which needs each
#    module's .olean/.olean.private/.olean.server plus the compiled .ir and
#    .ir.sig files; drop Lake, static archives, extra binaries, and .ilean.
# ---------------------------------------------------------------------------
FROM debian:trixie-slim AS lean-toolchain
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates curl util-linux zstd \
    && curl -sSfL https://github.com/leanprover/lean4/releases/download/v4.37.0/lean-4.37.0-linux.tar.zst -o /tmp/lean.tar.zst \
    && echo "7b808df6098591a7f3ce1d473e7a6d55043683fc9fb35242db744ce871f25a43  /tmp/lean.tar.zst" | sha256sum -c - \
    && mkdir -p /tmp/lean-src /out/lean/bin /out/lean/lib/lean \
    && tar --zstd -xf /tmp/lean.tar.zst -C /tmp/lean-src --strip-components=1 \
    && /tmp/lean-src/bin/lean --version \
    && cp /tmp/lean-src/bin/lean /out/lean/bin/lean \
    && cp -a /tmp/lean-src/lib/libatomic.so* /tmp/lean-src/lib/libgcc_s.so* /out/lean/lib/ \
    && cp /tmp/lean-src/lib/lean/libleanshared*.so /tmp/lean-src/lib/lean/libInit_shared.so /out/lean/lib/lean/ \
    && for module in Init Std Lean; do \
        cp -a "/tmp/lean-src/lib/lean/$module" "/out/lean/lib/lean/$module"; \
        find "/out/lean/lib/lean/$module" -type f -name '*.ilean' -delete; \
        cp "/tmp/lean-src/lib/lean/$module.olean" \
           "/tmp/lean-src/lib/lean/$module.olean.private" \
           "/tmp/lean-src/lib/lean/$module.olean.server" \
           "/tmp/lean-src/lib/lean/$module.ilean" \
           /out/lean/lib/lean/; \
    done \
    && rm -rf /tmp/lean-src /tmp/lean.tar.zst /var/lib/apt/lists/*

# ---------------------------------------------------------------------------
# 6. Runtime targets (all `FROM scratch`). The default final stage is the
#    slim `unicron` image at the very bottom.
# ---------------------------------------------------------------------------

# Stub OpenCode server for the e2e profile and local demos: one static binary.
FROM scratch AS stub
ARG BUILD_REVISION
ARG BUILD_SOURCE
ARG BUILD_VERSION
ARG BUILD_CREATED
LABEL org.opencontainers.image.title="unicron-stub" \
      org.opencontainers.image.revision="${BUILD_REVISION:-unknown}" \
      org.opencontainers.image.source="${BUILD_SOURCE:-unknown}" \
      org.opencontainers.image.version="${BUILD_VERSION:-0.1.0}" \
      org.opencontainers.image.created="${BUILD_CREATED:-unknown}" \
      org.opencontainers.image.licenses="MIT"
COPY --from=cargo-builder /out/bin/stub_opencode /usr/local/bin/stub_opencode
ENV PATH=/usr/local/bin
USER 1000:1000
CMD ["stub_opencode"]

# Isolated Lean verifier: static verifier binary, pruned Lean runtime,
# setpriv (for dropping privileges before running authored Lean), and the
# handful of glibc libraries Lean and setpriv need.
FROM scratch AS verifier
ARG BUILD_REVISION
ARG BUILD_SOURCE
ARG BUILD_VERSION
ARG BUILD_CREATED
LABEL org.opencontainers.image.title="unicron-verifier" \
      org.opencontainers.image.revision="${BUILD_REVISION:-unknown}" \
      org.opencontainers.image.source="${BUILD_SOURCE:-unknown}" \
      org.opencontainers.image.version="${BUILD_VERSION:-0.1.0}" \
      org.opencontainers.image.created="${BUILD_CREATED:-unknown}" \
      org.opencontainers.image.licenses="MIT"
COPY --from=cargo-builder /out/bin/intent-proof-verifier /usr/local/bin/intent-proof-verifier
COPY --from=cargo-builder --chmod=1777 /out/empty-tmp /tmp
COPY --from=git-tools /out/rootfs/bin/busybox /bin/busybox
COPY --from=git-tools /out/rootfs/lib/ld-musl-x86_64.so.1 /lib/ld-musl-x86_64.so.1
COPY --from=git-tools /out/rootfs/usr/bin/test /usr/bin/test
COPY --from=lean-toolchain /out/lean /opt/lean
COPY --from=lean-toolchain /usr/bin/setpriv /usr/bin/setpriv
COPY --from=lean-toolchain /lib/x86_64-linux-gnu/libcap-ng.so.0 /lib/x86_64-linux-gnu/
COPY --from=lean-toolchain /lib64/ld-linux-x86-64.so.2 /lib64/
COPY --from=lean-toolchain /lib/x86_64-linux-gnu/libc.so.6 /lib/x86_64-linux-gnu/
COPY --from=lean-toolchain /lib/x86_64-linux-gnu/libpthread.so.0 /lib/x86_64-linux-gnu/
COPY --from=lean-toolchain /lib/x86_64-linux-gnu/libdl.so.2 /lib/x86_64-linux-gnu/
COPY --from=lean-toolchain /lib/x86_64-linux-gnu/libm.so.6 /lib/x86_64-linux-gnu/
COPY --from=lean-toolchain /lib/x86_64-linux-gnu/librt.so.1 /lib/x86_64-linux-gnu/
ENV PATH=/opt/lean/bin:/usr/local/bin:/usr/bin:/bin
ENV UNICRON_LEAN_BIN=/opt/lean/bin/lean
RUN ["/bin/busybox", "sh", "-ec", "lean --version; printf 'import Lean\\nexample : True := by trivial\\n' > /tmp/smoke.lean; lean /tmp/smoke.lean; /bin/busybox rm /tmp/smoke.lean"]
CMD ["intent-proof-verifier"]

# Full compose `app` runtime: the same scratch layout plus the bootstrap and
# OpenCode tooling (git, Node/npm, openspec, codegraph, opencode) gathered in
# the app-toolchain stage. Defaults to non-root UID 1000; Compose overrides it
# with the host runtime user (`UNICRON_UID`/`UNICRON_GID`).
FROM scratch AS app
ARG BUILD_REVISION
ARG BUILD_SOURCE
ARG BUILD_VERSION
ARG BUILD_CREATED
LABEL org.opencontainers.image.title="unicron-app" \
      org.opencontainers.image.revision="${BUILD_REVISION:-unknown}" \
      org.opencontainers.image.source="${BUILD_SOURCE:-unknown}" \
      org.opencontainers.image.version="${BUILD_VERSION:-0.1.0}" \
      org.opencontainers.image.created="${BUILD_CREATED:-unknown}" \
      org.opencontainers.image.licenses="MIT"
COPY --from=app-toolchain /out/rootfs/ /
COPY --chmod=0755 docker/runtime-entrypoint.sh /usr/local/bin/runtime-entrypoint
COPY --from=cargo-builder --chmod=1777 /out/empty-tmp /tmp
COPY --from=cargo-builder /out/bin/unicron /usr/local/bin/unicron
COPY --from=cargo-builder /out/unicron.toml /app/unicron.toml
COPY --from=assets-builder /build/dist /app/dist
COPY e2e/fixtures/compose/demo-change /app/factory/openspec/changes/demo-change
RUN ["/usr/bin/chmod", "1777", "/tmp"]
ENV PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin
ENV HOME=/home/unicron
WORKDIR /app
EXPOSE 8080
USER 1000:1000
ENTRYPOINT ["/usr/local/bin/runtime-entrypoint"]
CMD ["unicron", "serve"]

# Shared full-flow e2e image: app runtime + stub server + Lean verifier, all
# on one scratch filesystem so the e2e services keep sharing one image tag.
FROM scratch AS e2e
ARG BUILD_REVISION
ARG BUILD_SOURCE
ARG BUILD_VERSION
ARG BUILD_CREATED
LABEL org.opencontainers.image.title="unicron-e2e" \
      org.opencontainers.image.revision="${BUILD_REVISION:-unknown}" \
      org.opencontainers.image.source="${BUILD_SOURCE:-unknown}" \
      org.opencontainers.image.version="${BUILD_VERSION:-0.1.0}" \
      org.opencontainers.image.created="${BUILD_CREATED:-unknown}" \
      org.opencontainers.image.licenses="MIT"
COPY --from=app / /
COPY --from=cargo-builder /out/bin/stub_opencode /usr/local/bin/stub_opencode
COPY --from=cargo-builder /out/bin/intent-proof-verifier /usr/local/bin/intent-proof-verifier
COPY --from=git-tools /out/rootfs/bin/busybox /bin/busybox
COPY --from=git-tools /out/rootfs/lib/ld-musl-x86_64.so.1 /lib/ld-musl-x86_64.so.1
COPY --from=git-tools /out/rootfs/usr/bin/test /usr/bin/test
COPY --from=lean-toolchain /out/lean /opt/lean
COPY --from=lean-toolchain /usr/bin/setpriv /usr/bin/setpriv
COPY --from=lean-toolchain /lib/x86_64-linux-gnu/libcap-ng.so.0 /lib/x86_64-linux-gnu/
COPY --from=lean-toolchain /lib64/ld-linux-x86-64.so.2 /lib64/
COPY --from=lean-toolchain /lib/x86_64-linux-gnu/libc.so.6 /lib/x86_64-linux-gnu/
COPY --from=lean-toolchain /lib/x86_64-linux-gnu/libpthread.so.0 /lib/x86_64-linux-gnu/
COPY --from=lean-toolchain /lib/x86_64-linux-gnu/libdl.so.2 /lib/x86_64-linux-gnu/
COPY --from=lean-toolchain /lib/x86_64-linux-gnu/libm.so.6 /lib/x86_64-linux-gnu/
COPY --from=lean-toolchain /lib/x86_64-linux-gnu/librt.so.1 /lib/x86_64-linux-gnu/
RUN ["/usr/bin/chmod", "1777", "/tmp"]
ENV PATH=/opt/lean/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin
ENV HOME=/home/unicron
ENV UNICRON_LEAN_BIN=/opt/lean/bin/lean
WORKDIR /app
EXPOSE 8080
USER 1000:1000
ENTRYPOINT ["/usr/local/bin/runtime-entrypoint"]
CMD ["unicron", "serve"]

# ---------------------------------------------------------------------------
# Default target: minimal Unicron runtime. Static unicron binary, board
# assets, baked config, demo fixture, plus only git (for the sidecar loader
# and project bootstrap) and CA certificates.
# ---------------------------------------------------------------------------
FROM scratch AS unicron
ARG BUILD_REVISION
ARG BUILD_SOURCE
ARG BUILD_VERSION
ARG BUILD_CREATED
LABEL org.opencontainers.image.title="unicron" \
      org.opencontainers.image.revision="${BUILD_REVISION:-unknown}" \
      org.opencontainers.image.source="${BUILD_SOURCE:-unknown}" \
      org.opencontainers.image.version="${BUILD_VERSION:-0.1.0}" \
      org.opencontainers.image.created="${BUILD_CREATED:-unknown}" \
      org.opencontainers.image.licenses="MIT"
COPY --from=git-tools /out/rootfs/ /
COPY --chmod=0755 docker/runtime-entrypoint.sh /usr/local/bin/runtime-entrypoint
COPY --from=cargo-builder --chmod=1777 /out/empty-tmp /tmp
COPY --from=cargo-builder /out/bin/unicron /usr/local/bin/unicron
COPY --from=cargo-builder /out/unicron.toml /app/unicron.toml
COPY --from=assets-builder /build/dist /app/dist
COPY e2e/fixtures/compose/demo-change /app/factory/openspec/changes/demo-change
RUN ["/usr/bin/chmod", "1777", "/tmp"]
ENV PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin
ENV HOME=/home/unicron
WORKDIR /app
EXPOSE 8080
USER 1000:1000
ENTRYPOINT ["/usr/local/bin/runtime-entrypoint"]
CMD ["unicron", "serve"]
