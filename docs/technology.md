# Technology selections and validation

## Stack

| Area | Selection / status |
| --- | --- |
| Backend | Rust, Tokio, Axum/Tower for conventional HTTP |
| Transport | moq.dev WebTransport ecosystem preferred, conditional on validation; Quinn vs Noq unresolved |
| Media | moq.dev/hang preferred; LiveKit fallback; no custom raw transport media stack |
| SQL | PostgreSQL hard dependency, SQLx handwritten SQL, explicit migrations, no ORM |
| Objects | Apache `object_store`, local filesystem or S3-compatible |
| Serialization | Serde; application wire encoding not finalized |
| Identifiers | UUIDv7 |
| Instrumentation | `tracing`, optional OpenTelemetry |
| Build | Cargo workspace; exact crate layout open |
| Native client | Tauri; Tauri 3 alternate rendering runtime potential upgrade |
| Browser client | Rust WASM core and shared SolidJS presentation |
| UI | SolidJS, TypeScript, HTML, CSS |
| Gaming | Steam, optional |
| GIFs | GIPHY, optional instance integration |
| Development | Docker Compose, containerized PostgreSQL tests |

The local scaffold uses `anyhow` for application errors, `tracing-subscriber` for logs, and Vite with TypeScript and npm for the web UI. See the toolchain pins and lockfiles for versions. Configuration format and binding generation remain open. Add dependencies as concrete needs arise.

## Why MoQ

The media evaluation favored moq.dev over LiveKit because of QUIC publish/subscribe, native Rust and TypeScript ecosystem, potential embedded relay, independent relay scaling, scoped authorization and relatively straightforward outbound client-server topology. LiveKit has a more integrated conferencing stack, stronger established mobile SDKs and benchmarking ecosystem, but conventionally requires a separate media process and WebRTC signaling/NAT infrastructure. Jitsi was considered and deprioritized because of its meeting-oriented abstractions and additional cooperating services. Neither raw WebTransport nor raw WebRTC is an acceptable standalone media stack for our scope.

Application owns identity, RBAC, conversation/session lifecycle and UI. Adopt media distribution, capture, playback, codecs, jitter buffering and adaptation from existing libraries as far as practical. Server policy enforcement and active revocation must work for untrusted clients. Embedded relay is preferred only if it integrates cleanly and does not compromise isolation. Separate media process remains a valid configuration.

## Evidence status and references

Prior discussion was based on documentation and source descriptions, not compiled prototypes or benchmarks. Library names, API availability and protocol drafts are evolving; verify against the pinned versions used for experiments. In particular, native MoQ audio/video capabilities, browser fallback, embedding, mobile bindings, relay policy and E2EE support must not be assumed complete solely from earlier evaluation. No comparative performance result has been established.

Upstream starting points (not pinned evidence):

- [moq.dev](https://moq.dev/) and [hang.live](https://hang.live/)
- [MoQ WebTransport Rust ecosystem](https://github.com/moq-dev/web-transport)
- [IETF MOQT drafts](https://datatracker.ietf.org/doc/draft-ietf-moq-transport/)
- [LiveKit documentation](https://docs.livekit.io/)
- [Tauri documentation](https://v2.tauri.app/) and [SolidJS](https://docs.solidjs.com/)
- [Tokio](https://tokio.rs/), [Axum](https://docs.rs/axum/), [SQLx](https://github.com/launchbadge/sqlx), [object_store](https://docs.rs/object_store/)
- [Steam Web API](https://partner.steamgames.com/doc/webapi), [Steam authentication](https://partner.steamgames.com/doc/features/auth)
- [RFC 9420: MLS](https://www.rfc-editor.org/rfc/rfc9420.html)
- [Discord message storage engineering discussion](https://discord.com/blog/how-discord-stores-trillions-of-messages)

Steam OpenID verifies identity, not OAuth-style delegated access to private library data. `GetOwnedGames`, `GetPlayerSummaries` and `GetRecentlyPlayedGames` are candidate endpoints; visibility and rate limits must be validated. Store metadata/classification may depend on unofficial endpoints: treat as optional enrichment. Each instance operates its own integration, likely with its own API key; no central proxy. Polling is a candidate for presence; local detection may be added. GIPHY terms, keys and privacy need validation.

## Validation gates

| Experiment | Success criteria / questions |
| --- | --- |
| Native Linux voice | Mic/playback, AEC, noise suppression, AGC, device switching, voice controls; conversational latency |
| Wayland game streaming | Window/display capture, game audio, 1080p60, hardware encoding, stable rendering in Tauri |
| Media quality | 1440p/4K where supported, adaptive quality, multiple publishers and independent selective subscriptions |
| Mobile | Verify viable iOS and Android capture/playback, native integration and OS background constraints; no fundamental blocker |
| Web | WASM core and browser transport/media, Safari/WebKit compatibility; no native-only dependencies in shared core |
| Network degradation | Loss, congestion, Wi-Fi/cellular changes, UDP-blocked network, recovery and fallback |
| Server media | Embed relay in Rust if practical, authorization revocation, quotas against untrusted clients, graceful shutdown, cache bounds, failure isolation |
| Load | ~50 media participants per community across plausible publish/subscribe mixes; CPU, RAM, network and messaging responsiveness |
| Listener integration | Axum HTTPS, app WebTransport and MoQ endpoints; shared runtime/listener only if supported cleanly; TLS and fallback |
| Client architecture | Rust native/WASM portability, type bindings and narrow IPC, avoid raw frames over IPC; measure startup/idle CPU/memory |
| Steam | Identity, library visibility, provider metadata and activity; privacy, rate limits, no required integration |

Record environment, pinned dependencies, reproduction steps, observations, measurements and limitations when running experiments. Prefer small prototypes over building parallel full applications. LiveKit is fallback if MoQ fails a must-have or requires disproportionate custom work. No need to broaden candidates unless both fail. WebTransport remains conditional independently of MoQ; evaluate fallback only if required.

## Graphite frontend compatibility

[Spec 012 validation](../specs/012-graphite-foundations/VALIDATION.md) records the Solid 2, Vite, dialog, icon, typography, browser and native webview probes. Use these results when implementing the [desktop sequence](../specs/011-desktop-alpha-experience/#implementation-sequence). The candidates remain provisional.
