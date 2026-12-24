# Handoff and implementation roadmap

Planning is substantially complete. This is a provisional implementation sequence, not an accepted sprint schedule, exhaustive release checklist or commitment to all proposed defaults. The user intends to continue implementation in Codex.

## Open decisions before or during implementation

- Repository/workspace/crate layout: the bootstrap starts with `server/` and `web/`. Decide where protocol, client core and Tauri code belong when those pieces are added. Choose project name and open-source license explicitly.
- Authentication: account registration, credential mechanisms, device sessions/revocation, password recovery, bootstrap, local storage, media grants, home profile security/migration and device-local registrations. Optional SSO later.
- Protocol: wire encoding/framing, versioning, request semantics/errors, stream lifecycle, transport fallback, Rust/TS binding generation, snapshot/update race avoidance, gap detection, resync and idempotency.
- Community permissions: exact grants, scope inheritance, escalation safety, invitation revocation/expiry/use limits, approval UX.
- Social/presence: blocking in shared rooms, privacy controls, audience rules, multi-device reconciliation.
- Gaming: library visibility, optional manual data, metadata source, classification, LFG expiration/notifications/size/scheduling and active session semantics.
- Messaging: schema, ordering strategy, indexing/search/attachment search scope, previews, retention and deletion semantics, thread details and media policy.
- Notifications: precise defaults, mobile push infrastructure for independent instances and privacy, deduplication and background ringing; no mandatory official infrastructure.
- Distributed deployment: routing and community assignment, persistence topology, migration and failure behavior. Not required to build initially.
- Media/client technical gates in [technology.md](technology.md). Exact supported quality/bitrate/concurrency to be measured, not assumed. Final platform release sequencing open; mobile tech compatibility mandatory.

## Suggested sequence

1. **Bootstrap (done)**: one Rust server crate, a SolidJS/Vite web scaffold, Docker Compose PostgreSQL, SQLx migration wiring and an isolated database check.
2. **Risk-first prototypes**: MoQ relay/native/browser/mobile viability, Wayland game audio and hardware encoding, Tauri rendering, WASM core, app WebTransport endpoints and fallback. Record results and update conditional decisions. These experiments can be isolated from production code.
3. **First vertical slice**: local account/device session, one instance, one community/channel, authorized send/persist/list messages, Rust client sync and minimal SolidJS interface. Establish ordering, idempotency, reconnection and durability with integration tests.
4. **Community and social**: RBAC/default roles, invitations/approval, friends/blocking, DMs and group DMs, threads, read state, profile/instance registration and multi-instance client. Test isolation and privacy boundaries.
5. **Media**: integrate validated stack, conversation lifecycle, authorization/revocation, call notifications, selective subscriptions, voice/video/screen sharing, operator limits. Test media failure isolation and Linux stability.
6. **Rich communication and gaming**: attachments/object stores, formatting, reactions/emotes, mentions/search/previews/GIFs, configurable notifications, Steam profile/library/presence, generalized LFG and active gaming groups, webhooks.
7. **Release hardening**: backups/restores, abuse/security tests, performance and load tests, install/upgrade documentation, packaging and cross-platform tests. Reassess which functionality constitutes the first usable release; no need to ship every feature at once.

## Phase 1 definition (2026-12-19)

"Phase one" elsewhere in these docs means everything except the phase-two items. For implementation planning, **Phase 1** is narrowed to the first usable release: text chat for a small group on one instance (registration and login, one community with default roles and invitations, channels, DMs, threads, read state, production WebTransport with WSS fallback, and a Linux Tauri client). A moq.dev media validation spike runs in parallel and does not block the release. See [specs/001-phase-1-first-usable-release](../specs/001-phase-1-first-usable-release/README.md) and its sub-specs. LeanSpec specs in `specs/` track planned work; this roadmap and the decision log remain authoritative for accepted decisions.

## Later work / non-goals

Phase two: AI agents as first-class participants; optional conversation E2EE (MLS candidate, encrypted attachments, media encryption separately evaluated). Additional providers, richer first-party integrations, formal SDKs/bot APIs/plugins, optional SSO, distributed deployment and separate message storage can follow actual need. No federation or global registries, offline-first conflict resolution, engagement manipulation, SQLite, custom media protocol or speculative hyperscale infrastructure.

## Validation record

Add dated entries as evidence is obtained. Suggested fields are requirement or decision, version and environment, procedure, observed result, limitations, and follow-up or decision amendment.

### 2026-12-05 · Local development bootstrap

On Fedora 44 (x86-64), Rust 1.100.1 passed formatting, Clippy and the isolated SQLx test against PostgreSQL 19.0 under Docker Compose 5.8.1. The test verified migration tracking and both readiness outcomes. Node.js 26.14.0 and npm 12.2.3 installed the locked frontend dependencies and passed the TypeScript and Vite build. In headless Chrome, the development page rendered “Server ready” through the Vite proxy, Axum and PostgreSQL. Follow the commands in [README.md](../README.md) to reproduce the setup.

The migration directory is ready for the first application schema. Tauri, native/WASM client portability, WebTransport and media still need their own experiments.

### 2026-12-06 · Application WebTransport

On Fedora 44 (x86-64), Chrome 158.0.8127.107 and Firefox 161.0 each passed the bidirectional request, server-initiated event stream, and explicit close/reconnect with a fixed resume cursor. Tauri 2.13.0 on WebKitGTK 2.54.3 loaded the same page in a secure context and reported that the WebTransport API was unavailable under its default settings. Chrome's opening handshake failed with UDP port 4453 dropped in a loopback-only network namespace. The TCP page and result reporting still worked, the firewall counted the dropped packet, and a fresh browser session passed after removing the rule.

The probe uses Quinn 0.11.12 through a pinned moq.dev revision because the published `web-transport-quinn` 0.14.0 failed to compile with the latest resolved TLS dependency. The [probe README](../experiments/webtransport/README.md) has reproduction commands. Formatting and Clippy passed for both packages.

Decision 019 remains conditional. Direct use of the browser API cannot cover the tested Linux webview and UDP-blocked paths. A native Rust transport in Tauri could address the webview gap. A TCP-capable application path still needs validation for UDP-blocked clients. This experiment leaves MoQ and the production transport choice open.

### 2026-12-06 · Native WebTransport in Tauri

On Fedora 44 (x86-64) under Wayland, Tauri 2.13.0 with WebKitGTK 2.54.3 passed the same request, event-stream and close/reconnect flow using native Rust and Quinn 0.11.12. The server logged both intentional session closures. A bundled webview page started the probe and displayed the result through Tauri IPC. The same page displayed a TLS failure when the client was given an incorrect certificate fingerprint. Formatting and Clippy passed. See the [reproduction commands](../experiments/webtransport/README.md).

This validates the intended native connection path on Linux. The experiment used loopback UDP, fixed events and explicit reconnects. Other native platforms, production TLS, and network recovery remain unvalidated.

### 2026-12-06 · TCP-only WebSocket fallback

Chrome 158 and the native Tauri 2.13.0 client both completed the request, event delivery, and cursor-based reconnect over WebSocket in a loopback network namespace with UDP dropped. The server logged both WebSocket exchanges for each client, and the firewall counted dropped UDP packets. With UDP available, both clients used WebTransport. The native client still rejected an incorrect certificate fingerprint. Formatting and Clippy passed. See the [reproduction commands](../experiments/webtransport/README.md).

The probe uses a plain WebSocket on loopback and shares its cursor and event handling with WebTransport. Use authenticated WSS for the production fallback. Keep request IDs and resume cursors in the application protocol so both transports can reuse them. Media fallback remains a separate validation item.

### 2026-12-06 · First messaging slice

The application now has a local `#general` channel, operator-provisioned device sessions, authorized send and history, and a SolidJS client backed by Rust/WASM. The v1 WebSocket adapter carries application request IDs and resume cursors. The PostgreSQL integration check exercised concurrent identical sends, rejection of conflicting reuse, sequence order, and history after a cursor. A two-client Chrome smoke test verified invalid-token rejection, live delivery, duplicate acknowledgement without duplicate messages, reconnect after a server restart, and history recovery from a cursor.

The application WebTransport adapter, native client packaging, production WSS, and end-user account registration remain separate implementation work.

### 2026-12-23 · Spec 003 slice 2

On macOS arm64 with Rust 1.100.1, workspace check, Clippy with warnings denied, formatting, and the non-ignored workspace tests passed. Coverage includes snapshot chunk sizing, version and sequence merging, and transaction visibility boundaries. The PostgreSQL integration tests for isolation, subscription timing, version allocation and tombstone purge are present but could not be executed locally.

Snapshots project existing `#general` channel membership as community membership with empty role lists, and use an empty username for legacy accounts whose username is NULL. Snapshots are built in memory. The v2 bus is exercised through a same-process test publisher; production mutation publication and the access hand-off barrier are later slices.

### 2026-12-24 · Spec 003 slices 1–2 follow-up

On macOS arm64, workspace check, Clippy with warnings denied, formatting, and workspace tests passed. The auth HTTP error envelope is covered by a running test, including retry delay. SQL-backed tests cover a user deleted during snapshot construction, a delayed upsert after a snapshot that reflects deletion, and upgrading populated legacy messages to stored timestamps. PostgreSQL and Docker were unavailable locally, so those database tests remain ignored and unexecuted. Legacy message timestamps use the migration transaction time; history serializes stored timestamps in UTC.

### 2026-12-24 · Spec 003 slice 3

On macOS arm64, workspace check, Clippy with warnings denied, formatting, and workspace tests passed (5 chat-core and 8 server tests). The database-free history tests exercise contiguous cache lookahead, duplicate merging, and the exact serialized byte boundary. Thirteen PostgreSQL history tests compile and remain ignored and unexecuted because PostgreSQL is unavailable locally. History keeps latest pages in ascending display order, traverses explicit before cursors in descending order, and refreshes the requested SQL range on cache invalidation. At this slice, uncached conversations retained only their sequence watermark.

### 2026-12-24 · Spec 003 slice 4

On macOS arm64, workspace check, Clippy with warnings denied, formatting, and workspace tests passed (7 chat-core and 8 server tests). The chat-core WASM target also passed cargo check. Eight new PostgreSQL dedup and request-status tests compile and remain ignored and unexecuted because PostgreSQL is unavailable locally.

The v2 request layer stores the original acknowledgement and target metadata transactionally with the message append, and signals the affected audience on an uncertain commit. The v2 Rust pending queue accepts platform clock readings and actual transport hand-off notifications. Server-driven resnapshot and the final authorization barrier were completed in slices 5 and 6.

### 2026-12-24 · Spec 003 slice 6 access barrier and browser cutover (complete)

On macOS arm64, workspace check, Clippy with warnings denied, formatting, and workspace tests passed (7 chat-core and 14 server tests). Eleven additional PostgreSQL access tests compile and remain ignored and unexecuted. PostgreSQL is unavailable locally. The registry retains stable entries, blocks private hand-off while a change is unresolved, and uses scope-locked generation-specific reconciliation. The same-process membership writer is exercised through test fixtures pending production permission handlers.

The browser and storage cutover (slice 6 and F3) is complete. V2 is the active sync contract. The browser obtains a fresh cookie-authenticated connect ticket on each connection and uses the v2 Rust snapshot, history recovery and pending-send state. The server accepts only v2 sessions, so all live messages use the same event bus. The legacy message request ID column and old persistence helpers remain temporarily for populated-schema compatibility and upgrade tests. New requests deduplicate through the v2 request table. Authenticated HTTPS browser smoke testing and populated PostgreSQL upgrade validation remain pending.

### 2026-12-24 · Spec 003 blocking review fixes

The v2 transport now abandons pending writes when hand-off is cancelled, and membership changes and message mutations serialize on the community scope. Live and snapshot hand-offs check entity audiences under the access barrier. Unknown-commit recovery waits for resolution of the original transaction before invalidating history and requesting a replacement snapshot. Explicit resnapshot requests restart the snapshot at most once per ten seconds per connection, with a retry delay for excess requests.

Workspace check, Clippy with warnings denied, formatting, and workspace tests passed (8 chat-core and 16 server tests). The WASM target and frontend production build passed. The 55 PostgreSQL tests compile and remain ignored and unexecuted because PostgreSQL is unavailable locally.

### 2026-12-24 · Spec 003 non-blocking review fixes

Cold history reads now populate the server cache. The cache retains at most 64 conversations using least-recently-used eviction, including watermark-only entries, and at most 1,000 messages per conversation. Database-free tests exercise cold population, subsequent cache hits, recency updates, eviction and the message limit.

On macOS arm64, workspace check, Clippy with warnings denied, formatting, and workspace tests passed (8 chat-core and 19 server tests). The 55 PostgreSQL tests compile and remain ignored and unexecuted because PostgreSQL is unavailable locally. One repeat run encountered a connection reset in the existing `hello_deadline` test; a subsequent full workspace test run passed.
