# 003 Design: Protocol v2 Wire Format

Parent: [README](./README.md) · Decision 027 · Consistency rules: [SYNC.md](./SYNC.md)

## Envelope and framing

Every message is a JSON object with a `type` field (Serde internally tagged, snake_case).

- **WSS** (`/chat`): one text frame carries one message. Responses are matched to requests by `request_id`, and events are interleaved on the same socket.
- **WebTransport** (spec 004): one long-lived bidirectional *control stream* carries `hello`/`welcome`, snapshots, events and session errors. Each request uses its own short-lived bidirectional stream: one request in, one response out, then the stream closes. Messages on a stream are length-prefixed (u32 big-endian byte length, then UTF-8 JSON).

## Size limits

| Limit | Value | Applies to |
| --- | --- | --- |
| `max_frame_bytes` | 256 KiB | Any single encoded message, both directions, both transports |
| `target_chunk_bytes` | 192 KiB | Server-built history pages and snapshot chunks (leaves headroom for the envelope) |
| Message body | 4,096 bytes | `send_message.body` (unchanged from v1) |

- A client message over `max_frame_bytes` is refused with `message_too_large`; a malformed frame or a declared length over the limit closes the connection with `bad_request`.
- The server never emits a message over `max_frame_bytes`. History and snapshots are split by encoded size (below), so no single entity list can push a response over the limit.
- All three values are sent in `welcome.limits`.

## Handshake

```
client → hello   { versions: [2], ticket, client: {name, version} }
server → welcome { version: 2, session_id, account_id, server: {name, version},
                   limits: {max_frame_bytes, target_chunk_bytes,
                            max_body_bytes, history_page_max} }
server → snapshot_begin … snapshot_end   // always right after welcome
```

The server waits 10 s for a `hello`, then closes. A request sent before `welcome` returns `not_ready`. Requests sent after `welcome` are accepted even while a snapshot is still being delivered (see SYNC.md, Resync state machine). Session validation and ordering of the handshake are in spec 002 DESIGN, Revocation.

## Requests (client → server; each has `request_id`)

| type | payload | response | mutating |
| --- | --- | --- | --- |
| `history` | `conversation_id`, either `before_seq` or `after_seq`, `limit` (≤100) | `history_page {messages[], has_more, next_seq}` | no |
| `send_message` | `conversation_id`, `body` | `ack {message_id, seq}` | yes |
| `resnapshot` | — | `resnapshot_started`, then a snapshot on the event channel | no |
| `request_status` | `request_ids[]` (≤100) | `request_status {results: [{request_id, status: completed \| not_found, response?}]}` | no |
| `ping` | — | `pong` | no |

- **History paging**: the server adds messages in seq order until adding the next one would make the encoded page exceed `target_chunk_bytes` or reach `limit`. A page always holds at least one message if any exist. `has_more` is true if messages remain in the requested direction; `next_seq` is the seq to pass as the next cursor. Pages are contiguous: no gaps or duplicates between consecutive pages.
- Specs 005–007 add their own requests (invitations, conversation management, threads, mark-read). Each new type states whether it is mutating; mutating requests use the idempotency rules in SYNC.md.

Responses are `{type, request_id, ...}` or `{type: "error", request_id, code, message, retryable}`.

## Snapshot (chunked)

```
snapshot_begin { snapshot_id, account: {...} }
snapshot_chunk { snapshot_id, index, communities?: [...], conversations?: [...],
                 memberships?: [...], roles?: [...], read_states?: [...],
                 users?: [...] }                                // 0..n chunks
snapshot_end     { snapshot_id, chunk_count }
snapshot_aborted { snapshot_id }   // access changed mid-delivery; a new snapshot_begin follows
```

- One list per entity type in SYNC.md's entity table, each item carrying its own key and `version`: `communities[] {id, name, version}`, `conversations[] {id, kind, community_id?, parent_id?, name?, version, last_seq}`, `memberships[] {community_id, account_id, role_ids[], version}` (the account's own memberships, plus other members of its communities), `roles[] {id, community_id, name, permissions, version}`, `read_states[] {conversation_id, read_seq, version}` (own only), `users[] {account_id, display_name, version}`. No entity's state is nested under another entity's version.
- The server builds the content in one PostgreSQL `REPEATABLE READ` read-only transaction, then splits the entity lists into chunks of at most `target_chunk_bytes`. One entity never spans chunks.
- Snapshot messages are sent on the control stream (WebTransport) or the socket (WSS). No events are sent between `snapshot_begin` and `snapshot_end`.
- **Client**: stage chunks and apply nothing until `snapshot_end` arrives with a matching `chunk_count`. Then replace all non-message state in one atomic step. If the connection drops, a different `snapshot_id` begins, or the count mismatches, discard the staged chunks (a count mismatch is a protocol error: reconnect).
- `last_seq` lets the client tell whether a cached conversation is behind. `read_seq` comes from spec 007 as a `read_state` entity; unread state is calculated in the client core.

## Events (server → client)

`event { kind, entity: {type, key}, version, data }`. Kinds include `message_created`, `community_upserted`, `conversation_upserted`, `conversation_removed`, `membership_upserted`, `membership_removed`, `role_upserted`, `role_removed`, `read_state_upserted`, `user_upserted`, plus `resync_required`. `entity.type` and `key` follow SYNC.md's entity table. Later specs add more kinds under the rules in SYNC.md.

- `message_created` carries `conversation_id`, `seq` and the message, and syncs by seq.
- Every other kind carries the entity `version` (SYNC.md, Versions).

## Error codes (initial)

`unsupported_version`, `invalid_ticket`, `session_revoked`, `session_expired`, `not_ready`, `bad_request`, `message_too_large`, `not_found`, `forbidden`, `idempotency_conflict`, `rate_limited` (retryable), `internal` (retryable), `slow_consumer`. Session-level codes (`invalid_ticket`, `session_revoked`, `session_expired`, `slow_consumer`, `unsupported_version`) close the connection. Unknown codes are treated as non-retryable.
