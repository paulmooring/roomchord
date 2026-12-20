---
status: planned
created: 2026-12-19
priority: high
tags:
- phase-1
- protocol
parent: '001'
---

# Sync Protocol and Resync

> **Status**: planned · **Priority**: high · **Created**: 2026-12-19 · Parent: [001](../001-phase-1-first-usable-release/)

## Overview

The first slice defined JSON protocol v1 for one channel, with request IDs and resume cursors. Phase 1 needs the protocol the whole client uses: an initial snapshot, history loaded on demand, live updates, and recovery after missed updates (decisions 019, 020). Decision 027 records the accepted design. The message catalog and the rules are in [DESIGN.md](./DESIGN.md).

## Decisions (accepted, decision 027)

- **Encoding**: JSON via Serde, as protocol **version 2**. JSON stays readable for debugging and for third-party clients (decision 010). Phase 1 messages are small. A binary encoding can come later through version negotiation.
- **Shared types**: wire types live only in `chat-core` (Rust), shared by the server, native and WASM. The protocol layer doesn't generate TypeScript bindings, because the UI talks to the Rust core and never to the wire (decision 025).
- **Handshake**: `hello {versions, ticket}` → `welcome {version, session, …}`. If the versions don't overlap, the server sends `error {code: "unsupported_version", supported}` and closes.
- **Errors**: one structure everywhere, `{code, message, retryable}`, where `code` is a stable snake_case string. Request errors come back in the response. Session-level errors close the connection.
- **Idempotency**: every request carries a client-generated UUIDv7 `request_id`. Mutating requests are deduplicated per account for at least 24 hours. The same ID with a different payload is rejected with `idempotency_conflict`.
- **Sync model**, with no permanent event log (decision 020):
  - **Messages** use the existing per-conversation `seq`. Clients catch up with `history` by seq.
  - **Other state** (memberships, conversations, roles, read state) is fully re-sent in a `snapshot` on every connect. That is cheap at Phase 1 scale (decision 012: about 500 members per community).
  - **Live updates** are `event`s. Each changed item carries a `version`, and the client ignores an event older than the version it already holds.
  - **Snapshot race**: the server subscribes to live events *before* reading the snapshot, buffers them, sends the snapshot, then sends the buffered events. The version check drops duplicates.
  - **Gap handling**: if a connection falls behind (its buffer overflows), the server sends `resync_required`. After a reconnect or a `resync_required`, the client takes a fresh snapshot and fetches missing messages for the conversations it has cached.
- **Transport independence**: the same logical requests, responses and events run over WebTransport and WSS. Framing is defined per transport in DESIGN.md. Choosing the transport is spec 004's job.

Out of scope: binary encoding, a persistent per-account change log, offline edits, multi-process event fan-out, E2EE payloads (keep `body` an opaque-capable field, decision 014).

## Plan

- [ ] Add decision 027 to docs/decisions.md (done in this spec PR)
- [ ] Replace v1 types in `chat-core` with the v2 envelope, errors and message catalog
- [ ] Server: handshake with connect ticket (002), snapshot, history, send, event fan-out with versions and buffers, `resync_required`
- [ ] Idempotency store for mutating requests
- [ ] Client core: snapshot and event apply with version checks, cached message cursors, reconnect with backoff
- [ ] Migrate the existing `#general` flow to v2 and remove v1
- [ ] Update "Local messaging protocol" in docs/architecture.md to describe v2

## Test

- [ ] Handshake: no overlapping version gives `unsupported_version`; a bad ticket gives `invalid_ticket` and the connection closes
- [ ] A send retried with the same `request_id` returns the original `ack` and stores one message; the same ID with a different body gives `idempotency_conflict`
- [ ] A change committed while a snapshot is being built is applied exactly once, and the client ends at the server's state
- [ ] Drop the connection mid-stream, restart the server, and send duplicate or reordered requests; the client's messages and other state match the database afterwards
- [ ] A slow consumer gets `resync_required` instead of silently losing events
- [ ] History paging returns contiguous seq ranges with no gaps or duplicates
- [ ] The same suite passes over WSS and WebTransport (once 004 lands)
