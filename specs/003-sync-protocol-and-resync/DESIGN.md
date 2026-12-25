# 003 Design: Protocol v2 Wire Format

Parent: [README](./README.md) · Decision 027 · Consistency rules: [SYNC.md](./SYNC.md)

## Envelope and framing

Every message is a JSON object with a `type` field (Serde internally tagged, snake_case). Within protocol version 2, clients ignore unknown fields, unknown snapshot lists, and unknown event `kind` values (`#[serde(other)]` catch-all, no `deny_unknown_fields`), and ignore and log an unknown top-level `type` from the server (see SYNC.md, Extending the entity set).

- **WSS** (`/chat`): one text frame carries one message. Responses are matched to requests by `request_id`, and events are interleaved on the same socket.
- **WebTransport** (spec 004): one long-lived bidirectional *control stream* carries `hello`/`welcome`, snapshots, events and session errors. Each request uses its own short-lived bidirectional stream: one request in, one response out, then the stream closes. Messages on a stream are length-prefixed (u32 big-endian byte length, then UTF-8 JSON).

## Size limits

| Limit | Value | Applies to |
| --- | --- | --- |
| `max_frame_bytes` | 256 KiB | Any single encoded message, both directions, both transports |
| `target_chunk_bytes` | 192 KiB | Server-built history pages and snapshot chunks (leaves headroom for the envelope) |
| `max_body_bytes` | 4,096 UTF-8 bytes | `send_message.body` (unchanged from v1) |
| `history_page_max` | 100 | `history.limit` |

- A client message over `max_frame_bytes` is refused with `message_too_large`; a malformed frame or a declared length over the limit closes the connection with `bad_request`.
- The server never emits a message over `max_frame_bytes`. History and snapshots are split by encoded size (below), so no single entity list can push a response over the limit.
- All four values are sent in `welcome.limits`.

## Handshake

```
client → hello   { versions: [2], ticket, client: {name, version} }
server → welcome { version: 2, session_id, account_id, server: {name, version},
                   limits: {max_frame_bytes, target_chunk_bytes,
                            max_body_bytes, history_page_max} }
server → snapshot_begin … snapshot_end   // always right after welcome
```

The server waits 10 s for a `hello`, then closes. A request sent before `welcome` returns `not_ready`. Requests sent after `welcome` are accepted even while a snapshot is still being delivered (see SYNC.md, Resync state machine). The canonical handshake ordering (version negotiation, ticket redemption, live-connection registration, session validation, access-registry init, `welcome`, bus subscription, snapshot) is defined in spec 002 DESIGN, Revocation and expiry of live connections.

## Requests (client → server; each has `request_id`)

| type | payload | response | mutating |
| --- | --- | --- | --- |
| `history` | `conversation_id`, optional `before_seq` or `after_seq`, `limit` (≤`history_page_max`) | `history_page {messages[], has_more, next_seq}` | no |
| `send_message` | `conversation_id`, `body` | `ack {message_id, seq}` | yes |
| `resnapshot` | — | `resnapshot_started`, then a snapshot on the event channel | no |
| `request_status` | `request_ids[]` (≤100) | `request_status {results: [{request_id, status: completed \| not_found \| forbidden, response?}]}` | no |
| `ping` | — | `pong` | no |

- **History paging**: `before_seq` and `after_seq` are mutually exclusive (passing both returns `bad_request`); omitting both requests the latest page. The server adds messages in seq order until adding the next one would make the encoded page exceed `target_chunk_bytes` or reach `limit`. A page always holds at least one message if any exist. `has_more` is true if messages remain in the requested direction; `next_seq` is the seq to pass as the next cursor. Pages are contiguous: no gaps or duplicates between consecutive pages.
- **Message object** (used in `history_page.messages[]` and `message_created.data`): `{message_id, conversation_id, seq, author_account_id, body, created_at}` (UUIDv7 strings for IDs, RFC 3339 timestamp string for `created_at`). Migration 0004 assigns the migration transaction time to legacy messages whose original creation time was never stored. New messages use their insertion transaction time.
- Specs 005–007 add their own requests (invitations, conversation management, threads, mark-read). Each new type states whether it is mutating; mutating requests use the idempotency rules in SYNC.md.

Responses are `{type, request_id, ...}` or `{type: "error", request_id, code, message, retryable, retry_after_ms?}`. Session-level errors (not tied to a request) omit `request_id`: `{type: "error", code, message, retryable, retry_after_ms?}`.

## Snapshot (chunked)

```
snapshot_begin { snapshot_id, account: {account_id, username, display_name, is_instance_owner} }
snapshot_chunk { snapshot_id, index, communities?: [...], conversations?: [...],
                 participants?: [...], memberships?: [...], roles?: [...],
                 read_states?: [...], users?: [...] }           // 0..n chunks
snapshot_end     { snapshot_id, chunk_count }
snapshot_aborted { snapshot_id }   // access changed mid-delivery; a new snapshot_begin follows
```

- One list per entity type in SYNC.md's entity table, each item carrying its own key and `version`: `communities[] {id, name, settings, version}` (`settings` is an extensible JSON object, `{}` initially, populated by spec 005), `conversations[] {id, kind, community_id?, parent_id?, name?, version, last_seq}`, `participants[] {conversation_id, account_id, version}` (covering DMs and group DMs the account takes part in), `memberships[] {community_id, account_id, role_ids[], version}` (the account's own memberships, plus other members of its communities), `roles[] {id, community_id, name, permissions, version}`, `read_states[] {conversation_id, read_seq, version}` (own only), `users[] {account_id, display_name, version}` (members of the account's communities plus every DM/group-DM co-participant, including users who share no community with the account, decision 005). No entity's state is nested under another entity's version.
- The server builds the content in one PostgreSQL `REPEATABLE READ` read-only transaction, then splits the entity lists into chunks of at most `target_chunk_bytes`. One entity never spans chunks.
- Snapshot messages are sent on the control stream (WebTransport) or the socket (WSS). No events are sent between `snapshot_begin` and `snapshot_end`.
- **Client**: stage chunks and apply nothing until `snapshot_end` arrives with a matching `chunk_count`. Then replace all non-message state in one atomic step. If the connection drops, a different `snapshot_id` begins, or the count mismatches, discard the staged chunks (a count mismatch is a protocol error: reconnect).
- `last_seq` lets the client tell whether a cached conversation is behind. `read_seq` comes from spec 007 as a `read_state` entity; unread state is calculated in the client core.

## Events (server → client)

`event { kind, entity?: {type, key}, version?, data? }`. Kinds include `message_created`, `community_upserted`, `conversation_upserted`, `conversation_removed`, `participant_upserted`, `participant_removed`, `membership_upserted`, `membership_removed`, `role_upserted`, `role_removed`, `read_state_upserted`, `user_upserted`, `user_removed`, plus `resync_required`. `entity.type` and `key` follow SYNC.md's entity table (a UUID string for single-key entities; an object of the key fields for composite keys). Later specs add more kinds under the rules in SYNC.md.

- `message_created` carries `entity: {type: "conversation", key: "<conversation_id>"}` and `data` with the message object above (omitting `version`); it syncs by `seq`.
- `*_upserted` carries `entity`, `version`, and `data` with the corresponding snapshot-item shape.
- `*_removed` carries `entity`, `version`, and `data: {}`.
- `resync_required` omits `entity`, `version`, and `data`.

## Error codes (initial)

- **Realtime**: `unsupported_version`, `invalid_ticket`, `session_revoked`, `session_expired`, `not_ready`, `bad_request`, `message_too_large`, `not_found`, `forbidden`, `idempotency_conflict`, `rate_limited` (retryable), `internal` (retryable), `slow_consumer`. Session-level codes (`invalid_ticket`, `session_revoked`, `session_expired`, `slow_consumer`, `unsupported_version`) omit `request_id` and close the connection.
- **HTTPS** (spec 002 and later): endpoints return the same error structure `{code, message, retryable, retry_after_ms?}` as the JSON response body with an appropriate HTTP status code, adding `invalid_credentials`, `ambiguous_credentials`, and `server_busy` (retryable).
- For unknown error codes, follow the explicit `retryable` field on the error object (defaulting to non-retryable only if omitted).
