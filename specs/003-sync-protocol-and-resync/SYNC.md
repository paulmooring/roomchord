# 003 Sync: Consistency, Authorization and Recovery

Parent: [README](./README.md) · Decision 027 · Wire format: [DESIGN.md](./DESIGN.md)

## Versions (non-message entities)

- **Entity keys**: each independently changing piece of state is its own entity with its own key and version. Nothing nests one entity's state under another's version.

  | Entity | Key | Holds | Audience |
  | --- | --- | --- | --- |
  | `community` | `community_id` | name, settings | `community_id` |
  | `conversation` | `conversation_id` | kind, community, parent, name, `last_seq` | `conversation_id` |
  | `participant` | `(conversation_id, account_id)` | participation in a `dm` / `group_dm` conversation (absent for channels and threads) | `conversation_id` |
  | `membership` | `(community_id, account_id)` | the account's roles in that community | `community_id` |
  | `role` | `role_id` | name, permissions | `community_id` |
  | `role_scope` | `role_scope_id` | community_id, role_id, scope_type, scope_id, permissions[] | active community members |
  | `join_request` | `join_request_id` | community_id, account_id, username, display_name, status, created_at, reviewed_at? | applicant or current approve_members holder |
  | `read_state` | `(conversation_id, account_id)` | `read_seq` | owning `account_id` with conversation visibility |
  | `user` | `account_id` | display name, other public profile fields | accounts sharing a community or DM/group-DM with `account_id` (plus `account_id` itself) |

  `last_seq` changes with every message and is not versioned: within one snapshot's lifetime, the client takes the maximum it has seen (from the snapshot, `message_created` or history).
- Every synced entity row above has `version bigint` and `deleted_at timestamptz NULL`. Removal is a soft delete: set `deleted_at` and a new version. Re-adding the same key (for example a membership) clears `deleted_at` with a new version.
- **Allocation under the row lock**: a mutating transaction runs at `READ COMMITTED`, first locks the row (`SELECT … FOR UPDATE`, or `INSERT … ON CONFLICT … DO UPDATE` for upserts), then sets `version = nextval('entity_version_seq')`. `entity_version_seq` is defined with `CACHE 1`, and `DO UPDATE` must call `nextval('entity_version_seq')` in its `SET` clause (never `EXCLUDED.version`, which evaluates before the row lock is acquired). Two writes to the same entity therefore get versions in their commit order. Across different entities the sequence gives no ordering guarantee, and nothing relies on one.
- Soft-deleted rows are purged after 30 days. Snapshots and events never expose rows the account cannot see (below).
- **Client**: keeps the highest known version per entity, **including removed entities** (a tombstone map for the life of the current snapshot). An upsert or removal is applied only if its version is higher than the known one. Applying a snapshot replaces the entity state and clears the tombstone map.
- `message_created` uses seq, not versions. If a later spec adds message edits or deletes, those events carry the message row's `version` and follow these rules. PostgreSQL `synchronous_commit` must remain `on` (decision 015).

### Extending the entity set

Later specs may add entity types. Each new type must:

1. Add a row to the entity table above (entity, key, holds, audience).
2. Allocate `version` and soft-delete `deleted_at` under the row lock using `entity_version_seq`.
3. Add an optional list to `snapshot_chunk` and `<type>_upserted` / `<type>_removed` event kinds.
4. Declare its audience in the authorization check below.
5. Use the permission-changing transaction if modifying it can change any account's access.

Within protocol version 2, clients ignore unknown snapshot lists, unknown event `kind` values and unknown fields (`#[serde(other)]` catch-all, no `deny_unknown_fields`), and ignore and log an unknown top-level `type` from the server. A change that older clients cannot safely ignore requires a new protocol version.

## Snapshot watermark (subscribe-before-snapshot)

The global sequence is not a commit-order watermark, so the server uses PostgreSQL's transaction visibility instead.

1. Every mutating transaction records `pg_current_xact_id()` and attaches that `xid` to the events it publishes. Events are published to the in-process bus only after commit (as in v1).
2. When a snapshot starts, the connection subscribes to the bus for its account's audience and buffers events.
3. The snapshot runs in a `REPEATABLE READ READ ONLY` transaction and selects `pg_current_snapshot()::text`; because `REPEATABLE READ` binds every statement in the transaction to the same snapshot, the content queries see exactly that snapshot (a test asserts `SHOW transaction_isolation` is `repeatable read`).
4. After `snapshot_end`, the server flushes the buffer through the **visibility filter**: an event is dropped if its `xid` is visible in the snapshot, because the snapshot already reflects it.
5. Then the connection switches to live delivery **and keeps the same filter for live events**. Publication happens after commit and can be delayed arbitrarily, so an event from a transaction the snapshot already reflects can arrive after `snapshot_end`. The filter stays in force until the next successful snapshot replaces it; an aborted snapshot keeps the previous filter.

Why this closes the late-publication race: an upsert that commits, is published late, and is followed by a deletion the snapshot reflects is itself visible in that snapshot, so the filter drops it whether it arrives before or after `snapshot_end`. Events from transactions **not** visible in the snapshot committed after it was taken and are delivered; the per-entity versions and the client's tombstones order them among themselves.

**`xid8` rules** (the implementation must follow these exactly):

- Events carry the **top-level** transaction id from `pg_current_xact_id()` (`xid8`, 64-bit, never wraps). Call it in the mutating transaction itself, never inside a savepoint-specific helper; events from a rolled-back savepoint are never published.
- `pg_current_snapshot()` returns `xmin:xmax:xip_list`. An event's `xid` is visible when `xid < xmin`, or `xid < xmax` and `xid` is not in `xip_list`. This matches `pg_visible_in_snapshot()`; a unit test compares the Rust function with PostgreSQL's on generated cases.
- The filter is just the snapshot value (a few integers and the in-progress list), so keeping it for the life of a connection costs little.

## Authorization at delivery time

Access is checked when data is **written to the connection**, not when it is queued or built (decision 014). Client-side staging is for consistency only; it is never relied on for confidentiality.

**The authorization boundary** is the point where the connection's writer task(s) (one for a WSS socket; one or per-stream on WebTransport, each enforcing the 2 s hand-off deadline and tracked for abort on stall) hand bytes to the transport (a WebTransport stream write or a WSS frame). Every outbound item that contains private data passes the check immediately before that hand-off, under the same lock described below:

| Outbound item | Checked against |
| --- | --- |
| Event | its audience per the entity table (conversation id, community id, owning `account_id` for `read_state`, or for `user` the user's own `account_id` plus current community and DM/group-DM ids — matching if the connection is that account or its `AccessState` intersects them) |
| Snapshot chunk | every entity in the chunk |
| History page | the conversation |
| Dedup replay response | the request's target |

Items that fail are not written: events are dropped silently, a history or dedup reply becomes `forbidden`, a snapshot is aborted (below). Access changes are delivered only by resnapshot (below); no removal events are synthesized or exempted from the access check. Bytes already handed to the transport before a change took effect are treated as disclosed; the spec does not claim to retract them.

**Access registry (a real barrier, not a notification)**. Phase 1 is one server process (decision 012), so access state is held in an in-process registry: a map from `account_id` to an entry holding that account's `AccessState` (visible conversation and community ids, `access_epoch`, and an `initialized` flag) behind a read/write lock (`tokio::sync::RwLock`, which queues new readers behind a waiting writer).

*Entry lifecycle (stable identity).* An account's entry is created once and **never removed or replaced** for the life of the process. Every party that synchronizes on an account (connections, writers, permission changes) therefore always finds the same lock object, so there is no window in which a lookup can return an entry that is later swapped out. A registry mutex guards only get-or-create on the map; it is never held across a database call, a transport write or an entry lock wait.

- **Connect**: under the registry mutex, get or create the account's entry; release the mutex. Increment the entry's connection count. Then take the entry's **write lock**, and if it is not `initialized`, read access from PostgreSQL, set it, mark it `initialized`, and release. A permission change holding that lock makes initialization wait until after it commits, so a new connection can never start from pre-change permissions.
- **Last disconnect**: decrement the connection count. If it reached zero, take the entry's write lock (bounded like any other wait), and if the count is still zero, clear the access set and mark the entry uninitialized, then release. The entry itself stays in the map. Clearing is a memory optimization only; correctness does not depend on it, because a later connect re-initializes under the write lock.
- **Memory bound**: a retained uninitialized entry is a lock, a counter and a flag (well under 1 KiB). Entries exist only for accounts that connected or were affected by a permission change since process start, which is bounded by the instance's account count (hundreds to low thousands for Phase 1, decision 012). No pinning, reference counting or cleanup-on-rollback is needed. If a later phase needs eviction, it must add pinning: an entry may be removed only with zero connections **and** zero outstanding permission-operation pins, and the spec adding eviction must say so.

*Permission-changing transaction* (memberships, roles, permissions, DM/group-DM participants):

1. Take every database row lock the change needs (spec 005/006 define them, starting with the **scope row** `FOR NO KEY UPDATE` — the community row, or for DM/group-DM participant changes the conversation row — which serializes changes per scope), then compute the affected account set inside the transaction.
2. Under the registry mutex, get or create an entry for **every** affected account, connected or not (a disconnected account's entry stays uninitialized). Release the mutex. Because entries are never removed, the entries obtained here are the ones every later connect for those accounts will lock.
3. Take those entries' write locks in **ascending `account_id` order**. If any of them is already **stale** (another change's outcome is unresolved), roll back, release every lock, wait for that entry's reconciliation, then retry the change from step 1 (at most 3 attempts, then retryable `internal`). It never waits for reconciliation while holding database or entry locks. After step 3 the transaction takes no further database locks; only `COMMIT` remains. Lock order is therefore always: database row locks, then registry mutex (released), then entry write locks by `account_id`. Nothing takes the registry mutex while holding an entry lock.
4. While holding every write lock and **before sending `COMMIT`**, mark each affected entry **stale**, increment its `stale_generation`, and record on it that generation and the change's reconciliation keys (the scope row key from step 1). From this point the entry stays stale until an authoritative refresh clears it; nothing else clears it.
5. Commit, recompute each initialized entry from PostgreSQL (uninitialized ones stay uninitialized and are computed by their next connection), increment `access_epoch` if the access set changed, clear `stale` on each, then release the locks.
6. After clearing `stale`, every live connection of an account whose access set changed enters `Snapshotting` (server-driven; does not count toward the `slow_consumer` rule). Access changes are delivered **only** by snapshot; no events are synthesized for them.

If the change ends any other way after step 4 (rollback, commit error, timeout, or the task failing, including mid-`COMMIT` with an unknown outcome), the entries **stay stale** when the guards drop. A change that ends before step 4 marked nothing and needs no cleanup.

*Stale state and reconciliation.* A stale entry fails closed:

- Writers check `stale` under the read lock. If set, they release the read lock without writing a private item and wait for the entry's refresh notification, then re-check. Held items still count toward the outbound queue limits, so a long stall ends in `resync_required` or `slow_consumer`, never in an unauthorized write.
- Recovery does not depend on the cancelled future. The guard that holds the write locks owns a drop handler that, if the change did not reach the end of step 5, hands the affected entries to a **registry-owned reconciliation task** (spawned, not part of the request). That task, for each recorded key, first takes the same database row lock from step 1 (`SELECT … FOR NO KEY UPDATE` on the scope row, with `lock_timeout` set) in a new transaction. This waits until the original transaction has actually committed or aborted, so the outcome is final. It then takes the entry's write lock and, only if the entry's `stale_generation` still equals the one it was handed, recomputes from PostgreSQL (a fresh statement under `READ COMMITTED`, so it sees the finished outcome) if initialized, increments `access_epoch` if the access set changed, and clears `stale`; otherwise it leaves the entry to the newer change. It then releases the write lock, ends its transaction, and if the access set changed, puts the account's live connections into `Snapshotting` (server-driven; does not count toward `slow_consumer`).
- Pool connections set `idle_in_transaction_session_timeout` (~10 s) so a dropped transaction cannot hold row locks indefinitely; reconciliation sets `lock_timeout` so it retries cleanly rather than blocking indefinitely.
- Connecting to a stale entry runs the same reconciliation (without holding the entry lock while it takes the database row lock, preserving lock order) before initialization, so a new connection never reads permissions while the outcome is unknown. Reconciliation is idempotent; concurrent runs for one entry are harmless.
- If reconciliation fails (database unavailable), the entry stays stale: it retries for 5 s, then closes the account's connections with retryable `internal`, and later connects for that account fail with retryable `internal` until a reconciliation succeeds.

*Writers* take the entry's **read lock** for the check plus hand-off of each item. Any write that starts after a change committed therefore sees the new access set; a write that finished before it was authorized at that moment.

*Bounded waiting.* A permission change never waits indefinitely on a client:

- Each transport hand-off (a WebTransport stream write, which can stall on QUIC flow control, or a WSS frame write, which can stall on a full TCP send buffer) runs under a **2 s deadline**. On expiry the write future is dropped, which releases the read lock, and the connection is closed with `slow_consumer`.
- A permission change waits at most **3 s** for an entry's write lock. If it is still held, the registry aborts that account's writer tasks (dropping their in-flight writes and lock guards) and closes those connections with `slow_consumer`, then takes the lock. If the lock still cannot be taken within 1 s more, the transaction rolls back with retryable `internal`; it never commits without holding every affected lock.
- Aborting a writer task is a request, not proof that its lock is released: the change proceeds only once it has actually acquired the write lock. Closing an aborted or timed-out connection must not depend on delivering the `slow_consumer` frame; it is sent best effort and the transport is then closed regardless.
- The 4 s figure (3 s wait plus 1 s after abort) applies per contended entry. A change affecting many accounts acquires locks sequentially, so its worst case is not bounded by 4 s in total; it is bounded by 4 s per entry whose writer is stalled.

*Failure.* If the recompute in step 5 fails, the entry is already stale (step 4) and is handed to the reconciliation task above; private writes stay blocked until it succeeds or the connections are closed.

*Out-of-process changes.* Phase 1 has no such path (the operator CLI does not edit memberships or permissions). Any later one must `NOTIFY access_changed` in its transaction; on receipt, and whenever the listener reconnects, the server marks the affected (or, after reconnect, all) entries stale, recomputes them, and puts live connections of accounts whose access set changed into `Snapshotting`. That path is fail-closed but not a hard barrier, and the spec adding it must say so.

**Snapshots**: record `access_epoch` **before** the snapshot transaction begins. Content is read in one transaction, then each chunk is checked at write time. If `access_epoch` has already changed before `snapshot_begin` is sent, rebuild immediately; if it differs at any chunk hand-off or at `snapshot_end`, the writer stops, sends `snapshot_aborted {snapshot_id}`, and rebuilds (at most 3 attempts, then close with retryable `internal`). The client discards staged chunks on `snapshot_aborted` or a new `snapshot_begin`.

**History** is authorized when queried and again at write time. **Dedup replays** re-check the target at write time; if access was lost the reply is `forbidden`, not the stored response.

Spec 005 defines the permission rules; this spec only defines where they are enforced.

## Backpressure and rate limits

- Each connection has a bounded outbound event queue: 1,024 events **or** 4 MiB of encoded data, whichever comes first. Starting values, configurable as `sync.max_queue_events` / `sync.max_queue_bytes`; spec 004's Test list validates them under load.
- On overflow the server discards the queue and enters resync (below), sending `event {kind: "resync_required"}` first. A second overflow within 60 s closes the connection with `slow_consumer`.
- A lagging in-process event-bus receiver (for example `tokio::sync::broadcast::error::RecvError::Lagged`) is treated as an outbound-queue overflow (`resync_required`, counting toward the `slow_consumer` rule).
- **Request rate (Phase 1)**: per account, mutating requests use a token bucket (default 10/s, burst 30); `resnapshot` is limited to at most 1 per 10 s per connection. Excess requests get `rate_limited` with `retry_after_ms`. Values are configurable.

## Resync state machine

Per connection, server side:

| State | Events | Requests |
| --- | --- | --- |
| `Snapshotting` (after `welcome`, overflow, access change, unknown commit outcome, or a `resnapshot` request) | Buffered; none sent until `snapshot_end` | Accepted and answered normally |
| `Live` | Sent, filtered by the access set | Accepted |

- **Entering `Snapshotting`**: discard the outbound queue, start a fresh buffer (same limits), build and send the snapshot, flush buffered events through the watermark filter, enter `Live`. Server-driven entry for an access change or unknown commit outcome does not count toward the `slow_consumer` rule; overflow of the fresh buffer still counts toward `slow_consumer`.
- A `resnapshot` request while already `Snapshotting` is answered with `resnapshot_started` and does not start a second snapshot.
- Responses to requests are not events: they are never buffered or dropped by resync. Their side effects reach the client either through the snapshot or a later event; the version and seq rules make double application harmless.

Client side:

- After `resync_required` or `snapshot_begin`, stage chunks and hold incoming events until `snapshot_end`, then apply the snapshot, then the events that follow.
- **History catch-up**: for every cached conversation where `snapshot.last_seq > cached_last_seq`, fetch `history after_seq` pages until `has_more` is false. If the gap is over 500 messages, drop that conversation's cache and load the latest page instead. If `snapshot.last_seq < cached_last_seq` (for example after a backup restore), drop that conversation's cache and load the latest page instead. The `last_seq` max rule applies only within one snapshot's lifetime.
- **Message events**: apply only if `seq == cached_last_seq + 1`. If it is further ahead, hold it, fill the gap with `history after_seq`, then apply. If the conversation is not cached, only update `last_seq`.
- **Reconnect** (exponential backoff 0.5 s → 30 s with jitter): new connect ticket, `hello`, then the same steps as above.

## Idempotency

- **Store**: table `request_dedup (account_id, request_id, request_type, payload_hash, response_json NULL, created_at)`, primary key `(account_id, request_id)`. Rows older than 24 h are deleted hourly. It is owned by the request layer.
- **Canonical payload hash**: SHA-256 over the request re-serialized from its typed Rust struct with `serde_json` (fixed field order, no whitespace), with `request_id` removed and the request `type` and target ids included. The same id reused for a different operation or target therefore conflicts. Mutating request structs must not contain unordered maps (`HashMap`; use `BTreeMap` or fixed fields) and must omit unset optional fields (`skip_serializing_if`) so newly added optional fields do not change hashes across deploys.
- **Transaction owner**: the request handler owns the transaction. Steps 1–4 run at `READ COMMITTED` inside a task spawned per mutating request, detached from the connection's request future, so a disconnect or stream reset cannot cancel between `COMMIT` and publish. The 30 s limit is enforced inside PostgreSQL (`SET LOCAL statement_timeout`, plus `transaction_timeout` on PostgreSQL ≥ 17), not by dropping the task future:
  1. `BEGIN` (`READ COMMITTED`); `INSERT INTO request_dedup … ON CONFLICT DO NOTHING RETURNING`.
  2. If nothing was inserted, read the existing row. PostgreSQL makes a concurrent duplicate wait on the unique index until the first transaction finishes, so under `READ COMMITTED` the row is final when read. Same hash: re-check authorization, return `response_json`. Different hash or type: `idempotency_conflict`. Roll back.
  3. Otherwise call the domain function with the open transaction (for example `messaging::append_message(&mut tx, …)`). Domain functions take a transaction or connection and never begin or commit their own when called this way.
  4. Store `response_json`, `COMMIT`, then publish events. If `COMMIT`'s outcome is unknown (for example the database connection drops during `COMMIT`), the server puts every live connection whose access set includes the request's audience into `Snapshotting` (server-driven; does not count toward `slow_consumer`).
- **Boundary (decision 013)**: request-layer SQL touches only `request_dedup`; message tables are written only by the messaging module. v1's per-message request-id column and its unique index are removed. The atomicity of dedup plus append is a documented transactional dependency: a future message store outside PostgreSQL must provide an idempotent append keyed by `(account_id, request_id)` or an equivalent outbox. docs/architecture.md records this.

## Client retry and uncertain delivery

- Unacknowledged mutating requests are kept **in memory** and retried with the same `request_id` after reconnect, **only while less than 1 hour has passed since the first attempt**. Elapsed time uses a clock that advances during suspend (`CLOCK_BOOTTIME` on Linux; in the browser, also compare `Date.now()`); stop auto-retry if either clock exceeds 1 hour. This stays well inside the 24-hour dedup retention.
- **Server deadline**: a mutating request's transaction has a 30 s timeout (enforced in PostgreSQL with `SET LOCAL statement_timeout`, plus `transaction_timeout` on PostgreSQL ≥ 17, never by cancelling the commit-and-publish task). This bounds server work only; it does **not** bound when a delayed request starts, so the client never treats an absent dedup row as proof of non-delivery.
- **Authoritative lookup**: a read-only request `request_status {request_ids[]}` (at most 100 ids) returns, per id, `completed` with the stored response, `forbidden` (access to the target was lost), or `not_found`. It reads only the caller's own `request_dedup` rows and re-checks access like a dedup replay. Only `completed` is authoritative.
- After the 1-hour window, the client sends `request_status` for the pending ids once connected:
  - `completed` → mark the message sent, using the stored `ack`.
  - Anything else (`not_found`, `forbidden`, no connection yet, lookup failed) → show **"Delivery unknown"**, with "Send again" (a new `request_id`) that warns it may create a duplicate.
  - **"Not sent"** is shown only for a request the client never handed to any transport (for example, composed while offline the whole time), since then no server can execute it.
  - The client never infers the outcome by comparing message bodies, because two real messages can be identical. A definitive server-side "not sent" would need a mechanism that refuses later execution of a request ID; that is out of scope for Phase 1.
- **Restart**: the pending queue is memory-only in Phase 1, so a client restart loses unacknowledged sends; the client makes no recovery claim for them. Any that committed appear through history. Persisting pending requests is out of scope.
