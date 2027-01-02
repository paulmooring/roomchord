# syntax=docker/dockerfile:1
#
# Multi-stage production image for the Squelch server.
#
#   docker build -t squelch:$(git rev-parse --short HEAD) .
#
# Stages:
#   builder    - Rust toolchain: builds the server binary and the WASM core
#   web        - Node toolchain: builds the static frontend (vite)
#   runtime    - Minimal Debian, non-root user, server binary + web/dist
FROM rust:1.101.0-bookworm AS builder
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
    cargo install --locked wasm-bindgen-cli --version 0.2.132 && \
    wasm-bindgen --target web --out-dir /tmp/wasm /src/target/wasm32-unknown-unknown/release/chat_core.wasm

FROM node:26.14.0-bookworm AS web
WORKDIR /web
COPY web/package.json web/package-lock.json ./
RUN npm ci
COPY web ./
# The builder already compiled the locked WASM core.
COPY --from=builder /tmp/wasm/ ./src/generated/
RUN npm run build:frontend

FROM debian:bookworm-slim AS runtime
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/*
RUN groupadd -g 1000 app && useradd -u 1000 -g app -m app
WORKDIR /app
COPY --from=builder /src/target/release/server /app/server
COPY --from=web /web/dist /app/web/dist
USER app
ENV WEB_DIST_DIR=/app/web/dist
EXPOSE 3000/tcp 443/tcp 443/udp 80/tcp
ENTRYPOINT ["/app/server"]
