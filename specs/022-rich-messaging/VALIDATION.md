# Spec 022 validation

Implemented in the shared Rust client, Rust server, PostgreSQL schema and Solid Graphite presentation. The original Spec 021 client and domain plumbing remain the common entry points for Tauri and browser clients.

## Build and regression evidence

- `cargo fmt --all --check` and `git diff --check` passed.
- `cargo test --workspace --locked` passed with 65 chat-core tests and 52 server tests in the default tier.
- The full ignored PostgreSQL tier ran against a disposable PostgreSQL 19 instance with the new migration. All 157 server integration tests and both owner-bootstrap integration tests passed after the final asynchronous WebSocket handoff change.
- `npm --prefix web run build` passed using the pinned wasm-bindgen 0.2.132 CLI, including the TypeScript check, WASM release build and production Vite assets.
- `cargo check --manifest-path desktop/src-tauri/Cargo.toml --locked` passed against the native Tauri controller and shared core.
- Renderer regression journeys for Specs 012, 014–019, 021 and 022 passed, including WebKit accessibility and performance and production CSP assertions. The older Spec 013 category-form fixture timed out on the same locator on both the pre-022 committed frontend and the new frontend; the current Spec 021 inline category workflow passes. The 1,000-message timeline fixture rendered in 31 ms with bounded DOM, and the separate WebKit performance fixture reported 8 ms P95 scroll frame time with no listener growth.
- `web/tests/spec021-refinement-native.mjs` passed for safe Markdown, formatting, emoji, navigation, replies, profile and feedback. `web/tests/spec022-rich-native.mjs` passed for inline GIF rendering, preview dismissal, visibility-triggered metadata requests, GIPHY selection through the IPC boundary, and absence of direct external browser asset requests.
- `web/tests/spec022-rich-browser.mjs` passed using the freshly built local TLS server, WebSocket fallback, production WASM and a disposable authenticated instance. It covered persistent reactions across reload, pin and unpin, pinned-message navigation, combined search filters, opt-in private-message UI defaults, bounded message context and return to latest, authorized mention suggestions and description editing. The opt-in `SQUELCH_TEST_PUBLIC_PREVIEW=1` smoke test fetched public metadata from example.com through the instance and successfully dismissed the preview. The test uses unique example messages so it is repeatable.

## Server and core acceptance

- The new integration scenario uses authenticated WebSocket and WebTransport clients concurrently. It verifies separate online and offline mass mention audiences, recipient IDs, reaction counts and replay, moderation authorization for pins, persisted channel descriptions, mention candidate visibility, and rejection of a private-address preview. Thread and group-DM search results, private opt-in, combined filters, 30-row pagination, edits, deletion and member access revocation are covered against PostgreSQL.
- The core regression test opens an older search result using bounded context, prevents automatic catch-up through the intervening history, returns to the latest messages and clears search data on invalidation. The production browser reload also verifies reaction persistence. Existing snapshot/access and history frame-boundary integration tests pass with the added fields.
- Preview URL tests cover loopback and noncanonical IPv4 forms, link-local metadata service addresses, private IPv4, shared carrier addresses, mapped IPv6, unique-local IPv6, nonstandard ports, user information and local hostnames. All resolved addresses must pass the public-IP policy before an HTTP connection is attempted. Redirects repeat validation and use the pinned vetted address set; proxy and automatic redirect behavior are disabled. The same outbound client uses the already accepted ring TLS provider. WebSocket requests execute external I/O off the receive loop and recheck access and message version at response handoff.

## Qualification boundaries

- The optional GIPHY integration requires an operator-provided key. Search/selection and in-app GIF rendering were exercised with a deterministic synthetic fixture. A live keyed GIPHY API search was not run on the disposable instance. The public example-page metadata check used a real outbound TLS request.
- Preview metadata is deliberately small, and oversized or unsupported GIFs remain ordinary clickable links. Community-uploaded custom emotes, offline OS notification delivery, finer RBAC, user preview preferences and expanded search filters remain their specified follow-up work.
- No alpha DMG or AppImage was published in this implementation pass. Physical Fedora and Mac inspection remains part of alpha qualification.
