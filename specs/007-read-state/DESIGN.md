# 007 Design: Read State and Unread Indicators

Parent: [README](./README.md) · Decision 031 · Conversations: [006 DESIGN](../006-channels-dms-and-threads/DESIGN.md) · Sync protocol: [003 DESIGN](../003-sync-protocol-and-resync/DESIGN.md)

## Overview

Users need accurate unread indicators across channels, DMs, group DMs, and threads, kept consistent across multiple devices and reconnects. Notifications, push, and `@mentions` remain out of scope for Phase 1.

## Schema

- **`read_states` table:**
  - `account_id uuid NOT NULL REFERENCES accounts(id) ON DELETE CASCADE`
  - `conversation_id uuid NOT NULL REFERENCES conversations(id) ON DELETE CASCADE`
  - `read_seq bigint NOT NULL CHECK (read_seq >= 0)`
  - `version bigint NOT NULL DEFAULT nextval('entity_version_seq')`
  - `PRIMARY KEY (account_id, conversation_id)`
- **Boundary discipline (decision 013):** `read_states` holds only sequence integers (`read_seq`) and has no foreign key into `messages` or `message_sequences`. Clamping against `last_seq` queries the messaging module's boundary function.

## Server write semantics

### `mark_read` request (protocol v2)

- **Wire shape:** `mark_read {request_id, conversation_id, read_seq}` → response `read_state_updated {request_id, conversation_id, read_seq, version}`. The reply echoes the request ID as in Spec 003. Live updates use the existing `event` envelope with kind `read_state_upserted`, entity type `read_state`, composite key `{account_id, conversation_id}`, and versioned data `{conversation_id, read_seq, version}`.
- **Authorization:** Caller must have read access to `conversation_id` (direct `visible_conversation_ids` check for top-level conversations, or via `parent_id` for threads). Reject inaccessible or deleted conversations with `forbidden` / `not_found`.
- **Bypasses `request_dedup`:** Because `mark_read` is monotonic and naturally idempotent, it does not write to `003`'s `request_dedup` table (preventing dedup-table churn and mutating rate-limit contention while switching channels). Apply a lightweight per-connection rate limit (20/s, burst 40) to bound DB writes.
- **Clamping and monotonic upsert:**
  1. Read `last_seq` for `conversation_id` via the messaging module (`0` if empty).
  2. Compute `effective_seq = requested_read_seq.clamp(0, last_seq)` — prevents a malicious or buggy client from setting `read_seq = i64::MAX` and permanently suppressing future unreads.
  3. Execute a single conditional upsert:
     ```sql
     INSERT INTO read_states (account_id, conversation_id, read_seq)
     VALUES ($1, $2, $3)
     ON CONFLICT (account_id, conversation_id)
     DO UPDATE SET
       read_seq = GREATEST(read_states.read_seq, EXCLUDED.read_seq),
       version = nextval('entity_version_seq')
     WHERE read_states.read_seq < EXCLUDED.read_seq
     RETURNING read_seq, version
     ```
  4. If the row was inserted or updated (marker actually advanced), publish `read_state_upserted {conversation_id, read_seq, version}` to the bus with audience `[account_id]` only (private per-user state) so all of the user's other connected devices update live.
  5. If `WHERE` skipped the update (equal or backwards `read_seq`), fetch and return the existing `(read_seq, version)` without bumping `version` or emitting a bus event.

### Auto-advance on own sent messages

- Inside `send_message`, immediately after the messaging module persists the message and returns `new_seq`, execute the same monotonic upsert (`GREATEST(read_seq, new_seq)`) for the sender's `account_id` before committing.
- Publish `read_state_upserted` to the sender's other devices alongside `message_created` so posting a message on Device A never lights up an unread badge on Device B.

## Snapshot filtering and access loss

- On connect/resnapshot (`003`), populate `read_states[] {conversation_id, read_seq, version}` **filtered strictly** to conversations currently accessible to the account (top-level conversations in `visible_conversation_ids` plus non-deleted threads whose `parent_id` is in `visible_conversation_ids`).
- Losing access to a channel or leaving a group DM hides its `read_state` immediately at snapshot and live-delivery time without requiring synchronous row deletion. Hard-purged conversations cascade-delete their `read_states` rows (`ON DELETE CASCADE`). This is the read-state exception to Spec 003’s generic soft-delete rule: access-filtered replacement snapshots remove inaccessible state from the client, so read states require no individual tombstones or `deleted_at` column.

## Client core unread calculation and UI indicators

All unread computation lives in `chat-core` (no duplicated JS math, decision 025):

- **Per-conversation unread state:** For any accessible conversation `c`, missing `read_state` defaults to `read_seq = 0`:
  - `has_unread(c) = c.last_seq > read_seq(c)`
  - `unread_count(c) = max(0, c.last_seq - read_seq(c))`
  - Because soft-deleted messages (`006`) keep `seq` contiguous, `last_seq - read_seq` is an O(1) sequence delta (upper bound if some unread messages were deleted) requiring zero message-table scans.
- **Thread unread rollup:** For any parent conversation `p`:
  - `has_unread_threads(p) = any(t in threads_of(p) where t.last_seq > read_seq(t))`
  - Sidebar displays unread styling/count on individual channels, DMs, group DMs, and threads, plus a subtle thread-activity indicator on a parent channel when `has_unread_threads(p)` is true.
- **Client debounce:** While viewing a conversation at the latest message, debounce outbound `mark_read` calls by **500 ms** per conversation, coalescing rapid incoming messages, and flush immediately when switching away from a conversation. Apply the local `read_seq` optimistically in `chat-core` and reconcile on `read_state_updated` replies and `read_state_upserted` events (highest `version` wins per `003 SYNC`).

## Open for later phases

Mention/highlight unread counts, mute/notification-level settings per community or conversation, "mark as unread" (explicit backwards reset), "mark all as read" bulk endpoint.
