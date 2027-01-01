# Spec 008 validation

## S1–S3 scope

Verified on 2026-12-31 on macOS arm64, Rust 1.100.1, Node.js 26.15.1 and npm 11.21.3. The baseline is `9b08268` (S1–S2) with the S3 working-tree changes.

| Slice | Evidence |
| --- | --- |
| S1 — CoreBridge | Production WASM/SolidJS build and both existing browser regression harnesses passed. A separate Chromium mock WebSocket probe verified that manual reconnect fetches a fresh connect ticket and uses it in a new hello. |
| S2 — Tauri controller | The standalone desktop test suite passed headlessly. Tests cover chat command dispatch, coalesced views, native HTTP headers and origin constraints, URL normalization, XDG config round-trip and permissions, and unavailable-keyring selection with isolated ephemeral storage. The root workspace check passed with the desktop package excluded. |
| S3 — Onboarding and auth | Controller tests passed for known-field login/registration request bodies, token extraction and storage in an ephemeral store, token-free success metadata, and missing-token/error responses leaving the store empty. The XDG test covers clearing the persisted instance. A one-off Chromium probe using mocked Tauri IPC passed for onboarding, health-check failure feedback, Change instance, invalid credentials, pasted invite URL registration, manual reconnect dispatch, session loss, subsequent login and sign out. |

## Verification gate

Commands run from the repository root unless otherwise stated.

| Command | Result |
| --- | --- |
| `cargo test --manifest-path desktop/src-tauri/Cargo.toml --locked` | Passed, 10 unit tests, 0 failures, 0 ignored; binary and doc-tests had 0 tests. |
| `cargo clippy --manifest-path desktop/src-tauri/Cargo.toml --all-targets --locked -- -D warnings` | Passed after correcting an initial Clippy warning in auth error mapping. |
| `cargo fmt --manifest-path desktop/src-tauri/Cargo.toml --check` | Passed. |
| `cargo check --workspace --locked` | Passed. |
| `cargo fmt --all --check` | Passed. |
| `npm --prefix web run build` | Passed, including locked release WASM build, TypeScript check and Vite production build. |
| `node web/tests/spec007-read-browser.mjs` | Passed (unread indicators, viewport-gated reads, mobile short and tall replies, modal occlusion, debounce, immediate navigation flush and live remote read state). |
| `node web/tests/spec006-review-browser.mjs` | Passed (scoped Edit/Roles, tombstone rendering and snapshot creator Archive). |
| `git diff --check` | Passed. |

The browser harnesses and one-off probes ran against Vite preview at `http://127.0.0.1:4173` using Chromium. Preview was started from `web/` with `npm --prefix web exec -- vite preview --host 127.0.0.1 --port 4173 --strictPort` and stopped after verification.

## Remaining validation limits

The controller tests use an ephemeral token store and a fake unavailable keyring. The real Linux Secret Service daemon, real native login/registration against a running HTTPS instance, and native WebTransport/WSS reconnection over changing networks were not exercised here. The existing native realtime transport requires HTTPS, including when debug loopback HTTP is permitted for health checks and auth.

The Tauri GUI, AppImage launch, Fedora Wayland/X11 behavior and resource measurements remain unverified on this macOS arm64 host. S4 packaging and metrics are outside this slice.
