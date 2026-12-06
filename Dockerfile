# Build stage: compile the workspace.
FROM rust:1.97 AS builder
WORKDIR /build
# Manifests and sources; layer-cached on manifest change only for now.
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
COPY src ./src
# Compile-time-checked queries resolve from the committed .sqlx/ cache.
ENV SQLX_OFFLINE=true
RUN cargo build --release -p unicron

# Runtime stage: minimal image with the binary.
FROM debian:bookworm-slim
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/*
COPY --from=builder /build/target/release/unicron /usr/local/bin/unicron
EXPOSE 8080
CMD ["unicron", "serve"]
