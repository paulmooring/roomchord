# 003 Design: Protocol v2

Parent: [README](./README.md) · Decision 027

## Envelope and framing

Every message is a JSON object with a `type` field (Serde internally tagged, snake_case).

- **WSS** (`/chat`): one text frame carries one message. Responses are matched to requests by `request_id`, and events are interleaved on the same socket.
- **WebTransport** (spec 004): one long-lived bidirectional *control stream* carries `hello`/`welcome`, events and session errors. Each request uses its own short-lived bidirectional stream: one request in, one response out, then the stream closes. Messages on a stream are length-prefixed (u32 big-endian byte length, then UTF-8 JSON).
- **Size limit**: 256 KiB per message on every transport. Larger messages are refused with `message_too_large`, and session-level violations close the connection.

## Handshake

```
client → hello   { versions: [2], ticket, client: {name, version} }
server → welcome { version: 2, session_id, account_id, server: {name, version},
                   limits: {max_message_bytes, history_page_max} }
server → snapshot { ... }   // always right after welcome
```

The server waits 10 s for a `hello`, then closes. A request sent before `welcome` returns `not_ready`.

## Requests (client → server; each has `request_id`)

| type | payload | response |
| --- | --- | --- |
| `history` | `conversation_id`, either `before_seq` or `after_seq`, `limit` (≤100) | `history_page {messages[], has_more}` |
| `send_message` | `conversation_id`, `body` | `ack {message_id, seq}` |
| `resnapshot` | — | `snapshot` |
| `ping` | — | `pong` |

Specs 005–007 add their own requests (invitations, conversation management, threads, mark-read) following these rules. Each new type is listed in its own spec.

Responses are `{type, request_id, ...}` or `{type: "error", request_id, code, message, retryable}`.

## Snapshot

```
snapshot {
  account: {...},
  communities: [{ id, name, version, my_roles[] }],
  conversations: [{ id, kind, community_id?, parent_id?, name?, version,
                    last_seq, read_seq }],
  members: [...]        // users visible to this account, with version
}
```

- The server builds it in one PostgreSQL `REPEATABLE READ` read-only transaction, so it's internally consistent.
- `last_seq` lets the client tell whether a conversation it has cached is behind. `read_seq` comes from spec 007, and unread state is calculated in the client core.

## Events (server → client, on the control stream)

`event { kind, entity_id, version, data }`. Kinds include `message_created`, `conversation_upserted`, `conversation_removed`, `member_upserted` and `membership_removed`. Later specs add more kinds under the same rules.

- **Message events** carry `conversation_id`, `seq` and the message. The client applies a message only if its `seq` is exactly `cached_last_seq + 1`. If it's further ahead, the client first fetches the gap with `history after_seq`. If the client doesn't hold the conversation, it only updates `last_seq`.
- **Other entities** carry `version`: a bigint from one global PostgreSQL sequence `entity_version_seq`, assigned whenever an entity is inserted, updated or deleted. The client keeps the highest version per entity and ignores lower or equal ones. Removal events remove the entity locally.
- **Commit order**: the server publishes an event to the in-process bus only after the transaction commits, the same as v1 today.

## Snapshot/event race

When a connection opens: (1) subscribe to the bus for this account's audience and buffer events; (2) build and send the snapshot; (3) send the buffered events, then live events. An event the snapshot already reflects has a version ≤ the client's, so it's dropped. A message event duplicates `last_seq`, so the seq rule drops it.

## Backpressure and gaps

- Each connection has a bounded outbound queue of 1,024 events. If it overflows, the server drops the queued events and sends `resync_required`, and the client replies with `resnapshot`. If that happens twice in 60 s, the server closes with `slow_consumer`.
- **On reconnect** (exponential backoff 0.5 s → 30 s with jitter): get a new connect ticket, `hello`, receive the snapshot. For every cached conversation where `snapshot.last_seq > cached_last_seq`, fetch `after_seq`. If the gap is over 500 messages, drop that conversation's cache and load the latest page.
- Sends the server hasn't acknowledged are retried with the same `request_id` after reconnecting. The client keeps them in memory only (Phase 1 is offline-tolerant, not offline-first).

## Idempotency store

- Table `request_dedup (account_id, request_id, payload_hash, response_json, created_at)`, with primary key `(account_id, request_id)`.
- It's written in the same transaction as the change. Rows older than 24 h are deleted on a timer.
- A replay with the same payload hash returns the stored response. A different hash returns `idempotency_conflict`.
- This replaces v1's per-message request-ID check, so message storage doesn't depend on the dedup table (decision 013 boundary): the dedup row is written by the request layer in the same transaction.

## Error codes (initial)

`unsupported_version`, `invalid_ticket`, `session_revoked`, `not_ready`, `bad_request`, `message_too_large`, `not_found`, `forbidden`, `idempotency_conflict`, `rate_limited` (retryable), `internal` (retryable), `slow_consumer`. Unknown codes are treated as non-retryable.

## Authorization

Every request and every event is checked against the account's current permissions on the server (decision 014). A membership or permission change produces removal events and stops further events for the affected conversation. Permission rules themselves are spec 005's job.
