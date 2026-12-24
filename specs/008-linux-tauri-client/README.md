---
status: planned
created: 2026-12-19
priority: high
tags:
- phase-1
- client
depends_on:
- '004'
parent: '001'
---

# Linux Tauri Client

> **Status**: planned · **Priority**: high · **Created**: 2026-12-19 · Parent: [001](../001-phase-1-first-usable-release/)

## Overview

Decision 024 selects Tauri, and Linux is the primary platform. Phase 1 ships a Linux AppImage desktop client distributed via GitHub Releases, combining the shared SolidJS UI (`web/`) with the native Rust `chat-core` and `client-transport` stack (validated in the 2026-12-06 experiment). Decision 032 records the accepted design; workspace isolation, `CoreBridge`, onboarding, keyring handling, and packaging are in [DESIGN.md](./DESIGN.md).

## Decisions (accepted, decision 032)

- **Workspace isolation:** Place the Tauri app in `desktop/src-tauri` **excluded** from root `Cargo.toml` workspace members (path deps on `chat-core` and `client-transport`) so headless/macOS `cargo test --workspace` never requires WebKitGTK headers.
- **`CoreBridge` adapter:** Thin TypeScript `CoreBridge` interface in `web/` with hand-maintained DTOs (defer `ts-rs`/`tauri-specta`) and two adapters (`wasmBridge` lazy-loading WASM in browsers; `tauriBridge` over Tauri `invoke`/`listen` in desktop). Zero duplicated business logic in TypeScript (decision 025).
- **Instance URL & OS keyring:** Single-instance `instance_url` saved in `$XDG_CONFIG_HOME/roomchord/config.json` (HTTPS required in release builds); session bearer token stored in Linux Secret Service via `keyring` (never plaintext on disk; explicit in-memory fallback with warning if no Secret Service daemon is available).
- **Packaging:** **AppImage only** for Phase 1, published via GitHub Releases (Flatpak and external distro repos deferred).
- **Sequencing:** Shell, bridge, native transport, onboarding, keyring, and AppImage packaging can start as soon as spec 004 lands; full Phase 1 end-to-end verification finishes after specs 005–007.

## Plan

Implementation slice order:

1. **`CoreBridge` refactor in `web/`:** Extract `CoreBridge` interface + `wasmBridge` (lazy WASM init) with zero regression to the browser client.
2. **Tauri crate & native controller (`desktop/src-tauri`):** Excluded Cargo package wired to `chat-core` + `client-transport` + `tauriBridge`, with XDG `config.json` and `keyring` Secret Service integration (plus ephemeral fallback warning).
3. **Instance onboarding & reconnect UX:** "Connect to an instance" URL screen (`/health` check), login/invite-registration/sign-out flows, and manual reconnect action clearing `004`'s WSS cooldown.
4. **AppImage packaging, Wayland/X11 check & metrics:** Configure AppImage bundling, verify on Fedora Wayland and X11, write install/run docs, and record startup/idle CPU/memory in `docs/roadmap.md`.

## Test

- [ ] Root `cargo clippy --workspace` and `cargo test --workspace` stay green without GTK/WebKitGTK; `desktop/src-tauri` builds and passes its own clippy/test suite
- [ ] AppImage installs/runs cleanly on Fedora (Wayland) and launches cleanly under X11 (`GDK_BACKEND=x11`)
- [ ] Instance URL onboarding persists `config.json`, stores session tokens only in OS Secret Service keyring, clears stale tokens on revocation/logout, and warns + falls back to in-memory-only when Secret Service is unavailable
- [ ] Native transport uses WebTransport when UDP is available and falls back to WSS on UDP-blocked networks
- [ ] All Phase 1 flows (auth, invites/roles, channels/DMs/threads, read state) work end-to-end in the desktop app once specs 005–007 land
- [ ] Cold startup time, idle RSS memory, and idle CPU % recorded in `docs/roadmap.md` validation log
