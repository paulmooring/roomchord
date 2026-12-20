# 003 Sync: Consistency, Authorization and Recovery

Parent: [README](./README.md) · Decision 027 · Wire format: [DESIGN.md](./DESIGN.md)

## Versions (non-message entities)

- Every synced non-message entity row (communities, conversations, memberships, roles, read state) has `version bigint` and `deleted_at timestamptz NULL`. Removal is a soft delete: set `deleted_at` and a new version. Re-adding the same key (for example a membership) clears `deleted_at` with a new version.
- **Allocation under the row lock**: a mutating transaction first locks the row (`SELECT … FOR UPDATE`, or `INSERT … ON CONFLICT … DO UPDATE` for upserts), then sets `version = nextval('entity_version_seq')`. Two writes to the same entity therefore get versions in their commit order. Across different entities the sequence gives no ordering guarantee, and nothing relies on one.
- Soft-deleted rows are purged after 30 days. Snapshots and events never expose rows the account cannot see (below).
- **Client**: keeps the highest known version per entity, **including removed entities** (a tombstone map for the life of the current snapshot). An upsert or removal is applied only if its version is higher than the known one. Applying a snapshot replaces the entity state and clears the tombstone map.
- `message_created` uses seq, not versions. If a later spec adds message edits or deletes, those events carry the message row's `version` and follow these rules.

## Snapshot watermark (subscribe-before-snapshot)

The global sequence is not a commit-order watermark, so the server uses PostgreSQL's transaction visibility instead.

1. Every mutating transaction records `pg_current_xact_id()` and attaches that `xid` to the events it publishes. Events are published to the in-process bus only after commit (as in v1).
2. When a snapshot starts, the connection subscribes to the bus for its account's audience and buffers events.
3. The snapshot transaction's first statement is `SELECT pg_current_snapshot()`; the content queries follow in the same `REPEATABLE READ` transaction, so they see exactly that snapshot.
4. After `snapshot_end`, the server sends each buffered event **only if its `xid` is not visible in that snapshot** (`xid >= xmax`, or `xid` in `xip`; implemented in Rust, matching `pg_visible_in_snapshot`). Events already reflected in the snapshot are dropped server-side, so a stale upsert can never resurrect an entity the snapshot shows as deleted.
5. Then the connection switches to live delivery.

## Authorization at delivery time

Access checks happen when an event is **sent**, not when it is queued (decision 014).

- Each connection holds an **access set**: the conversation and community ids the account may currently see, plus an `access_epoch` counter.
- Any committed change to the account's memberships, roles or permissions publishes `access_changed {account_id}` on a **priority control channel**, separate from the event queue. On receipt the connection stops sending, reloads its access set from PostgreSQL, bumps `access_epoch`, then resumes.
- Before writing each event, the writer checks its audience (conversation or community id) against the current access set and silently drops events the account can no longer see. Removal events for the lost access (`conversation_removed`, `membership_removed`) are always delivered.
- **Snapshot under construction**: the connection records `access_epoch` when the snapshot starts. If it changed before `snapshot_end` is sent, the server discards the built snapshot and rebuilds (at most 3 attempts, then closes with retryable `internal`). Chunks already sent are superseded by a new `snapshot_begin`, which the client treats as discard-and-restart.
- **History** checks access per request. **Dedup replays** re-check authorization for the request's target before returning a cached response; if access was lost, the reply is `forbidden`, not the stored response.
- Spec 005 defines the permission rules; this spec only defines where they are enforced.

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

- Unacknowledged mutating requests are kept in memory and retried with the same `request_id` after reconnect, **only while less than 1 hour has passed since the first attempt** (client monotonic clock). This stays well inside the 24-hour dedup retention.
- After 1 hour without an ack, or after a client restart (the queue is memory-only), the message is shown as **"Not sent"** with a "Send again" action. "Send again" uses a new `request_id`; the user accepts the small chance of a duplicate if the original actually landed. Before showing "Not sent", the client checks history after reconnect: if its own message with the same body appears after the send time, it marks the message sent instead.
