# Design decision log

All entries below reflect decisions accepted in the planning conversation, consolidated with later amendments. Conditional decisions explicitly retain their validation gates. Numbers are stable references, not implementation order. See requirements and architecture for fuller detail.

| ID | Decision | Accepted outcome |
| --- | --- | --- |
| 001 | Client profiles | Independent instance-local accounts; any compatible home instance syncs configuration, never secondary credentials. Official instance is default only. Direct connections, partial connectivity, no federation. No instance registry or required official infrastructure contact. Device-local and encrypted config options remain to evaluate. |
| 002 | Unified conversations | Persistent text with optional ephemeral media; channels, DMs, group DMs share implementation. Calls/rooms differ in UX and notifications, not media model. No durable media. Multiple simultaneous sessions and call metadata deferred. |
| 003 | RBAC | Additive scoped granular permissions; default Owner, Mod (admin + moderator), User. Custom roles, multiple roles, protected ownership, no delegation beyond authority. No explicit denies/individual overrides initially. |
| 004 | Invitation-based membership | No discovery directory. Direct or external link invitations; existing members may invite by default. Approval required by default, Owner/Mod approves. Toggle approval off for immediate joining via invitation, not discoverability. Links discover instances directly. No global registry. |
| 005 | Relationships and discovery | Same instance required; no friendship/shared community prerequisite for DM if privacy permits. Mutual friendships, blocking, shared-community discovery or exact local identity lookup. No user directory, no browsing unjoined communities. |
| 006 | Gaming | Optional per instance/community/user. Steam first; linked profile identity and opt-in sharing, library matching, provider-independent LFG and active groups. Generalized community LFG routes to channels. No Steam prerequisite. Other providers later. |
| 007 | Presence | Instance-local, independent attributes, client bulk controls. Gaming must not be published to disabled instances or shown in disabled communities; policy/privacy overrides bulk. |
| 008 | Messaging and threads | Markdown/code, attachments, GIF/GIPHY, previews, reactions/emotes, mentions including here/channel, edits/deletion/pins, replies/links, search/read state. Threads in all conversation contexts, inherited access, archive, no nesting initially. AI agents phase two. |
| 009 | Notifications | Slack-inspired configurable cross-device notifications and unread state, phone-like DM calls. Explicit interactions, not engagement bait. LFG opt-in. |
| 010 | Extensibility | Open source and documented protocol, third-party clients permitted, webhooks. Clean boundaries. Formal SDK/plugin/bot frameworks deferred. |
| 011 | Client technology principles | Shared web-compatible UI, native adapters, Linux first-class, low resource overhead/stability. Desktop/mobile/web support. Superseded in specific implementation by 024–025. |
| 012 | Scalability/deployment | Modular single binary/container default plus persistence; runtime roles for optional distribution. Instance/community/media boundaries, communities assigned to workers (multiple per worker), no intra-community sharding requirement. ~500 members/~50 concurrent media participants per community. |
| 013 | Persistence | Amended: PostgreSQL only, SQLx handwritten SQL/no ORM, migrations, Docker testing. Local/S3 object storage, in-memory ephemeral state. Message persistence independently replaceable; avoid cross-domain schema coupling; document transactional dependencies. SQLite explicitly removed. |
| 014 | Security/privacy | TLS mandatory, operator trusted phase one, infrastructure at-rest encryption, server authorization. Future E2EE per conversation, mode at creation, encrypted objects, MLS candidate, media E2EE separate. Opaque versioned payloads, metadata/content separation, device model. |
| 015 | Reliability | Durable acknowledged messages, per-conversation order, retry idempotency, reconnect/resync, failure isolation, backup/restore. Offline-tolerant with flexible cache/queue scope; HA optional. |
| 016 | Component boundaries | Ordinary modules/functions, not runtime services. Only instance/community/media designed for factoring out; message persistence boundary internal. No mandatory RPC/brokers/distributed coordination. |
| 017 | Conversation model | Single entity abstraction; channels with permission-derived membership, DMs explicit, threads parent access. Familiar Discord/Slack UX hides abstraction. |
| 018 | Entity IDs | Immutable application-generated UUIDv7, client instance context, mutable names. Ordering independent of timestamps. |
| 019 | Application communication | Preferred WebTransport unified session, conditional on validation; request streams, reliable event streams, optional datagrams; separate MoQ media; HTTPS bootstrap/assets/webhooks/possibly objects. Durable state authoritative. |
| 020 | State sync | Snapshot + incremental changes + selective resync. No permanent event log requirement. Exact consistency/gap mechanisms open. |
| 021 | Media requirements | Voice/video/screen/game streaming, 1080p30 camera/1080p60 screen defaults, operator-configurable limits, no arbitrary ceiling, audio processing, quality adaptation, hardware acceleration, mobile compatibility mandatory. Adopt high-level stack, not raw media transport. |
| 022 | Media selection | moq.dev preferred and accepted subject to implementation validation. LiveKit fallback if essential requirement fails or custom effort excessive. Embed relay where practical; optional separate deployment. |
| 023 | Backend stack | Rust, Tokio, Axum/Tower, moq.dev WebTransport ecosystem, PostgreSQL/SQLx, Apache object_store, Serde, tracing, Cargo workspace, Docker Compose. Stack direction accepted through subsequent discussion; precise QUIC implementation/listener integration open. |
| 024 | Client framework | Tauri selected; shared web UI; alternate Tauri 3 rendering runtime potential upgrade not requirement. Native desktop/mobile media integration validation. |
| 025 | Client logic and UI | SolidJS thin presentation, TypeScript/HTML/CSS, Rust client core native/WASM, platform adapters, native/browser MoQ libraries. No duplicated business logic; keep media off UI IPC. |

## Cross-cutting selection principle

Prefer modern and emerging technologies when they meet functional requirements and architectural simplicity. Learning and experimentation are project goals; maturity is not automatically decisive. Prefer reusable complete libraries over reinventing subsystems. Fall back to established solutions only when required by compatibility, capability or disproportionate implementation cost.
