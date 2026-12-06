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

## Later work / non-goals

Phase two: AI agents as first-class participants; optional conversation E2EE (MLS candidate, encrypted attachments, media encryption separately evaluated). Additional providers, richer first-party integrations, formal SDKs/bot APIs/plugins, optional SSO, distributed deployment and separate message storage can follow actual need. No federation or global registries, offline-first conflict resolution, engagement manipulation, SQLite, custom media protocol or speculative hyperscale infrastructure.

## Validation record

Add dated entries as evidence is obtained. Suggested fields are requirement or decision, version and environment, procedure, observed result, limitations, and follow-up or decision amendment.

### 2026-12-05 · Local development bootstrap

On Fedora 44 (x86-64), Rust 1.100.1 passed formatting, Clippy and the isolated SQLx test against PostgreSQL 19.0 under Docker Compose 5.8.1. The test verified migration tracking and both readiness outcomes. Node.js 26.14.0 and npm 12.2.3 installed the locked frontend dependencies and passed the TypeScript and Vite build. In headless Chrome, the development page rendered “Server ready” through the Vite proxy, Axum and PostgreSQL. Follow the commands in [README.md](../README.md) to reproduce the setup.

The migration directory is ready for the first application schema. Tauri, native/WASM client portability, WebTransport and media still need their own experiments.
