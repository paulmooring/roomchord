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

The first slice defines JSON protocol v1 for one channel with request IDs and resume cursors. Phase 1 needs the protocol the rest of the client uses: an initial snapshot (memberships, channels, conversations, unread), on-demand history, incremental updates and recovery after gaps (decisions 019, 020; roadmap "Protocol" open decision).

## Design (decisions to make)

- **Encoding**: keep JSON or move to a binary format; Rust/TS binding generation approach.
- **Versioning and errors**: version negotiation, error model, request semantics.
- **Snapshot vs. updates**: avoid races between snapshot and the live stream (e.g. the snapshot carries a cursor the stream resumes from).
- **Ordering and gaps**: per-conversation sequence numbers (already used) plus a per-session change cursor; gap detection triggers selective resync from durable state. No permanent event log required.
- **Idempotency**: client-generated request IDs for all mutating requests.
- Transport-agnostic: identical semantics over WebTransport streams and WSS.

## Plan

- [ ] Document the protocol in docs/architecture.md
- [ ] Define message types in `chat-core`, shared by server, WASM and native
- [ ] Snapshot, history paging and update stream
- [ ] Gap detection and selective resync
- [ ] Migrate the existing v1 messaging flow

## Test

- [ ] Integration tests: drop the connection mid-stream, restart the server, reorder/duplicate requests; client state converges with the server
- [ ] Protocol version mismatch produces a clear error
- [ ] Same suite passes over both transports (with 004)
