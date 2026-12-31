# syntax=docker/dockerfile:1

# OCI provenance build arguments. Declared globally (before the first FROM)
# and re-declared inside the single runtime stage so the OCI labels below
# resolve to deterministic non-empty defaults when the builder passes no
# --build-arg.
ARG BUILD_REVISION=unknown
ARG BUILD_SOURCE=unknown
ARG BUILD_VERSION=0.1.0
ARG BUILD_CREATED=unknown

# ---------------------------------------------------------------------------
# 1. Source payloads: NATS server binary and Alpine busybox.
# ---------------------------------------------------------------------------
FROM nats:2-alpine AS nats-source

FROM alpine:3.22 AS busybox-source

# ---------------------------------------------------------------------------
# 2. Static Rust binaries (musl): the build host is Debian, the binaries are
#    fully static so the single runtime image can be `FROM scratch` with no
#    shared libc, dynamic loader, or package manager. Only production
#    binaries are built; the e2e stub example stays out of the runtime image.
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
# same RUN so later stages can COPY it. Each builder stage has its own registry
# cache id so parallel BuildKit stages never race on a shared cache mount.
RUN --mount=type=cache,id=cargo-registry-musl,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/build/target \
    cargo build --release --locked --target x86_64-unknown-linux-musl \
        -p unicron --bin unicron --bin intent-proof-verifier \
    && mkdir -p /out/bin \
    && install -m 0755 target/x86_64-unknown-linux-musl/release/unicron /out/bin/ \
    && install -m 0755 target/x86_64-unknown-linux-musl/release/intent-proof-verifier /out/bin/ \
    && strip /out/bin/unicron /out/bin/intent-proof-verifier \
    && printf '[defaults]\nmodel = "opencode/deepseek-v4.1-flash-free"\n\n[roles.planner]\nmodel = "opencode/deepseek-v4.1-flash-free#low"\n\n[sidecar]\nsource = "https://github.com/handbrianc/bestpractices"\n\n[orchestration]\nfailure_threshold = 2\n' > /out/unicron.toml

# ---------------------------------------------------------------------------
# 3. WASM islands (trunk): the board's hydrate bundle into dist/pkg/.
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
RUN --mount=type=cache,id=cargo-registry-wasm,target=/usr/local/cargo/registry \
    --mount=type=cache,id=target-wasm,target=/build/target \
    trunk build --release

# ---------------------------------------------------------------------------
# 4. Shared tooling rootfs: Debian glibc git/ssh/POSIX shell utilities, the
#    OpenCode v2 CLI, and the pinned OpenSpec + CodeGraph CLIs using
#    CodeGraph's bundled Node runtime (no Debian Node/npm payload enters the
#    final image). Prune CodeGraph's duplicate WASM tree, debug/source payloads,
#    source maps, type declarations, and strip bundled ELF binaries where safe.
#    OpenCode's upstream Bun standalone executable is kept unstripped (it has
#    no debug sections; GNU strip corrupts its embedded payload so `serve`
#    stops working).
# ---------------------------------------------------------------------------
FROM debian:trixie-slim AS app-toolchain
RUN apt-get update \
    && apt-get install -y --no-install-recommends \
        binutils ca-certificates curl diffutils git nodejs npm openssh-client util-linux \
    && npm install -g @fission-ai/openspec@1.13.2 @colbymchenry/codegraph@1.6.0 \
    && npm cache clean --force \
    && rm -rf /root/.npm /var/lib/apt/lists/*
# The OpenCode v2 CLI (most recent release at build time — the /latest URL):
# `unicron serve` spawns `opencode serve` itself when nothing answers at the
# configured endpoint, so the image carries the binary it would invoke.
# x86_64 — the same platform assumption the trunk download above bakes in.
# This URL is intentionally unpinned; promote it to a build ARG next to
# TRUNK_VERSION if exact OpenCode provenance is required later.
ADD https://opencode.ai/update/api/latest/cli/opencode/opencode-linux-x64.tar.gz /tmp/opencode.tar.gz
RUN set -eux; \
    tar -xzf /tmp/opencode.tar.gz -C /usr/local/bin; \
    chmod +x /usr/local/bin/opencode; \
    rm /tmp/opencode.tar.gz; \
    if readelf -S /usr/local/bin/opencode | grep -q '\.debug'; then \
        echo "OpenCode binary unexpectedly contains debug sections" >&2; \
        exit 1; \
    fi; \
    cg_root=/usr/local/lib/node_modules/@colbymchenry/codegraph; \
    cg_platform="$cg_root/node_modules/@colbymchenry/codegraph-linux-x64"; \
    rm -rf "$cg_platform/lib/node_modules/tree-sitter-wasms" \
        "$cg_platform/lib/node_modules/web-tree-sitter/debug" \
        "$cg_platform/lib/node_modules/web-tree-sitter/src"; \
    find /usr/local/lib/node_modules \( -name '*.map' -o -name '*.d.ts' \) -delete; \
    find /usr/local/lib/node_modules \( -type d \( -name tests -o -name test \) -prune -exec rm -rf {} + \); \
    find /usr/local/lib/node_modules -type f \( -name 'test.js' -o -name 'tests.js' \) -delete; \
    strip "$cg_platform/node"; \
    ln -sf ../lib/node_modules/@colbymchenry/codegraph/node_modules/@colbymchenry/codegraph-linux-x64/node /usr/local/bin/node; \
    export PATH="/usr/local/bin:$PATH"; \
    node --version; openspec --version; codegraph --version; \
    opencode --version | grep -q '^opencode v'; \
    opencode serve --help >/dev/null; \
    mkdir -p /tmp/cg-smoke; cd /tmp/cg-smoke; \
    printf 'def add(a, b):\n    return a + b\n' > app.py; \
    codegraph init --yes; \
    test -d .codegraph; \
    cd /; rm -rf /tmp/cg-smoke
RUN set -eux; \
    root=/out/rootfs; \
    install -d -m 0755 "$root" "$root/etc" "$root/etc/ssl/certs" "$root/etc/ssh" \
        "$root/usr" "$root/usr/bin" "$root/usr/local/bin" "$root/usr/lib" \
        "$root/usr/local/lib" "$root/usr/libexec" "$root/usr/share" \
        "$root/lib" "$root/lib64" "$root/bin" "$root/home" "$root/app" \
        "$root/var" "$root/var/lib" "$root/var/lib/postgresql" "$root/var/run"; \
    install -d -m 0700 "$root/root" "$root/var/lib/postgresql/data"; \
    install -d -m 0755 "$root/projects"; \
    install -d -m 1777 "$root/tmp"; \
    install -d -m 0777 "$root/var/run/postgresql" "$root/data" "$root/home/unicron" "$root/home/unicron/.config" \
        "$root/home/unicron/.config/opencode" \
        "$root/home/unicron/.local" "$root/home/unicron/.local/share" \
        "$root/home/unicron/.local/share/opencode" \
        "$root/home/unicron/.cache" "$root/home/unicron/.cache/opencode"; \
    cp -aL /etc/ssl/certs/ca-certificates.crt "$root/etc/ssl/certs/"; \
    ln -s certs/ca-certificates.crt "$root/etc/ssl/cert.pem"; \
    cp -a /etc/nsswitch.conf /etc/protocols /etc/services "$root/etc/"; \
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
        /usr/local/bin/node "$root/usr/local/bin/"; \
    # Host-tool shims: these common packaging/toolchain commands execute on the
    # host running Unicron through the host tool bridge instead of inside this
    # stack-agnostic image. `unicron host-exec` exits clearly when no bridge is
    # configured or the host tool is missing (with the install request marker).
    for tool in tar zip unzip jar java javac mvn; do \
        printf '#!/bin/sh\nexec /usr/local/bin/unicron host-exec %s "$@"\n' "$tool" \
            > "$root/usr/local/bin/$tool"; \
        chmod 0755 "$root/usr/local/bin/$tool"; \
    done; \
    cp -a /usr/lib/git-core "$root/usr/lib/"; \
    cp -a /usr/share/git-core "$root/usr/share/"; \
    install -D -m 0755 /usr/bin/git "$root/usr/bin/git"; \
    install -D -m 0755 /usr/bin/ssh "$root/usr/bin/ssh"; \
    install -D -m 0755 /usr/bin/setpriv "$root/usr/bin/setpriv"; \
    install -D -m 0755 /usr/bin/env "$root/usr/bin/env"; \
    install -D -m 0755 /bin/bash "$root/bin/bash"; \
    install -D -m 0755 /bin/dash "$root/bin/dash"; \
    ln -s dash "$root/bin/sh"; \
    for tool in awk base64 basename cat chmod chown cmp cp cut date diff dirname echo false find getent grep head id install ln ls mkdir mktemp mv od pwd readlink realpath rm rmdir sed sha256sum sleep sort stat tail tee test touch tr true uname uniq wc xargs; do \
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
    cg_node=/usr/local/lib/node_modules/@colbymchenry/codegraph/node_modules/@colbymchenry/codegraph-linux-x64/node; \
    copy_elf_deps /usr/bin/git "$cg_node" /usr/bin/env /bin/bash /bin/dash \
        /usr/bin/ssh /usr/bin/setpriv /usr/local/bin/opencode \
        /usr/lib/git-core/* \
        /usr/bin/awk /usr/bin/base64 /usr/bin/basename /usr/bin/cat /usr/bin/chmod \
        /usr/bin/chown /usr/bin/cmp /usr/bin/cp /usr/bin/cut /usr/bin/date \
        /usr/bin/diff /usr/bin/dirname /usr/bin/echo /usr/bin/false /usr/bin/find \
        /usr/bin/getent /usr/bin/grep /usr/bin/head /usr/bin/id /usr/bin/install \
        /usr/bin/ln /usr/bin/ls /usr/bin/mkdir /usr/bin/mktemp /usr/bin/mv \
        /usr/bin/od /usr/bin/pwd /usr/bin/readlink /usr/bin/realpath /usr/bin/rm \
        /usr/bin/rmdir /usr/bin/sed /usr/bin/sha256sum /usr/bin/sleep /usr/bin/sort \
        /usr/bin/stat /usr/bin/tail /usr/bin/tee /usr/bin/test /usr/bin/touch \
        /usr/bin/tr /usr/bin/true /usr/bin/uname /usr/bin/uniq /usr/bin/wc \
        /usr/bin/xargs; \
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
# 5. Pruned Lean 4.37.0 runtime for the isolated verifier. The runtime keeps the
#    custom minimal Init module and only the transitive module closure needed
#    to compile and axiom-check Unicron.Intent / Unicron.PrdDiscovery proofs.
#    The full Lean/Std libraries, Lake, static archives, `.ilean` files, and
#    debug sections are dropped; the minimal compiler `.ir` files needed to
#    compile the embedded libraries are retained.
# ---------------------------------------------------------------------------
FROM debian:trixie-slim AS lean-toolchain
RUN apt-get update \
    && apt-get install -y --no-install-recommends binutils ca-certificates curl zstd \
    && rm -rf /var/lib/apt/lists/*
RUN curl -sSfL https://github.com/leanprover/lean4/releases/download/v4.37.0/lean-4.37.0-linux.tar.zst -o /tmp/lean.tar.zst \
    && echo "7b808df6098591a7f3ce1d473e7a6d55043683fc9fb35242db744ce871f25a43  /tmp/lean.tar.zst" | sha256sum -c - \
    && mkdir -p /tmp/lean-src \
    && tar --zstd -xf /tmp/lean.tar.zst -C /tmp/lean-src --strip-components=1 \
    && /tmp/lean-src/bin/lean --version \
    && rm /tmp/lean.tar.zst
COPY docker/lean/Init.lean docker/lean/modules.txt /tmp/lean-build/
RUN set -eux; \
    mkdir -p /tmp/initbuild /out/lean/bin /out/lean/lib/lean; \
    cp /tmp/lean-build/Init.lean /tmp/initbuild/Init.lean; \
    (cd /tmp/initbuild && /tmp/lean-src/bin/lean -o Init.olean Init.lean); \
    install -m 0755 /tmp/lean-src/bin/lean /out/lean/bin/lean; \
    strip /out/lean/bin/lean; \
    cp -a /tmp/lean-src/lib/libatomic.so* /tmp/lean-src/lib/libgcc_s.so* /out/lean/lib/; \
    cp -a /tmp/lean-src/lib/lean/libleanshared*.so /tmp/lean-src/lib/lean/libInit_shared*.so /out/lean/lib/lean/; \
    strip --strip-unneeded /out/lean/lib/lean/libleanshared.so /out/lean/lib/lean/libInit_shared.so; \
    cp /tmp/initbuild/Init.olean* /out/lean/lib/lean/; \
    while IFS= read -r module; do \
        [ -n "$module" ] || continue; \
        for ext in .olean .olean.private .olean.server .ir .ir.sig; do \
            src="/tmp/lean-src/lib/lean/${module}${ext}"; \
            if [ -f "$src" ]; then \
                install -D -m 0644 "$src" "/out/lean/lib/lean/${module}${ext}"; \
            fi; \
        done; \
    done < /tmp/lean-build/modules.txt; \
    rm -rf /tmp/lean-src /tmp/initbuild /tmp/lean-build
RUN set -eux; \
    mkdir -p /tmp/lean-smoke; \
    printf 'theorem smoke : (1 + 1 : Nat) = 2 := by decide\n#print axioms smoke\n' > /tmp/lean-smoke/Smoke.lean; \
    /out/lean/bin/lean /tmp/lean-smoke/Smoke.lean | tee /tmp/lean-smoke/out; \
    grep -q "'smoke' does not depend on any axioms" /tmp/lean-smoke/out; \
    rm -rf /tmp/lean-smoke

# ---------------------------------------------------------------------------
# 6. Minimal PostgreSQL 17 payload: server/init/client binaries, core
#    extensions, share files, ICU data, timezone data, and Alpine musl
#    libraries. LLVM JIT/bitcode and optional PL handler extensions are
#    removed; PostgreSQL runs with `jit=off` in the entrypoint.
# ---------------------------------------------------------------------------
FROM postgres:17-alpine AS postgres-toolchain
RUN apk add --no-cache binutils
RUN set -eux; \
    root=/out/rootfs; \
    install -d -m 0755 "$root" "$root/usr/local/bin" \
        "$root/usr/local/lib/postgresql" \
        "$root/usr/local/share/postgresql" \
        "$root/usr/share/icu" "$root/usr/share/zoneinfo" \
        "$root/lib" "$root/usr/lib"; \
    for bin in postgres initdb pg_ctl psql pg_isready createdb; do \
        install -D -m 0755 "/usr/local/bin/$bin" "$root/usr/local/bin/$bin"; \
        strip --strip-unneeded "$root/usr/local/bin/$bin"; \
    done; \
    for f in /usr/local/lib/postgresql/*.so; do \
        name=$(basename "$f"); \
        case "$name" in \
            llvmjit.so|plperl.so|plpython3.so|pltcl.so|bool_plperl.so|hstore_plperl.so|hstore_plpython3.so|jsonb_plperl.so|jsonb_plpython3.so|ltree_plpython3.so) continue ;; \
        esac; \
        install -D -m 0755 "$f" "$root/usr/local/lib/postgresql/$name"; \
        strip --strip-unneeded "$root/usr/local/lib/postgresql/$name"; \
    done; \
    cp -a /usr/local/share/postgresql/. "$root/usr/local/share/postgresql/"; \
    cp -a /usr/share/icu/. "$root/usr/share/icu/"; \
    cp -a /usr/share/zoneinfo/. "$root/usr/share/zoneinfo/"; \
    cp -a /lib/ld-musl-x86_64.so.1 "$root/lib/"; \
    ln -sf ld-musl-x86_64.so.1 "$root/lib/libc.musl-x86_64.so.1"; \
    copy_elf_deps() { \
        for f in "$@"; do \
            ldd "$f" 2>/dev/null \
                | awk '{for (i = 1; i <= NF; i++) if ($i ~ /^\//) print $i}' \
                | sort -u \
                | while read -r lib; do \
                    install -D -m 0755 "$(readlink -f "$lib")" "$root$lib"; \
                    strip --strip-unneeded "$root$lib" 2>/dev/null || true; \
                done; \
        done; \
    }; \
    copy_elf_deps \
        /usr/local/bin/postgres /usr/local/bin/initdb /usr/local/bin/pg_ctl \
        /usr/local/bin/psql /usr/local/bin/pg_isready /usr/local/bin/createdb \
        "$root"/usr/local/lib/postgresql/*.so

# ---------------------------------------------------------------------------
# 7. NATS server binary (statically linked), stripped.
# ---------------------------------------------------------------------------
FROM debian:trixie-slim AS nats-toolchain
RUN apt-get update \
    && apt-get install -y --no-install-recommends binutils \
    && rm -rf /var/lib/apt/lists/*
COPY --from=nats-source /usr/local/bin/nats-server /tmp/nats-server
RUN install -D -m 0755 /tmp/nats-server /out/rootfs/usr/local/bin/nats-server \
    && strip /out/rootfs/usr/local/bin/nats-server \
    && rm /tmp/nats-server

# ---------------------------------------------------------------------------
# 8. Single runtime image: `FROM scratch AS unicron`. Every Compose service
#    (`app`, `postgres`, `nats`, `lean-verifier`, and the e2e services) runs
#    from this one image; services select their role by entrypoint/command.
#    No e2e stub, demo fixture, source map, debug payload, unpruned Lean
#    library, LLVM JIT, or Debian Node/npm tree is shipped.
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
COPY --from=app-toolchain /out/rootfs/ /
COPY --from=postgres-toolchain /out/rootfs/ /
COPY --from=busybox-source /bin/busybox /bin/busybox
COPY --from=lean-toolchain /out/lean /opt/lean
COPY --from=nats-toolchain /out/rootfs/usr/local/bin/nats-server /usr/local/bin/nats-server
COPY --chmod=0755 docker/runtime-entrypoint.sh /usr/local/bin/runtime-entrypoint
COPY --chmod=0755 docker/postgres-entrypoint.sh /usr/local/bin/postgres-entrypoint
COPY --chmod=0755 docker/nats-entrypoint.sh /usr/local/bin/nats-entrypoint
COPY --from=cargo-builder /out/bin/unicron /usr/local/bin/unicron
COPY --from=cargo-builder /out/bin/intent-proof-verifier /usr/local/bin/intent-proof-verifier
COPY --from=cargo-builder /out/unicron.toml /app/unicron.toml
COPY --from=assets-builder /build/dist /app/dist
ENV PATH=/opt/lean/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin
ENV HOME=/home/unicron
ENV UNICRON_LEAN_BIN=/opt/lean/bin/lean
WORKDIR /app
EXPOSE 8080
USER 1000:1000
ENTRYPOINT ["/usr/local/bin/runtime-entrypoint"]
CMD ["unicron", "serve"]
