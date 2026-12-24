# Architecture and non-functional requirements

## System topology

A conventional server-centric communication application with a multi-instance client, not a distributed social network. Instances are autonomous and equivalent. Clients authenticate independently to each instance; no inter-instance trust, communication or federation is required. A home instance stores client profile configuration. The client handles partial connectivity as normal operation.

```mermaid
flowchart TD
  UI[SolidJS presentation] --> Core[Rust client core: native or WASM]
  Core --> AI
  Core --> BI
  subgraph A[Instance A: home]
    AI[Identity and social] --- AC[Community workloads]
    AC --- AM[Media relay]
    AI --- AP[(PostgreSQL)]
    AC --- AP
  end
  subgraph B[Instance B: independent]
    BI[Identity and social] --- BC[Community workloads]
    BC --- BM[Media relay]
    BI --- BP[(PostgreSQL)]
    BC --- BP
  end
```

## Runtime and scaling

Default: one application binary/container with all functionality, plus PostgreSQL; filesystem object storage by default. Docker Compose for local development and simple deployment. No mandatory Redis, message broker, separate search engine, service discovery or distributed coordination. Runtime-selectable roles are preferred to separate builds; compile-time features may be useful to exclude dependencies but are not required. A modular application, not microservices running in one process.

Three possible deployment boundaries:

| Boundary | Responsibilities | Scaling motivation |
| --- | --- | --- |
| Instance | Identity, accounts/auth, devices, profiles, home configuration, friends, blocking, DMs, presence | Shared instance-wide functionality |
| Community | Membership, permissions, invitations, categories, channels, community messages, community gaming/LFG | Partition workloads by community |
| Media | Session management, authorization and relay | Independent bandwidth, compute and security isolation |

Each worker may host multiple communities. A community's messaging workload need not be distributed over multiple workers. Large/active communities can receive dedicated workers. Media may be scaled separately, including for private conversations. Exact routing, worker assignment and state management are deferred. Ordinary functions/modules are default; explicit interfaces protect meaningful boundaries; asynchronous events only where useful. No internal RPC unless deployment requires it. Preserve transactionality where practical. Internal module/crate layout should emerge from implementation.

Design targets (not hard limits): ~500 members per community; ~50 concurrent media participants across a community; many communities per instance through horizontal workload distribution. Media demand depends on simultaneous publishers, subscriber count, resolution/bitrate and voice fan-out; 50 users is not a guarantee of 50 simultaneous 4K publishers. No hyperscale/intra-community sharding requirement.

## Domain model

- User/account, device, instance (client context), client profile, friendship and blocking.
- Community, category, membership, role and scoped permission, invitation and approval request.
- Conversation (channel, DM, group DM, thread). Channels have organizational metadata and effective membership from RBAC. Private conversations have explicit participants. Threads are conversations with a parent, inheriting its access. No need for separate one-to-one channel and conversation entities. Shared messaging and media implementation, context-specific authorization and UI.
- Message, reaction, read state, attachment metadata, notification preference.
- Ephemeral media session and streams; gaming provider identity/library, LFG, activity and session association.

This is a conceptual model, not a prescribed database schema. All durable entities use immutable application-generated UUIDv7. Names are mutable. Client references preserve instance context. Conversation ordering is explicitly guaranteed, not inferred solely from UUID timestamps. Exact sequencing and IDs for transient entities remain implementation decisions.

## Persistence

PostgreSQL is the only SQL backend and hard dependency. SQLx with handwritten parameterized SQL, compile-time checking where practical, and explicit versioned migrations. No SQLite, ORM or database portability layer. Test against containerized PostgreSQL. Use PostgreSQL-native functionality where useful. Store structured durable data in SQL; object bytes (attachments, avatars, emotes) in local filesystem or S3-compatible storage through Apache `object_store`; SQL owns metadata/access. Prefer in-memory transient state (presence, typing, sessions), recoverable or disposable. No durable media recordings.

Message storage must be independently replaceable in the future, e.g. with ScyllaDB for high message workloads. Messaging owns message persistence; unrelated modules should not depend directly on its tables, cross-domain joins or foreign-key dependencies that prevent relocation. Use stable IDs and conversation-scoped cursor pagination. Document atomicity dependencies across persistence, metadata and event publication. Avoid speculative generic repositories, multiple backends, or distributed transactions. This is a code/data ownership boundary, not a requirement for a message service.

The v2 request layer commits the account-scoped dedup record and the messaging module's append in the same PostgreSQL transaction. The original acknowledgement and conversation routing metadata are stored together, and dedup records older than 24 hours are purged hourly. A future independent message store must support idempotent append keyed by account and request ID or an equivalent outbox to preserve this guarantee. Publication follows confirmed commit; an uncertain commit signals the affected audience to resync (the server-driven snapshot state machine is implemented in Spec 003 slice 5). The legacy message request-ID column and index remain until cutover; v2 appends use an independently generated value for that column.

## Application communication and synchronization

Three patterns: transactional request-response, live events, latency-sensitive media. Preferred transport is unified WebTransport per connected instance, conditional on platform/library validation. Short-lived bidirectional streams for requests, long-lived reliable streams for changes, optional unreliable datagrams for transient signals (typing). Separate MoQ sessions for media. Conventional HTTPS for bootstrap/auth, web assets, webhooks and potentially object transfers. Application semantics independent of transport. Avoid redundant parallel transport implementations unless required for compatibility. QUIC migration may help with network changes, but does not replace reconnection. UDP restrictions, WebKit reliability and fallback need testing.

The server is authoritative. The broader client will take an initial snapshot of memberships, channels, friends, unread and relevant presence, load message histories on demand, and apply incremental updates. On reconnect it will recover missed state or selectively refresh from durable storage. The first implementation covers the single-channel message path below.

### Local messaging protocol

The first slice defines JSON version 1 in `chat-core`. Each `/chat` WebSocket text frame contains one request or event. The local operator provisions an account and an expiring device token for the single `#general` channel. PostgreSQL stores a hash of the token and the server checks session validity and channel membership before sending or reading messages.

| Message | Fields and behavior |
| --- | --- |
| `open` | `version`, `token`, and `after`. Use cursor 0 for all history or the last applied message sequence to resume. |
| `ready` | `channel`. The server accepted the device session and follows with history and live `messages`. |
| `send` | `request_id` UUID and `body`. Use the same ID and body when retrying. |
| `ack` / `rejected` | `request_id`, with a `reason` for rejections. An acknowledgement means the message is durable, including a replay of a previously committed request. Using the same ID with a different body is rejected. |
| `messages` | An ordered batch containing message IDs, per-channel sequences, authors and bodies. The cursor advances as the client applies each message. |
| `error` | `reason` for an application-level session error, followed by connection close. |

The server serializes writes per channel with a PostgreSQL row lock. It commits the sequence and message together. After commit, an in-process signal wakes readers, which fetch by cursor from the message store. Reconnecting reads PostgreSQL directly. The Rust client keeps its cursor and unacknowledged send in memory for reconnects. The v1 WebSocket adapter is loopback-only for this slice.

## Reliability

Acknowledged messages survive server restart; consistent per-conversation ordering; retry idempotency; automatic reconnect and missed-state recovery. Other instances remain usable during a failure; media failures must not interrupt messaging; recover ephemeral state where possible. Backup and restore all durable data including objects. Offline-tolerant not offline-first: cached history and queued composition desirable, flexible initial scope; no general offline state mutations/conflict resolution. HA deployment-dependent; no guaranteed zero downtime. Durability distinct from availability.

## Security and privacy

Trust instance operator with communication content in phase one. TLS mandatory, encryption at rest via deployment infrastructure. Server-side authorization; clients untrusted, including third-party clients. Instance-local authentication and credentials. Home instance never stores secondary access credentials. External integrations explicitly authorized/scoped; no disclosure of private instance information to official services. Secure platform credential storage, device lifecycle, membership revocation and safe link previews require implementation design.

Phase two: optional conversation-scoped E2EE (mode set at creation), encrypted attachments, clear limits of metadata privacy and server-side functionality; MLS (RFC 9420) candidate. Media E2EE separately evaluated. Prepare now by separating routing metadata from versioned opaque-capable payloads, separating content processing (search/previews) from delivery, and modeling devices independently. Do not implement cryptography prematurely. Device enrollment/recovery, key verification, group changes/history and agent participation are deferred.

## Client architecture and performance

Rust core owns connection/session management, authentication, protocol handling, state synchronization, caching, unread calculations, gaming and notification domain logic. Native core via Tauri IPC, browser core via WASM bindings. SolidJS/TypeScript/HTML/CSS only presentation, local UI state, user interaction and necessary platform glue. Narrow platform adapters for networking, storage, credential management, notifications and media. Prefer generated Rust-to-TS bindings where practical. No duplicate domain logic; do not ship raw media frames/samples over ordinary UI IPC. Native MoQ media pipeline where webviews are insufficient, browser MoQ/JS APIs as needed. Web app built as assets served by instances. Tauri chosen, Tauri 3/alternative webview a possible future upgrade rather than initial dependency.

Linux primary development/release platform; Wayland, X11, PipeWire capture/audio, device changes, push-to-talk and global shortcuts subject to OS support. Windows, macOS, web, iOS, Android first-class compatibility goals; mobile implementation may be deferred but technology must not block media on mobile. Desktop/web phase one is provisional. Feature parity is not artificial: browser/OS limits may differ. Proposed, unbenchmarked desktop targets: <200 MB idle process-tree memory, <1% of one core average idle CPU, <2 s cold startup, minimal minimized overhead, negligible gaming impact when not processing media. Prioritize stability and resource utilization over exact targets. Isolate lifecycle of network, media and UI.

## Media requirements

Low-latency voice; default camera 1080p30 and screen/game 1080p60. Operator-configurable limits, no arbitrary application cap on 1440p/4K or FPS. Actual quality depends on hardware/network/codecs/policy. Window/full-display capture and game/application audio; concurrent publishers, selective video subscriptions, independent publish/view quality (simulcast/SVC/equivalent where practical). Echo cancellation, noise suppression, gain control, push-to-talk, voice activation, per-user volumes, hardware encoding/decoding where available and dynamic network adaptation. Mobile compatibility mandatory even if deferred. Adopt high-level media libraries rather than implementing media processing/transport from scratch. Server enforces limits and revocation; UI-only restrictions insufficient. See technology and validation notes.
