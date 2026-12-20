# 003 Sync: Consistency, Authorization and Recovery

Parent: [README](./README.md) · Decision 027 · Wire format: [DESIGN.md](./DESIGN.md)

## Versions (non-message entities)

- **Entity keys**: each independently changing piece of state is its own entity with its own key and version. Nothing nests one entity's state under another's version.

  | Entity | Key | Holds |
  | --- | --- | --- |
  | `community` | `community_id` | name, settings |
  | `conversation` | `conversation_id` | kind, parent, name, `last_seq` |
  | `membership` | `(community_id, account_id)` | the account's roles in that community |
  | `role` | `role_id` | name, permissions |
  | `read_state` | `(conversation_id, account_id)` | `read_seq` |
  | `user` | `account_id` | display name, other public profile fields |

  `last_seq` changes with every message and is not versioned: the client takes the maximum it has seen (from the snapshot, `message_created` or history).
- Every synced entity row above has `version bigint` and `deleted_at timestamptz NULL`. Removal is a soft delete: set `deleted_at` and a new version. Re-adding the same key (for example a membership) clears `deleted_at` with a new version.
- **Allocation under the row lock**: a mutating transaction first locks the row (`SELECT … FOR UPDATE`, or `INSERT … ON CONFLICT … DO UPDATE` for upserts), then sets `version = nextval('entity_version_seq')`. Two writes to the same entity therefore get versions in their commit order. Across different entities the sequence gives no ordering guarantee, and nothing relies on one.
- Soft-deleted rows are purged after 30 days. Snapshots and events never expose rows the account cannot see (below).
- **Client**: keeps the highest known version per entity, **including removed entities** (a tombstone map for the life of the current snapshot). An upsert or removal is applied only if its version is higher than the known one. Applying a snapshot replaces the entity state and clears the tombstone map.
- `message_created` uses seq, not versions. If a later spec adds message edits or deletes, those events carry the message row's `version` and follow these rules.

## Snapshot watermark (subscribe-before-snapshot)

The global sequence is not a commit-order watermark, so the server uses PostgreSQL's transaction visibility instead.

1. Every mutating transaction records `pg_current_xact_id()` and attaches that `xid` to the events it publishes. Events are published to the in-process bus only after commit (as in v1).
2. When a snapshot starts, the connection subscribes to the bus for its account's audience and buffers events.
3. The snapshot transaction's first statement is `SELECT pg_current_snapshot()`; the content queries follow in the same `REPEATABLE READ` transaction, so they see exactly that snapshot.
4. After `snapshot_end`, the server flushes the buffer through the **visibility filter**: an event is dropped if its `xid` is visible in the snapshot, because the snapshot already reflects it.
5. Then the connection switches to live delivery **and keeps the same filter for live events**. Publication happens after commit and can be delayed arbitrarily, so an event from a transaction the snapshot already reflects can arrive after `snapshot_end`. The filter stays in force until the next successful snapshot replaces it; an aborted snapshot keeps the previous filter.

Why this closes the late-publication race: an upsert that commits, is published late, and is followed by a deletion the snapshot reflects is itself visible in that snapshot, so the filter drops it whether it arrives before or after `snapshot_end`. Events from transactions **not** visible in the snapshot committed after it was taken and are delivered; the per-entity versions and the client's tombstones order them among themselves.

**`xid8` rules** (the implementation must follow these exactly):

- Events carry the **top-level** transaction id from `pg_current_xact_id()` (`xid8`, 64-bit, never wraps). Call it in the mutating transaction itself, never inside a savepoint-specific helper; events from a rolled-back savepoint are never published.
- `pg_current_snapshot()` returns `xmin:xmax:xip_list`. An event's `xid` is visible when `xid < xmin`, or `xid < xmax` and `xid` is not in `xip_list`. This matches `pg_visible_in_snapshot()`; a unit test compares the Rust function with PostgreSQL's on generated cases.
- The filter is just the snapshot value (a few integers and the in-progress list), so keeping it for the life of a connection costs little.

## Authorization at delivery time

Access is checked when data is **written to the connection**, not when it is queued or built (decision 014). Client-side staging is for consistency only; it is never relied on for confidentiality.

**The authorization boundary** is the point where the connection's single writer task hands bytes to the transport (a WebTransport stream write or a WSS frame). Every outbound item that contains private data passes the check immediately before that hand-off, under the same lock described below:

| Outbound item | Checked against |
| --- | --- |
| Event | its audience (conversation or community id) |
| Snapshot chunk | every entity in the chunk |
| History page | the conversation |
| Dedup replay response | the request's target |

Items that fail are not written: events are dropped silently, a history or dedup reply becomes `forbidden`, a snapshot is aborted (below). Removal events for the lost access (`conversation_removed`, `membership_removed`) are always delivered. Bytes already handed to the transport before a change took effect are treated as disclosed; the spec does not claim to retract them.

**Access registry (a real barrier, not a notification)**. Phase 1 is one server process (decision 012), so access state is held in an in-process registry with one `AccessState` per connected account: the set of visible conversation and community ids plus `access_epoch`, behind a read/write lock.

1. A transaction that changes memberships, roles or permissions takes the **write lock** of every affected account's `AccessState` before it commits, commits, recomputes those access sets from PostgreSQL, then releases the lock.
2. The writer task takes the **read lock** for the check plus hand-off of each item.
3. Consequently any write that starts after the change committed sees the new access set; a write that finished before it was authorized at that moment. There is no window where a committed change has not yet "reached" the writer.
4. Recomputing an access set reads PostgreSQL. If that read fails, the affected `AccessState` is marked **stale**: writers of private items for that account block (fail closed), the registry retries for 5 s, then closes the account's connections with retryable `internal`.
5. Changes from outside the server process: Phase 1 has no such path (the operator CLI does not edit memberships or permissions). Any later out-of-process path must `NOTIFY access_changed` in its transaction; on receipt, and whenever the listener reconnects, the server marks the affected (or, after reconnect, all) `AccessState`s stale and recomputes them. That path is fail-closed but not a hard barrier, and the spec adding it must say so.

**Snapshots**: content is read in one transaction, then each chunk is checked at write time. If `access_epoch` changes between `snapshot_begin` and `snapshot_end`, the writer stops, sends `snapshot_aborted {snapshot_id}`, and rebuilds (at most 3 attempts, then close with retryable `internal`). The client discards staged chunks on `snapshot_aborted` or a new `snapshot_begin`.

**History** is authorized when queried and again at write time. **Dedup replays** re-check the target at write time; if access was lost the reply is `forbidden`, not the stored response.

Spec 005 defines the permission rules; this spec only defines where they are enforced.

## Backpressure

- Each connection has a bounded outbound event queue: 1,024 events **or** 4 MiB of encoded data, whichever comes first. These are starting values, to be validated under load in spec 004's tests and adjusted there.
- On overflow the server discards the queue and enters resync (below), sending `event {kind: "resync_required"}` first. A second overflow within 60 s closes the connection with `slow_consumer`.

## Resync state machine

Per connection, server side:

| State | Events | Requests |
| --- | --- | --- |
| `Snapshotting` (after `welcome`, overflow, or a `resnapshot` request) | Buffered; none sent until `snapshot_end` | Accepted and answered normally |
| `Live` | Sent, filtered by the access set | Accepted |

- **Entering `Snapshotting`**: discard the outbound queue, start a fresh buffer (same limits), build and send the snapshot, flush buffered events through the watermark filter, enter `Live`. Overflow of the fresh buffer counts toward the `slow_consumer` rule.
- A `resnapshot` request while already `Snapshotting` is answered with `resnapshot_started` and does not start a second snapshot.
- Responses to requests are not events: they are never buffered or dropped by resync. Their side effects reach the client either through the snapshot or a later event; the version and seq rules make double application harmless.

Client side:

- After `resync_required` or `snapshot_begin`, stage chunks and hold incoming events until `snapshot_end`, then apply the snapshot, then the events that follow.
- **History catch-up**: for every cached conversation where `snapshot.last_seq > cached_last_seq`, fetch `history after_seq` pages until `has_more` is false. If the gap is over 500 messages, drop that conversation's cache and load the latest page instead.
- **Message events**: apply only if `seq == cached_last_seq + 1`. If it is further ahead, hold it, fill the gap with `history after_seq`, then apply. If the conversation is not cached, only update `last_seq`.
- **Reconnect** (exponential backoff 0.5 s → 30 s with jitter): new connect ticket, `hello`, then the same steps as above.

## Idempotency

- **Store**: table `request_dedup (account_id, request_id, request_type, payload_hash, response_json NULL, created_at)`, primary key `(account_id, request_id)`. Rows older than 24 h are deleted hourly. It is owned by the request layer.
- **Canonical payload hash**: SHA-256 over the request re-serialized from its typed Rust struct with `serde_json` (fixed field order, no whitespace), with `request_id` removed and the request `type` and target ids included. The same id reused for a different operation or target therefore conflicts.
- **Transaction owner**: the request handler owns the transaction:
  1. `BEGIN`; `INSERT INTO request_dedup … ON CONFLICT DO NOTHING RETURNING`.
  2. If nothing was inserted, read the existing row. PostgreSQL makes a concurrent duplicate wait on the unique index until the first transaction finishes, so the row is final when read. Same hash: re-check authorization, return `response_json`. Different hash or type: `idempotency_conflict`. Roll back.
  3. Otherwise call the domain function with the open transaction (for example `messaging::append_message(&mut tx, …)`). Domain functions take a transaction or connection and never begin or commit their own when called this way.
  4. Store `response_json`, `COMMIT`, then publish events.
- **Boundary (decision 013)**: request-layer SQL touches only `request_dedup`; message tables are written only by the messaging module. v1's per-message request-id column and its unique index are removed. The atomicity of dedup plus append is a documented transactional dependency: a future message store outside PostgreSQL must provide an idempotent append keyed by `(account_id, request_id)` or an equivalent outbox. docs/architecture.md records this.

## Client retry and uncertain delivery

- Unacknowledged mutating requests are kept **in memory** and retried with the same `request_id` after reconnect, **only while less than 1 hour has passed since the first attempt** (client monotonic clock). This stays well inside the 24-hour dedup retention.
- **Server deadline**: a mutating request's transaction has a 30 s timeout (`SET LOCAL statement_timeout` plus a handler deadline). After 30 s it has either committed, with its dedup row, or it never will.
- **Authoritative lookup**: a read-only request `request_status {request_ids[]}` (at most 100 ids) returns, per id, `completed` with the stored response or `not_found`. It reads only the caller's own `request_dedup` rows and re-checks access like a dedup replay.
- After the 1-hour window, the client sends `request_status` for the pending ids once connected:
  - `completed` → mark the message sent, using the stored `ack`.
  - `not_found`, the last attempt more than 60 s ago, and the first attempt less than 24 h ago → the request definitively did not commit: show **"Not sent"** with "Send again" (a new `request_id`).
  - Anything else (no connection yet, first attempt over 24 h ago, lookup failed) → show **"Delivery unknown"**, with "Send again" that warns it may create a duplicate. The client never infers the outcome by comparing message bodies, because two real messages can be identical.
- **Restart**: the pending queue is memory-only in Phase 1, so a client restart loses unacknowledged sends; the client makes no recovery claim for them. Any that committed appear through history. Persisting pending requests is out of scope.
