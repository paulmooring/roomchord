# syntax=docker/dockerfile:1
#
# Multi-stage production image for the Roomchord server.
#
#   docker build -t ghcr.io/paulmooring/roomchord:$(git rev-parse --short HEAD) .
#
# Stages:
#   builder    - Rust toolchain: builds the server binary and the WASM core
#   web        - Node toolchain: builds the static frontend (vite)
#   runtime    - Minimal Debian, non-root user, server binary + web/dist
FROM rust:1.100.1-bookworm AS builder
WORKDIR /src
RUN apt-get update && apt-get install -y --no-install-recommends \
        pkg-config libssl-dev ca-certificates \
    && rm -rf /var/lib/apt/lists/*
# Workspace manifests first for layer caching
COPY Cargo.toml Cargo.lock rust-toolchain.toml ./
COPY chat-core ./chat-core
COPY client-transport ./client-transport
COPY server ./server
# Build the server binary
RUN cargo build --workspace --release --locked
# Build the WASM core used by the browser client
RUN rustup target add wasm32-unknown-unknown && \
    cargo build -p chat-core --target wasm32-unknown-unknown --release --locked && \
    cargo install --locked wasm-bindgen-cli && \
    wasm-bindgen --target web --out-dir /tmp/wasm /src/target/wasm32-unknown-unknown/release/chat_core.wasm

FROM node:26-bookworm AS web
WORKDIR /web
COPY web ./web
# Place the prebuilt WASM where vite expects it (web/src/generated/)
RUN mkdir -p web/src/generated && cp /tmp/wasm/* web/src/generated/
RUN npm ci && npm run build

FROM debian:bookworm-slim AS runtime
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/*
RUN groupadd -g 1000 app && useradd -u 1000 -g app -m app
WORKDIR /app
COPY --from=builder /src/target/release/server /app/server
COPY --from=web /web/dist /app/web/dist
USER app
ENV WEB_DIST_DIR=/app/web/dist
EXPOSE 3000 443
ENTRYPOINT ["/app/server"]
