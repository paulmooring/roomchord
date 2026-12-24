# 008 Design: Linux Tauri Desktop Client

Parent: [README](./README.md) · Decision 032 · Transport crate: [004 DESIGN](../004-production-transport/DESIGN.md) · Auth & keyring: [002 DESIGN](../002-account-registration-and-login/DESIGN.md)

## Overview

Decision 024 selects Tauri with Linux as the primary desktop platform, and decision 025 keeps all domain logic and state in Rust while SolidJS remains thin presentation. Phase 1 ships a Linux AppImage distributed via GitHub Releases, using the shared SolidJS UI in `web/` backed by the native Rust `chat-core` + `client-transport` stack (avoiding WebKitGTK's missing WebTransport API).

## Workspace layout and build isolation

- **Location:** `desktop/src-tauri` — a standalone Cargo package **excluded** from the root workspace (`exclude = ["desktop/src-tauri"]` in root `Cargo.toml`).
- **Dependencies:** Depends on `chat-core = { path = "../../chat-core" }` and `client-transport = { path = "../../client-transport" }` (from spec 004), plus `tauri` (v2), `keyring` (Linux Secret Service), `directories` (XDG config), and `tokio`.
- **Why excluded from root workspace:** Headless CI runners and non-Linux hosts lack GTK/WebKitGTK system headers. Keeping `desktop/src-tauri` excluded lets `cargo clippy --workspace` and `cargo test --workspace` stay portable everywhere, while desktop builds run explicitly:
  - `cargo clippy --manifest-path desktop/src-tauri/Cargo.toml --all-targets --locked -- -D warnings`
  - `cargo test --manifest-path desktop/src-tauri/Cargo.toml --locked`
- **Single shared `web/dist` bundle:** `web/` detects the runtime environment (`"__TAURI_INTERNALS__" in window`) and lazy-imports `chat-core` WASM **only** when running in a browser. The Tauri desktop app loads `../../web/dist` directly and never compiles or instantiates WASM.

## Thin `CoreBridge` boundary (`web/` ↔ Rust)

Define `web/src/bridge/types.ts` containing a narrow `CoreBridge` interface and hand-maintained TypeScript DTOs matching `chat-core`'s JSON view and command shapes (deferring `ts-rs`/`tauri-specta` codegen until Phase 1 APIs settle):

- **Zero duplicated business logic (decision 025):** SolidJS subscribes to pushed `ViewState` snapshots and dispatches user intent commands (`connectInstance`, `login`, `register`, `logout`, `selectConversation`, `sendMessage`, `editMessage`, `deleteMessage`, `markRead`, `reconnect`, and `005`/`006` actions). All sync state, gap detection, retry backoff, unread math, and permission UI gating stay in Rust (`chat-core`).
- **`wasmBridge` (browser):** Loads `chat-core` WASM, drives browser `WebTransport` / `WebSocket` (`004`), and calls same-origin `/api/v1/*` with the `__Host-rc_session` cookie.
- **`tauriBridge` (desktop):** Thin wrapper calling Tauri `invoke("core_command", { cmd })` and subscribing to `listen("core:view_updated", handler)`.
- **Rust desktop controller (`desktop/src-tauri`):** Owns a single background Tokio task hosting `chat-core` state, `client-transport` (native Quinn WebTransport + WSS fallback), HTTPS `/api/v1/*` calls (`X-Roomchord-Client: native` + `Authorization: Bearer <token>`), and OS keyring access. Coalesces view updates before emitting `core:view_updated` over IPC; never streams raw media over Tauri IPC (decision 025).

## Instance URL onboarding and OS keyring storage

Unlike the browser client (which runs same-origin from the instance), the desktop app needs explicit instance configuration:

- **Config file:** Stored at `$XDG_CONFIG_HOME/roomchord/config.json` (fallback `~/.config/roomchord/config.json`, dir mode `0700`, file mode `0600`):
  ```json
  { "instance_url": "https://chat.example.com" }
  ```
  - Production builds require `https://` URLs (stripping trailing slash). Loopback `http://127.0.0.1:<port>` / `http://localhost:<port>` is permitted only in debug builds or via explicit dev flag (`ROOMCHORD_ALLOW_INSECURE_LOOPBACK=1`) for local development.
- **Session token storage (`002 DESIGN`):** Stored via the `keyring` crate backed by Linux Secret Service (D-Bus: GNOME Keyring / KWallet), using service `"roomchord"` and account key = normalized `instance_url`. Session tokens are **never** written to `config.json` or any plaintext file.
- **Startup and sign-out flow:**
  1. Launch loads `instance_url` from `config.json`. If unset, render the "Connect to an instance" screen, validate `GET <instance_url>/health` over TLS, persist `instance_url`, and proceed to Login / Register (supporting pasted invite URLs/tokens).
  2. If `instance_url` is set, read the bearer token from OS keyring. If present, fetch a connect ticket via `client-transport` and enter the chat view directly. If rejected (`401 invalid_credentials` / session revoked), delete the stale keyring entry and show Login (with a "Change instance" action).
  3. Explicit Sign Out calls `POST /api/v1/auth/logout`, deletes the keyring token, stops the realtime session, and returns to Login.
- **Missing Secret Service handling:** On minimal Linux window managers without an unlocked Secret Service daemon, surface a clear warning banner instead of falling back to plaintext disk storage, and offer an explicit **ephemeral session** option (token kept strictly in RAM for the process lifetime).
- **Manual reconnect:** Expose a UI reconnect action that clears `client-transport`'s 10-minute WSS fallback cooldown (`004 DESIGN`), allowing users to immediately re-probe WebTransport after switching networks.

## Wayland, X11 and resource validation

- **Display servers:** Verify clean launch, input, copy/paste, and window resizing under both Wayland (primary target: Fedora Wayland, `GDK_BACKEND=wayland`) and X11 (`GDK_BACKEND=x11`). Document any required WebKitGTK/GPU notes in install docs without breaking default Wayland operation.
- **Resource measurements:** Record cold startup time to login/chat ready, idle RSS memory (main + WebKitGTK processes), and idle CPU % on Fedora Wayland in `docs/roadmap.md`.

## Packaging and distribution (Phase 1)

- **Format:** **AppImage only** (`bundle.targets = ["appimage"]` in `desktop/src-tauri/tauri.conf.json`), published as release assets on **GitHub Releases**. Flatpak and distro package repositories (`.rpm`/`.deb`/COPR/Flathub) are deferred past Phase 1.
- **Build flow:** `npm --prefix web run build && cargo tauri build --bundles appimage` (documented in `README.md` / `desktop/README.md`, including Linux prerequisites and `chmod +x` run instructions).

## Delivery sequencing

- Core shell, `CoreBridge`, native `client-transport` wiring, instance onboarding, OS keyring, and AppImage packaging can begin immediately once **Spec 004** lands.
- Full end-to-end Phase 1 desktop verification (`Test` checklist item for all Phase 1 flows) completes once **Specs 005–007** are merged.

## Open for later phases

Flatpak packaging (with `org.freedesktop.portal.Secret`), multi-instance simultaneous profiles and home-instance config sync, OS desktop notifications, system tray, auto-updater, macOS and Windows builds, native media integration (`009`).
