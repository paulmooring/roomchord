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

The first slice defined JSON protocol v1 for one channel, with request IDs and resume cursors. Phase 1 needs the protocol the whole client uses: an initial snapshot, history loaded on demand, live updates, and recovery after missed updates (decisions 019, 020). Decision 027 records the accepted design. The wire format is in [DESIGN.md](./DESIGN.md); consistency, authorization and recovery rules are in [SYNC.md](./SYNC.md).

## Decisions (accepted, decision 027)

- **Encoding**: JSON via Serde, as protocol **version 2**. JSON stays readable for debugging and for third-party clients (decision 010). A binary encoding can come later through version negotiation.
- **Shared types**: wire types live only in `chat-core` (Rust), shared by the server, native and WASM. No TypeScript bindings for the wire, because the UI talks to the Rust core (decision 025).
- **Handshake**: `hello {versions, ticket}` → `welcome {version, session, limits, …}` → snapshot. No overlapping version gives `unsupported_version` and a close.
- **Errors**: one structure everywhere, `{code, message, retryable, retry_after_ms?}`, with stable snake_case codes.
- **Size**: 256 KiB maximum per frame. History pages and snapshots are split by encoded size; snapshots arrive as `snapshot_begin` / chunks / `snapshot_end` and are applied atomically.
- **Sync model**, with no permanent event log (decision 020):
  - **Messages** use the existing per-conversation `seq`; clients catch up with `history` by seq.
  - **Other state** is fully re-sent in a snapshot on every connect (Phase 1 scale, decision 012).
  - **Versions**: each independently changing piece of state (community, conversation, participant, membership, role, read state, user) is its own entity with its own key and a version allocated under its row lock, so versions of one entity follow commit order. Removals are soft deletes with a version; clients keep tombstones until the next snapshot.
  - **Snapshot race**: subscribe first, then build the snapshot; buffered **and live** events are filtered by PostgreSQL transaction visibility (`pg_current_snapshot()` vs. each event's top-level `xid8`) until the next snapshot, so a late-published event the snapshot already reflects is dropped. The global sequence is not a watermark.
  - **Gaps**: a full outbound queue (1,024 events or 4 MiB) triggers a server-driven resnapshot; a defined state machine covers requests and events during recovery.
- **Authorization at write time**: every event, snapshot chunk, history page and dedup replay is checked immediately before it is handed to the transport, against an in-process access registry. Registry entries are never removed, so every party locks the same entry per account. Permission changes lock every affected account's entry (created if absent, so concurrent connects wait) in a fixed order and mark them stale before commit, then commit and recompute; an entry stays stale, blocking private delivery, until an authoritative refresh, even if the change is cancelled mid-way; transport hand-offs have a 2 s deadline, so a stalled client cannot block a permission change. Failure to refresh access fails closed. Bytes already sent are not retracted.
- **Idempotency**: client UUIDv7 `request_id` on every request; mutating requests are deduplicated per account for 24 hours in a `request_dedup` table written in the same transaction, owned by the request layer. Clients auto-retry for at most 1 hour, then resolve the outcome only through a `request_status` lookup by `request_id`: sent only when the server reports `completed`, otherwise "Delivery unknown" ("Not sent" only for requests never transmitted).
- **Transport independence**: same logical messages over WebTransport and WSS; framing per transport in DESIGN.md. Choosing the transport is spec 004's job.

Out of scope: binary encoding, a persistent per-account change log, offline edits, multi-process event fan-out, E2EE payloads (keep `body` an opaque-capable field, decision 014).

## Plan

- [ ] Add decision 027 to docs/decisions.md (done in this spec PR)
- [ ] Replace v1 types in `chat-core` with the v2 envelope, errors and message catalog
- [ ] Schema: `version`/`deleted_at` on synced entities, `entity_version_seq`, `request_dedup`; drop v1's per-message request-id column
- [ ] Server: handshake (002 ticket), chunked snapshot with xid visibility filter (buffered and live), access registry, byte-aware history, event fan-out with access set and backpressure, resync state machine
- [ ] Request layer owns transactions; `messaging` functions accept an open transaction
- [ ] Client core: staged snapshot apply, versions and tombstones, seq gap filling, reconnect with backoff, 1-hour retry window, `request_status` reconciliation, "Delivery unknown" / never-transmitted "Not sent" states
- [ ] Migrate the existing `#general` flow to v2 and remove v1
- [ ] Update docs/architecture.md: describe v2 and record the dedup/append transactional dependency (decision 013)

Implementation slice order: (1) envelope, handshake, errors, limits → (2) snapshot, versions, visibility filter → (3) byte-aware history → (4) dedup, `request_status`, client retry → (5) backpressure and resync → (6) access registry. **Hard gate**: slice 6 (access registry) merges before, or together with, the first spec 005/006 change that can shrink an access set. For determinism tests, expose one `cfg(test)` fault-injection trait with named points (`after_entries_obtained`, `before_commit`, `mid_commit`, `after_commit_before_recompute`, `reconcile_before_lock`) rather than per-test ad-hoc hooks.

## Test

- [ ] Handshake: follows the canonical 8-step order (002 DESIGN); no overlapping version gives `unsupported_version` without redeeming the ticket; a bad ticket gives `invalid_ticket` and closes; a revocation racing between connection registration and session validation still closes the connection
- [ ] A send retried with the same `request_id` returns the original `ack` and stores one message; two concurrent sends with the same id store one message; the same id with a different body, type or target gives `idempotency_conflict`; a detached commit-and-publish survives connection drop / handler cancellation between `COMMIT` and publish, and an unknown `COMMIT` outcome triggers audience resnapshot
- [ ] A change committed while a snapshot is being built is applied exactly once, and the client ends at the server's state; snapshot transaction isolation is asserted as `repeatable read`
- [ ] An entity deleted during snapshot construction does not reappear; reordered upsert/removal events for one entity end in the removal
- [ ] An upsert whose publication is delayed until after `snapshot_end`, with a later deletion reflected in the snapshot, is dropped and the entity stays deleted
- [ ] The Rust visibility check matches `pg_visible_in_snapshot()` on generated cases
- [ ] A read marker or membership updated independently, delivered reordered with a conversation or community update, ends at the server's state for both
- [ ] A history page of 100 maximum-size messages is split under 256 KiB with contiguous seq ranges; a snapshot larger than one chunk arrives in several chunks; an interrupted snapshot leaves the previous client state unchanged
- [ ] A slow consumer gets `resync_required` and a fresh snapshot instead of silently losing events; a second overflow within 60 s closes with `slow_consumer`
- [ ] Requests sent during a resnapshot are answered, and the client ends consistent
- [ ] Access changes (gain or loss) trigger a server-driven resnapshot for affected live connections (not counting toward `slow_consumer`) with no synthesized removal events; after losing access, queued events for that conversation are not delivered, a snapshot built during the change is rebuilt, and a dedup replay or `request_status` returns `forbidden`
- [ ] With the access recompute artificially delayed, no event, history page or chunk for the lost conversation is written after the change commits; access revoked between two snapshot chunks yields `snapshot_aborted` and no further chunks for it
- [ ] If the access recompute fails, private writes for that account stop and its connections close with retryable `internal`
- [ ] Cancellation: a revocation whose handler is cancelled (deterministic test hook) after `COMMIT` succeeds but before recompute, and separately one cancelled mid-`COMMIT`, delivers no data for the revoked conversation; the entry stays stale until reconciliation, which then clears it with the post-change access set and triggers resnapshot if access changed. A change cancelled before step 4 leaves the entry not stale and access unchanged; a dropped transaction's row locks are released so reconciliation completes
- [ ] An account connecting for the first time, and an account reconnecting right after its last disconnect, each racing a revocation of its access, never receives data for the revoked conversation after the revocation commits (coordinated with test hooks, not timing)
- [ ] Entry identity: a revocation paused after it has obtained its entries (step 2) while the account's last connection disconnects and a new connection opens, then resumed, leaves the new connection unable to receive data for the revoked conversation (deterministic test hooks); the account's entry is the same object before and after the reconnect
- [ ] Two permission changes affecting overlapping accounts in opposite orders complete without deadlock
- [ ] Overlapping invalidation: a change in community A that affects an account is cancelled mid-`COMMIT`; a change in community B affecting the same account then rolls back and retries instead of clearing `stale`; no data A revoked is delivered; an older reconciliation never clears a newer stale generation (deterministic test hooks)
- [ ] With a writer stalled on WebTransport flow control, and separately on a full WSS send buffer, a concurrent revocation commits within 4 s and the stalled connection closes with `slow_consumer`
- [ ] A send unacknowledged for over 1 hour is not auto-retried; `request_status` marks it sent only on `completed`; `not_found` shows "Delivery unknown"; a send never handed to a transport shows "Not sent"; two identical message bodies are never used to infer delivery
- [ ] Drop the connection mid-stream, restart the server, and send duplicate or reordered requests; the client state matches the database afterwards
- [ ] The same suite passes over WSS and WebTransport (once 004 lands)
