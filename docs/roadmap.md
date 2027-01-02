# Handoff and implementation roadmap

Planning is substantially complete. This is a provisional implementation sequence, not an accepted sprint schedule, exhaustive release checklist or commitment to all proposed defaults. The user intends to continue implementation in Codex.

The first end-user desktop experience is planned in [Spec 011](../specs/011-desktop-alpha-experience/), including the Astra design handoff.

## Open decisions before or during implementation

- Repository/workspace/crate layout: the bootstrap starts with `server/` and `web/`. Decide where protocol, client core and Tauri code belong when those pieces are added. The launch name is Squelch. Choose an open-source license explicitly.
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

"Phase one" elsewhere in these docs means everything except the phase-two items. For implementation planning, **Phase 1** is narrowed to the first usable release: text chat for a small group on one instance (registration and login, one community with default roles and invitations, channels, DMs, threads, read state, production WebTransport with WSS fallback, and a Linux Tauri client). The parallel [Spec 009 media spike](../specs/009-moq-media-validation-spike/VALIDATION.md#fedora-phase-rollup--decision) completed its Mac and Fedora phases without blocking the text-chat release; moq.dev is selected for first-pass voice/video at a 1080p30 maximum per amended [Decision 022](decisions.md#decision-022-amendment-accepted-2027-01-01), with LiveKit reconsidered at mobile support or earlier if AGC/1080p30 gates fail. See [specs/001-phase-1-first-usable-release](../specs/001-phase-1-first-usable-release/README.md) and its sub-specs. LeanSpec specs in `specs/` track planned work; this roadmap and the decision log remain authoritative for accepted decisions.

## Later work / non-goals

Phase two: AI agents as first-class participants; optional conversation E2EE (MLS candidate, encrypted attachments, media encryption separately evaluated). Additional providers, richer first-party integrations, formal SDKs/bot APIs/plugins, optional SSO, distributed deployment and separate message storage can follow actual need. No federation or global registries, offline-first conflict resolution, engagement manipulation, SQLite, custom media protocol or speculative hyperscale infrastructure.

## Spec 004 deployment modes

Decision 028 defines four mutually exclusive modes. Set `DATABASE_URL` in every mode and set `CHAT_ORIGIN` to the exact public browser origin (scheme, hostname and port if non-default, without a trailing slash). Both realtime transports use `/chat` and check the browser's Origin against this setting. Native clients may omit Origin. For production browser hosting, build the UI with `npm --prefix web run build` after installing the locked dependencies and pinned WASM toolchain (see [README.md](../README.md)), then set `WEB_DIST_DIR` to the resulting `web/dist` directory for same-origin static serving and secure session cookies.

- **Direct TLS with ACME (recommended production configuration).** Set `TLS_ACME_DOMAIN` to the public DNS hostname matching `CHAT_ORIGIN`, `TLS_ACME_EMAIL` to the ACME account contact and `TLS_ACME_STATE_DIR` to a persistent, server-owned directory. Publish an A record and, if IPv6 is served, an AAAA record pointing to the reachable instance. Ensure every advertised address reaches the server on public TCP 443 for TLS-ALPN-01 validation, HTTPS and WSS, and UDP 443 for WebTransport. The default TLS bind is `0.0.0.0:443`; configure reachability for the addresses you advertise. TCP 80 is optional. The ACME directory defaults to Let's Encrypt production and can be overridden with `TLS_ACME_DIRECTORY_URL` for staging. Preserve the account credentials, certificate chain and private key across restarts. Restrict the state directory to `0700` and private files to `0600`, owned by the service account. The server stages and atomically persists certificate updates and shares the active certificate across TCP and UDP. Normal TLS connections require a live certificate, which may take time to issue on first startup.
- **Direct TLS with static PEM.** Set `TLS_CERT_PATH` to the certificate chain PEM and `TLS_KEY_PATH` to the matching private key PEM. Use a certificate valid for the hostname in the HTTPS `CHAT_ORIGIN`, trusted by clients. Expose TCP and UDP 443 as in ACME mode. Keep the files service-readable, the key `0600` (or equivalent restricted service-account access) and the public chain `0644` or stricter. Restrict write access to the certificate directory. For rotation, stage the complete new pair with correct ownership and permissions, atomically replace each file using rename on the same filesystem, then send `SIGHUP` to the server after both replacements are complete. The server validates the pair before changing the active certificate; a failed reload retains the previous certificate. New TCP and UDP handshakes use the reloaded certificate while existing sessions continue.
- **Reverse-proxy WSS-only.** Set `TRUSTED_PROXY=true`, leave the server TLS settings unset and configure `CHAT_ORIGIN` with the proxy's public HTTPS origin. The proxy terminates TLS on public TCP 443 and forwards HTTPS requests and WebSocket upgrades to the plaintext backend. UDP is disabled. Forward the original browser Origin and sanitize incoming forwarded headers at the trusted edge. In particular, discard client-supplied `X-Forwarded-For` and populate it with the verified client IP first, since the server uses the first address for admission and auth throttling. Keep the backend on loopback or an isolated private network inaccessible to public clients. For a non-loopback backend bind, explicitly set `ALLOW_NON_LOOPBACK_PLAINTEXT=true` as well as `TRUSTED_PROXY=true`. Configure proxy TLS security headers and any HTTP redirect at the edge.
- **Loopback development.** Leave TLS settings and trusted proxy disabled. The default listener is `127.0.0.1:3000` with plaintext HTTP and `ws://`, no UDP. Use the Vite development proxy for API and WebSocket requests, leave `WEB_DIST_DIR` unset, and match `CHAT_ORIGIN` to Vite's origin (default `http://127.0.0.1:5173`).

In either direct TLS mode, optionally set `HTTP_REDIRECT_ADDR=0.0.0.0:80` and expose TCP 80 for permanent HTTP-to-HTTPS redirects (308) preserving path and query against the configured `CHAT_ORIGIN`. Direct HTTPS responses advertise `Strict-Transport-Security: max-age=31536000; includeSubDomains` and `Alt-Svc: h3=":443"; ma=86400` (using the public port from `CHAT_ORIGIN` if different). WebTransport uses HTTP/3 for `/chat`; the normal HTTPS API and UI use HTTP/1.1 or HTTP/2.

**Client connections and diagnostics.** Browsers prefer WebTransport (WT) in a secure context with API support and use WSS if WT is unavailable or encounters a network failure or a 3-second establishment deadline. After fallback, subsequent reconnects use WSS for a 10-minute cooldown before WT is tried again. A detected WT TLS error must fail closed without fallback. The browser can obscure QUIC certificate failures behind generic `WebTransportError`, so observable security errors prevent fallback, but distinguishing UDP-only TLS failure from UDP loss remains a validation gap. HTTPS connect-ticket requests and WSS independently verify certificates. If WT unexpectedly falls back, check API availability, UDP 443 reachability, certificate validity and hostname, and whether the deployment intentionally uses proxy mode. Native clients fetch HTTPS connect tickets with `X-Squelch-Client: native` and `Authorization: Bearer <token>`, and use platform CA roots for HTTPS, WT and WSS. Native WT certificate-verification errors are fatal. Reconnects use fresh connect tickets.

**Connection admission.** The defaults are 32 concurrent pre-`welcome` connections per IP (`TRANSPORT_MAX_PRE_AUTH_PER_IP`), grouping IPv6 addresses by /64, and 4,096 total concurrent realtime connections (`TRANSPORT_MAX_CONNECTIONS`). Trusted-proxy TCP admission uses the sanitized forwarded client IP; direct TCP and UDP use the peer IP. The pre-auth deadline is 10 seconds to complete `hello`.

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

### 2026-12-24 · Spec 004 slice 5 deployment handoff

Verified on macOS arm64, Rust 1.100.1, branch `spec/004-production-transport` at `a603181` (slices 1–4). Results from the repository root:

| Check | Result |
| --- | --- |
| `cargo fmt --all --check` | Failed on two existing multiline formatting differences in `client-transport/src/fallback.rs`. |
| `cargo check --workspace` | Passed. |
| `cargo clippy --workspace --all-targets -- -D warnings` | Passed. |
| `cargo test --workspace` | Reproduced five existing QUIC failures and a separate stalled test. |
| `cargo test --workspace --` with the five known failures skipped | Stalled on `zero_quic_uni_credit_prevents_http3_settings`. |
| Diagnostic workspace test run with six exclusions | Passed, 8 chat-core and 29 server tests, 62 ignored PostgreSQL tests and 6 filtered server tests. |

For reproduction, each of the five known failures was excluded using `--skip transport::wt::tests::<name>` after `cargo test --workspace --`:

- `live_rejects_application_uni_and_trailing_request`
- `live_listener_framing_and_path`
- `live_quic_write_stalls_close_session`
- `live_admission_and_stream_capacity`
- `live_frame_boundaries`

The baseline run reported `zero_quic_uni_credit_prevents_http3_settings` still running after 60 seconds. Both stalled runs were stopped, and the diagnostic run also used `--skip transport::wt::tests::zero_quic_uni_credit_prevents_http3_settings`. The formatting failure and QUIC blockers require follow-up. Cargo regenerated the stale lockfile during the unlocked checks; that generated change was reverted to preserve the documentation-only scope. The successful test run includes deployment-mode configuration, TLS reload, redirect/routing and plaintext UDP absence tests. Actual Pebble lifecycle validation, browser TLS/fallback and UDP-loss/stall exercises, populated database upgrade, and the shared database-backed dual-transport contract are still pending in this environment.

**Remaining sustained-load verification.** PostgreSQL is unavailable locally. Use a disposable PostgreSQL cluster with migrated test databases and fixtures for one community and multiple channels. Exercise 50 connected clients across both transports at an aggregate 20 messages/s for 10 minutes, plus one intentionally slowed client. The effective queue limits (`sync.max_queue_events` and `sync.max_queue_bytes`) are 1,024 events and 4 MiB per connection. Require zero `resync_required` events for healthy clients and visible resync followed by authoritative convergence for the slowed client. Record environment, reproduction commands, transport mix, achieved rate and duration, queue peaks, resync counts and disconnect reasons. Tune limits only from measurements. Load acceptance and full Spec 004 verification remain pending.

### 2026-12-31 · Spec 007 slice S1

On macOS arm64, formatting, locked workspace check, locked all-target Clippy with warnings denied, all 30 chat-core tests, and the locked chat-core WASM check passed. The targeted PostgreSQL integration test `mark_read_clamps_and_publishes_only_private_advances` passed against local PostgreSQL 15.20 using an isolated SQLx test database. It verifies empty and oversized markers, private event routing, unchanged versions and no events for no-op/backwards requests, rejection of inaccessible conversations, and bypass of request deduplication. Snapshot population and self-send auto-advance remain in S2, with client unread state and UI dispatch in S3.

S1 review follow-up: UUIDv7 request validation runs before target resolution. A WebSocket regression closes the database pool after the snapshot and verifies correlated `bad_request` replies for non-v7 read-state, history, and category requests. The read-state migration no longer installs an update-version trigger, and the integration test verifies sequence consumption for the conditional upsert. The design uses `read_state_upserted` for bus events and `read_state_updated` for replies. All six locked acceptance checks passed on macOS arm64 using PostgreSQL 15.20 and `RUST_TEST_THREADS=4` for the test suites (89 regular and 118 ignored tests passed).

S1 blocking fixture fix: `slice2_private_event_routing` now includes matching integer versions in the read-state event envelope and payload. All six acceptance checks passed again on macOS arm64 using PostgreSQL 15.20 and `RUST_TEST_THREADS=4` (89 regular and 123 ignored workspace tests passed).

### 2026-12-31 · Spec 007 slice S2

Self-send advances the sender's read marker in the message transaction and publishes the private versioned event after commit. Snapshots project only the account's read markers for visible conversations, including threads of visible parents. The snapshot write barrier resolves read markers through the snapshot's conversation-to-parent mapping. Regression coverage exercises atomic commit, dedup retries, private live routing and reconnect, access loss, and hard-purge cascade.

All six locked acceptance checks passed on macOS arm64 with an isolated PostgreSQL 15.20 UTF-8 cluster and `RUST_TEST_THREADS=4` (89 regular and 123 ignored tests). A shared test database collision during an earlier run was resolved by using the isolated cluster.

S2 blocking review fix: the private read marker now precedes `message_created` on the event bus. The cross-device WebSocket integration test applies both frames to the Rust snapshot reducer and verifies zero unread messages after each frame. All six acceptance checks passed again on macOS arm64 against local PostgreSQL 15.20 with `RUST_TEST_THREADS=4` (89 regular and 123 ignored tests passed).

S2 regression review follow-up: PostgreSQL tests now inject a failure after the self-send marker write, compare persisted markers across dedup replay, exercise queued events and stale snapshots on parent revocation and group leave, recover channel/group/thread markers on reconnect, and invoke the production tombstone purge. Marker-only snapshot authorization covers visible, revoked and unmapped parents. The existing WebSocket rate-limit test now tolerates legitimate token refills during a burst while requiring throttling and zero dedup rows. All six locked acceptance checks passed on macOS arm64 using an isolated PostgreSQL 15.20 UTF-8 cluster and `RUST_TEST_THREADS=4` (90 regular and 126 ignored tests).

S2 revocation handoff regression follow-up (2026-12-31). Test-only gates now identify the connection's actual read-state snapshot chunk and the dequeued live read-state event before the access barrier. PostgreSQL tests verify withholding across channel access loss and group leave, including parent and inherited thread markers, successful authorized live delivery, replacement snapshots, and retained marker versions. Formatting, locked workspace check, all-target Clippy with warnings denied, the locked chat-core WASM check, and all 134 ignored workspace tests passed on macOS arm64 with PostgreSQL 15.20, isolated SQLx test databases, and `RUST_TEST_THREADS=4`. The marker-only snapshot authorization unit test also passed.

### 2027-01-01 · Squelch name and desktop alpha planning

The project now uses Squelch in application titles, bundle identity, desktop package/crate names, config and keyring namespaces, native/web identification headers, test/build environment names and documentation. Historical validation entries retain the names used in their original runs. The launch brand board and proposed experience specification with Astra prompts are checked into the repository. Existing development desktop profiles need to reconnect and sign in with the new identity; client and server must be rebuilt together. See the desktop README for the transition.

On macOS arm64, root and desktop formatting checks, locked workspace check, standalone desktop all-target locked check, and desktop library tests (17 passed, 1 ignored real config probe) passed. The shared WASM/TypeScript/Vite production build passed after restoring the frontend dependencies using npm's local cache. Packaged app installation, server-backed end-user flows and production icon assets remain to be validated during the alpha work.

### 2027-01-01 · Graphite design handoff and frontend validation

[Specs 012–020](../specs/011-desktop-alpha-experience/#implementation-sequence) cover implementation through alpha qualification. The [review package](design/graphite/Graphite-review.md) includes the selected direction and remaining platform gaps. [Compatibility checks](../specs/012-graphite-foundations/VALIDATION.md) exercised the isolated UI in Chromium, WebKit, WKWebView and WebKitGTK. Packaged application validation remains in the plan.

### 2027-01-01 · Dependency refresh D1

On Rust 1.101.0, the root workspace resolved base64 0.23.1, rand 0.10.5, tokio-tungstenite 0.30.0, tower-http 0.7.1, web-transport-quinn 0.15.1, rustls-native-certs 0.8.5 and rpassword 8.0.0. Formatting, locked workspace check, locked all-target Clippy with warnings denied, the locked chat-core WASM check and all 122 default workspace tests passed using a disposable PostgreSQL 16-alpine container. All six WebTransport listener tests passed. The additional ignored-test run with four test threads passed 145 of 146 tests. `access_snapshot_aborted_on_change` timed out refreshing access and passed on an isolated retry. The container was removed.

Root `cargo audit` reported zero errors and one warning, down from two warnings. The `proc-macro-error2` path through WebTransport disappeared. `rustls-pemfile` 2.2.0 remains a direct dependency of server and client-transport; Cargo also flags the latter declaration as unused.

### 2027-01-01 · Dependency refresh D2

On Rust 1.101.0, the root workspace resolved argon2 0.6.0 and password-hash 0.6.1. A PHC fixture generated through production `hash_password` on argon2 0.5.3/password-hash 0.5.0 verified the known password and rejected an incorrect password before and after the upgrade. New hashes retain Argon2id v19, 19 MiB memory, two iterations, one lane, 16-byte random salts and 32-byte output. Formatting, locked workspace check, locked all-target Clippy with warnings denied, the locked chat-core WASM check and all 123 default workspace tests passed using a disposable PostgreSQL 16-alpine container. The ignored-test run with four test threads passed 145 of 146 tests, including HTTPS login with a newly generated hash. As in D1, `access_snapshot_aborted_on_change` timed out refreshing access and passed on an isolated retry. The container was removed.

Root `cargo audit` remains at zero errors and one warning for unmaintained `rustls-pemfile` 2.2.0.

### 2027-01-01 · Dependency refresh D3

On Linux x86_64, Rust 1.101.0, the standalone desktop workspace resolved reqwest 0.13.6, keyring 4.2.0 and rustls-native-certs 0.8.5. The native-certs update follows the existing client-transport dependency from D1. Reqwest uses explicit WebPKI roots, the Ring provider and HTTP/1.1 ALPN to retain its previous TLS configuration; webpki-roots 1.0.12 was already in the desktop lockfile. Keyring's v1 feature retains Secret Service on Linux and Keychain on macOS with the existing entry and error API. The upstream v1 store caches initialization failure for the process lifetime. Formatting, locked desktop check, locked all-target Clippy with warnings denied, all 25 runnable desktop tests (including persistence-failure fallback), and locked root workspace check passed. Three live HTTPS tests remain ignored. Desktop compilation used existing frontend build assets copied temporarily from the deps-refresh worktree with identical web and chat-core sources because wasm-bindgen was unavailable locally. Live keyring and macOS validation remain pending.

Desktop `cargo audit` fell from four vulnerabilities and five warnings to zero vulnerabilities and three warnings. Keyring 4.2.0 pulls zbus-secret-service-keyring-store 1.0.1 and secret-service 5.2.0, resolving zbus 5.19.3 and zvariant 5.15.3. The remaining warnings flag unmaintained zbus_names 4.3.5, zvariant 5.15.3 and zvariant_derive 5.15.1. No root workspace dependency declarations or lockfile changed.

### 2027-01-01 · Dependency refresh D4

On Linux x86_64, Rust 1.101.0, the root workspace resolved rustls 0.23.49 from 0.23.48. The coordinated wasm-bindgen update remained at 0.2.130 for wasm-bindgen, wasm-bindgen-macro, wasm-bindgen-macro-support and wasm-bindgen-shared, with js-sys and web-sys at 0.3.107. The root lockfile has no wasm-bindgen-futures entry. A precise update to 0.2.132 was rejected because chat-core pins `=0.2.130`. The family upgrade requires a coordinated manifest and CLI pin update (including the Dockerfile and desktop AppImage workflow), outside this lockfile-only slice.

Formatting, locked workspace check, locked all-target Clippy with warnings denied, the locked chat-core WASM check, and `npm ci` and the web production build passed using Node 26.14.0, npm 12.2.3 and newly installed wasm-bindgen-cli 0.2.130. All 123 default workspace tests passed against a disposable PostgreSQL 16-alpine container with four test threads. The ignored suite passed 145 of 146 tests. As in D1 and D2, `access_snapshot_aborted_on_change` timed out refreshing access and passed on an isolated retry. The container was removed and its absence verified.

Root `cargo audit` remained at zero vulnerabilities and one warning for unmaintained `rustls-pemfile` 2.2.0 (RUSTSEC-2025-0134).

### 2027-01-01 · Dependency refresh D5 · unsafe_code guardrail

Added `#![forbid(unsafe_code)]` to the server, chat-core, client-transport and desktop binary and library crate roots. On Linux x86_64 with Rust 1.101.0, formatting, locked workspace check, all-target Clippy with warnings denied, locked chat-core WASM check, core tests (62 passed), and locked desktop check and tests (25 passed, 3 ignored) all passed.

### 2027-01-01 · GitHub Actions CI-1

Added the pull-request and main-branch CI workflow with Ubuntu 24.04 workspace and desktop checks, PostgreSQL 16-alpine integration tests, root and desktop dependency audits, macOS 14 workspace and desktop checks, and a standalone web production build. Both desktop jobs build the shared frontend first because Tauri embeds `web/dist`. The ignored PostgreSQL suite runs once on Ubuntu with four test threads; the known `access_snapshot_aborted_on_change` flake may need a manual rerun.

On Fedora 45 x86_64, Rust 1.101.0, `cargo fmt --all --check`, PyYAML 6.0.3 parsing, and actionlint 1.7.12 in Docker passed. GitHub-hosted job execution remains unverified. The checked-out commit `5631c59` and the specified base `6673489` both pin wasm-bindgen 0.2.130 in chat-core and the root and desktop lockfiles. The requested CI CLI pin of 0.2.132 requires a matching library update before the frontend builds can succeed.

### 2027-01-01 · GitHub Actions CI-2

Added the server Docker image workflow for pull requests, main pushes, `v*.*.*` tags and manual dispatch. The read-only build job runs on every event; a dependent publish job with package write permission pushes `ghcr.io/${{ github.repository }}-server` to GHCR using `GITHUB_TOKEN` on non-PR events. Both jobs use the GitHub Actions BuildKit cache and target Linux amd64. Main pushes publish `latest` and `sha-<short>`, version tags publish the full SemVer and SHA tags, and manual branch dispatch publishes the SHA tag. ARM64 is deferred due to emulated Rust build cost. Docker action releases checked via `gh api` were setup-buildx v4.4.1, build-push v7.4.0, login v4.8.0 and metadata v6.2.0; the workflow uses their major tags.

On Fedora 45 x86_64 with Docker 29.10.2, `docker build --progress=plain -t squelch-server:ci-local .` passed with the existing Dockerfile, including Rust release compilation, WASM generation and the frontend production build. A disposable PostgreSQL 16-alpine container published on `127.0.0.1:55433`; the server image used host networking to bind `127.0.0.1:18443` in LoopbackDev mode without TLS or trusted-proxy settings. `/health` returned HTTP 204, `/` returned HTTP 200 with 444 bytes of HTML from the baked-in web distribution, `admin create-owner ci-test --password-stdin` printed `owner ci-test created`, and native login returned HTTP 200 with a session and nonempty token. Both containers and anonymous volumes were removed; the `squelch-server:ci-local` image was retained.

PyYAML 6.0.3 and Dockerized actionlint 1.7.12 passed. GitHub-hosted build, cache reuse and GHCR publication remain unverified.

### 2027-01-01 · GitHub Actions CI-3

Added the manually dispatched arm64 macOS DMG candidate workflow on macos-14 with a 60-minute timeout and read-only repository permissions. It uses the AppImage workflow's toolchain pins, per-artifact checksums and build metadata, private-repository artifact gate and optional age-encrypted tester delivery (one-day retention). The macOS build retains the overlay, CI mode, no-sign and locked flags from Spec 010's S1 build (documented in DESIGN.md and repeated in VALIDATION.md during S2), selecting only the dmg bundle. Verification copies the image outside the checkout, checks its SHA-256 and hdiutil integrity, mounts it read-only, inspects the bundled arm64 Mach-O executable and its expected ad-hoc signature without a team identifier, and detaches via an exit trap on failure. The configured minimum macOS version is 15.0, so the macOS 14 runner performs package inspection only.

The workflow assumes the default output path `desktop/src-tauri/target/release/bundle/dmg/*.dmg`, matching the S1/S2 evidence. If Tauri reports another output path on the runner, inspect its bundle log and the Cargo target directory for the generated DMG and align the metadata, verification, upload and encryption paths.

On Fedora 45 x86_64 at `505ddf0`, PyYAML 6.0.3, Bash syntax checks and Dockerized actionlint 1.7.12 passed for the new workflow. GitHub macOS execution remains unverified. A local offline locked Cargo metadata check for the standalone desktop manifest failed resolving wasm-bindgen: chat-core requires 0.2.132 while the desktop lockfile's js-sys 0.3.107 requires 0.2.130. The root WASM pin is aligned with the CLI, but the standalone desktop lockfile needs a coordinated update before the locked DMG build can succeed. That fix is outside CI-3's workflow-only implementation scope.

CI-1/CI-3 follow-up: switched both macOS jobs to `macos-15` after the PR #27 CI run failed on the unavailable `macos-14` runner.

### 2027-01-01 · GitHub Actions CI-4

Moved 12 SQLx tests to the ignored PostgreSQL tier (10 listed unit tests and two owner CLI integration tests). On Linux x86_64, the locked workspace tests without DATABASE_URL passed (113 passed, 158 ignored), all 12 retiered tests passed against disposable PostgreSQL 16-alpine, and formatting passed. The container was removed and the Ubuntu ignored-suite step is unchanged.
