---
status: planned
created: 2026-12-19
priority: high
tags:
- phase-1
- transport
depends_on:
- '003'
parent: '001'
---

# Production Transport

> **Status**: planned · **Priority**: high · **Created**: 2026-12-19 · Parent: [001](../001-phase-1-first-usable-release/)

## Overview

Experiments on 2026-12-06 validated WebTransport in Chrome and Firefox, native Rust WebTransport inside Tauri on Linux, and a WebSocket fallback with UDP blocked. The app currently uses only a loopback WebSocket. Phase 1 needs production WebTransport and WSS adapters over TLS, built-in ACME, a reusable native client transport crate, and same-origin static UI serving. Decision 028 records the accepted choices; wire, TLS, keepalive, fallback, and configuration details are in [DESIGN.md](./DESIGN.md).

## Decisions (accepted, decision 028)

- **Deployment modes:** Direct TLS via built-in ACME (default production, HTTPS/WSS on TCP + WebTransport on UDP on the same port), Direct TLS via static PEM with `SIGHUP` reload (custom CA / tests), reverse-proxy WSS-only (`TRUSTED_PROXY=true`, UDP WebTransport disabled), and loopback-only dev mode. Refuse non-loopback plaintext binds without explicit opt-in.
- **Built-in ACME:** TLS-ALPN-01 on port 443 via one shared `rustls::server::ResolvesServerCert` (`CertStore`) used by both Axum TCP TLS (`tokio-rustls`) and Quinn UDP WebTransport (`web-transport-quinn`), with persistent state dir and automatic background renewal.
- **Transport parity:** Both WSS and WebTransport serve `/chat`, enforce `CHAT_ORIGIN`, cap pre-auth connections per IP, carry protocol v2 (`003`), and enforce `003`'s write-time access check and 2 s hand-off deadline across every stream writer.
- **Keepalives & idle timeouts:** WebTransport QUIC keepalive 15 s / idle 60 s; WSS server Ping 25 s / idle 60 s plus browser app-level `ping` after 35 s idle (10 s timeout).
- **Client crate & fallback:** New workspace crate `client-transport` (native WebTransport + WSS + ticket fetch + fallback), tested in `004` and wired into Tauri in `008`; `chat-core` stays pure Rust/WASM. Browser adapter in `web/` applies the same fallback rules: 3 s WebTransport connect deadline → WSS fallback with 10-minute cooldown; **never** fall back on TLS/certificate errors.
- **Static web serving:** Optional `WEB_DIST_DIR` serves built `web/dist` over same-origin HTTPS from Axum (with `/api/*` returning JSON 404, never `index.html`).

## Plan

Implementation slice order:

1. **TLS & listener foundation:** `CertStore` (`ResolvesServerCert`), deployment-mode config validation, Axum `tokio-rustls` TCP listener (HTTP/1.1 + HTTP/2 + WSS), static PEM + `SIGHUP` reload, optional port-80 redirect, and `WEB_DIST_DIR` static asset serving.
2. **Built-in ACME (TLS-ALPN-01):** `instant-acme` + `rcgen` manager persisting account/cert state, serving `acme-tls/1` on TCP only, hot-swapping `CertStore`, and automatic renewal.
3. **Server WebTransport adapter:** `web-transport-quinn` on UDP sharing `CertStore`, `/chat` origin/path check, length-prefixed framing with pre-allocation cap, control stream + bounded request streams (64 max), and `003` per-stream write barrier + 2 s stall abort.
4. **Keepalives, `client-transport` crate & browser adapter:** WSS Ping/Pong + browser app `ping`, `client-transport` crate (native WebTransport + WSS + ticket fetch + 3 s fallback + 10 min cooldown + hard fail on TLS errors), and matching browser adapter in `web/`.
5. **Load validation & docs:** Run the 50-client load + slow-client test, tune/record `sync.max_queue_events` / `sync.max_queue_bytes` in `docs/roadmap.md`, and document production TLS/proxy deployment.

## Test

- [ ] Full `003` protocol contract suite passes over both TLS WSS and WebTransport (via `client-transport`)
- [ ] UDP-blocked network falls back to WSS within the 3 s handshake deadline and completes sync + messaging; subsequent reconnects stay on WSS during the 10-minute cooldown and retry WebTransport after expiry
- [ ] Invalid, expired, mismatched-hostname, or wrong-pin certificates fail closed on both WebTransport and WSS, and native `client-transport` does **not** fall back from WebTransport to WSS on TLS errors
- [ ] Revoked and expired sessions disconnect within 2 s over both WebTransport and WSS
- [ ] Stalling a WebTransport client on QUIC flow control while triggering an access revocation commits the revocation within 4 s and closes the stalled connection with `slow_consumer` (`003` carryover)
- [ ] Oversized WebTransport length prefix (> 512 KiB) closes with `bad_request` without allocating the declared size; 256–512 KiB valid JSON returns `message_too_large`
- [ ] Built-in ACME TLS-ALPN-01 issues and renews a certificate against a local ACME test server (Pebble) and hot-swaps both HTTPS/WSS and WebTransport handshakes without restarting or dropping live connections
- [ ] Proxy WSS-only mode (`TRUSTED_PROXY=true`) disables UDP WebTransport, serves WSS + `/api/v1/*` + `WEB_DIST_DIR` (unknown `/api/*` returns 404, not `index.html`), and server refuses non-loopback plaintext bind without explicit opt-in
- [ ] Keepalives keep idle WSS and WebTransport sessions alive past 90 s and close half-open dead peers within 60 s
- [ ] With 50 connected clients on one community, sustained 20 msg/s across channels for 10 min, plus one artificially slow client: no `resync_required` on normal clients, and the slow client resyncs; record the `sync.max_queue_events` / `sync.max_queue_bytes` numbers used in `docs/roadmap.md`
