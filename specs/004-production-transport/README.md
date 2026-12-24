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

Experiments on 2026-12-06 validated WebTransport in Chrome and Firefox, native Rust WebTransport inside Tauri on Linux, and a WebSocket fallback with UDP blocked. The app currently uses only a loopback WebSocket. Phase 1 needs production adapters with TLS.

## Design

- Server: WebTransport (Quinn via moq.dev `web-transport`) and authenticated WSS, both carrying the 003 protocol.
- Browser client: browser WebTransport API, falling back to WSS.
- Tauri client: native Rust transport (WebKitGTK lacks the WebTransport API), falling back to WSS.
- TLS: operator-provided certificates or ACME; decide whether automatic ACME is in Phase 1.
- The probe pins a moq.dev revision because `web-transport-quinn` 0.14.0 failed to compile; re-evaluate before production.
- Connection auth handshake is settled by specs 002 and 003 (`002 DESIGN`, `003 DESIGN`).
- This spec owns keepalive interval and idle timeout (reverse proxies typically close idle WSS connections after ~60 s by default).

Open: QUIC listener integration with Axum (decision 023), keepalive/idle timeout values, and fallback timing.

## Plan

- [ ] Server WebTransport endpoint with auth
- [ ] WSS endpoint with auth
- [ ] Client fallback logic in the Rust core
- [ ] TLS configuration and docs

## Test

- [ ] Protocol suite passes over both transports
- [ ] UDP-blocked network falls back to WSS within an agreed timeout
- [ ] Invalid certificates are rejected; revoked sessions are disconnected
- [ ] With 50 connected clients on one community, sustained 20 msg/s across channels for 10 min, plus one artificially slow client: no `resync_required` on normal clients, and the slow client resyncs; record the `sync.max_queue_events` / `sync.max_queue_bytes` numbers used
