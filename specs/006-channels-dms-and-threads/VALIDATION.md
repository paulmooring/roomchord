# Spec 006 validation

## t2 — Unified conversation persistence

Validated locally on PostgreSQL 15.20, including fresh migrations, populated
v5 and v6 upgrades, owner bootstrap, and WSS/WebTransport regression tests.

- `cargo fmt --all --check`: passed.
- `cargo clippy --workspace --all-targets --locked -- -D warnings`: passed.
- `cargo check --workspace --locked`: passed.
- `DATABASE_URL=postgresql:///postgres cargo test --workspace --locked`:
  78 passed, including both owner bootstrap integration tests.
- `DATABASE_URL=postgresql:///postgres cargo test --workspace --locked -- --ignored`:
  95 passed, including the migration, conversation constraints, message boundary,
  policy access, and purge tests.

The new case-insensitive active-name indexes and name-length checks require
existing channel names to satisfy those constraints. A legacy database with
incompatible names requires operator resolution before migration; the migration
preserves existing names and UUIDs.

The ignored tests require a running PostgreSQL instance and a database role
with permission to create isolated test databases.

## t3 — Shared server infrastructure

- Generalized access scopes to communities, top-level conversations, and
  sorted account rows. Verified DM access gain and loss through account and
  conversation reconciliation scopes.
- Verified group DM and child-thread snapshots, participant and peer
  projection, parent-routed message events, send/dedup/status authorization,
  and stale history page reconciliation after edits and deletes.
- Reused the existing shared exact-username limiter and its tests, and wired
  the configured group DM participant cap into the request layer.
- Added the three handler module entry points and shared WSS/WebTransport
  test helpers. The existing t4 category/channel implementation remains
  reachable through its entry point; the DM and thread/edit entry points
  return NotImplemented until their handler tasks are implemented.

Validation on local PostgreSQL using `DATABASE_URL=postgresql:///postgres`:
format, clippy with warnings denied, workspace check, and the regular
workspace test suite passed (82 tests). The ignored PostgreSQL suite passed
(98 tests), including the new scope, snapshot, and DM/thread send tests.

## t4 — Category, channel, and role-scope mutations

Moved all seven handlers to `server/src/chat/request/channels.rs`. The real
PostgreSQL WebSocket tests exercise category/channel CRUD, case-insensitive
name conflicts and reuse, tri-state category moves and deduplication, scoped
access, role-scope escalation and self-lockout, category resnapshots, channel
and thread deletion, and history-cache eviction.

The existing protocol represents the three category patch states as
`Option<Option<Uuid>>`; serialization preserves absent, null and UUID
payloads for request hashing.

Validation using `DATABASE_URL=postgresql:///postgres`:

- `cargo fmt --all --check`: passed.
- `cargo clippy --workspace --all-targets --locked -- -D warnings`: passed.
- `cargo check --workspace --locked`: passed.
- `cargo test --workspace --locked`: passed (82 tests).
- `cargo test --workspace --locked -- --ignored`: passed (101 tests).
- All three t4 PostgreSQL WebSocket tests were rerun after tightening
  authorization for unresolved entity IDs.

## t5 — DM and group DM request mutations

Implemented the five DM requests through the existing `handle_dm` dispatch
seam. The PostgreSQL tests cover canonical pair creation in both directions,
zero-community accounts, exact-username lookup, shared HTTP/WS rate limits,
group name patches, cap changes, membership reactivation and history access,
leave replay authorization, peer pruning, child-thread deletion, cache
invalidation, and account-scope recovery when completion is dropped after commit.

Validation on 2026-12-30 using local PostgreSQL 15.20:

- `cargo fmt --all --check`: passed.
- `cargo check --workspace --locked`: passed.
- `cargo check --workspace --all-targets --locked`: passed.
- `cargo clippy --workspace --all-targets --locked -- -D warnings`: passed.
- `cargo test -p server --locked request::dms -- --ignored` with
  `DATABASE_URL=postgres://pmooring@localhost/postgres`: 5 passed.

## Review follow-up — 2026-12-31

All six P1/P2 findings were addressed. Category-scoped management permits
updates and role grants, while channel creation requires community-scoped
management and an active category in the same community. Channel creation
replies use conversation visibility at the write barrier.

Deleted messages retain SQL NULL bodies and serialize an empty string with
a deletion timestamp. A legacy history decoder test covers mixed live and
deleted messages. The concurrent-history test holds a deferred PostgreSQL
trigger at commit for edits and deletes, with the cache initially cold, and
verifies the concurrent and immediate post-commit history responses.

The direct-lookup limiter retains active buckets when full. Request-status
responses are partitioned by exact encoded size, with a test using 100
max-length, JSON-escaped bodies and a real WSS/WebTransport test verifying
all results and stream completion. Thread creation, updates and snapshots
project the durable creator. The browser smoke test exercises effective
category/channel Edit and Roles controls, tombstone rendering and Archive
from a fresh snapshot without moderator permissions.

Validated on macOS with local PostgreSQL 15.20
(`DATABASE_URL=postgresql:///postgres`):

- `cargo fmt --all --check`: passed.
- `cargo clippy --workspace --all-targets --locked -- -D warnings`: passed.
- `cargo check --workspace --locked`: passed.
- `cargo test --workspace --locked`: 88 passed.
- `cargo test --workspace --locked -- --ignored`: 117 passed.
- `npm --prefix web run build`: passed, including the release WASM build.
- `node web/tests/spec006-review-browser.mjs` against the Vite preview
  serving the production build: passed.
