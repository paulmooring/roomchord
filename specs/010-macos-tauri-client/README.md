---
status: proposed
created: 2026-12-31
priority: medium
tags:
- phase-1
- client
- macos
depends_on:
- '008'
parent: '001'
---

# macOS Tauri Client

> **Status**: proposed · **Priority**: medium · **Created**: 2026-12-31 · Parent: [001](../001-phase-1-first-usable-release/) · Proposed addition, not a Linux release gate

## Overview

Add an Apple Silicon macOS build of the same Roomchord desktop client. The standalone crate already builds and passes its 13 unit tests and all-target Clippy on this Mac. That is compile/test evidence, not proof of a working installed GUI, Keychain, live chat, or public distribution. A local `.app` is a small packaging slice. A supported public `.dmg` adds signing, notarization, compatibility and release validation. See [DESIGN.md](./DESIGN.md) for the gap analysis and release gates.

## Local implementation approval (2026-12-31)

Paul approved local-only S1/S2 on this Apple Silicon Mac without Apple Developer Program enrollment, a signing identity or notarization. S1 and the local-baseline S2 qualification have landed on this branch. Remaining S2 interactive and transport gates are tracked in [VALIDATION.md](./VALIDATION.md). S3 (public signing/notarization) and S4 (release CI/publishing) are deferred pending a future enrollment decision. The proposed public distribution amendment to Decision 032 remains unaccepted.

## Decisions (proposed, not accepted)

- **PROPOSED Decision 0xx — Amend 032 for macOS:** Keep Linux primary and AppImage its only Phase 1 format. Permit a non-blocking Apple Silicon macOS `.dmg` on GitHub Releases once its own gates pass. Preserve the workspace, shared UI/IPC, native transport and Linux storage contract. This explicitly reverses the macOS deferral in 008, not the Windows deferral.
- **PROPOSED Decision 0xy — Support envelope and storage:** First release `aarch64-apple-darwin` only. Target macOS 15.0 as a candidate, not a promise until validated; keep platform-native path `~/Library/Application Support/gg.pwm.roomchord/config.json`, login Keychain (`roomchord` / normalized instance origin), ephemeral fallback and normal macOS chrome.
- **PROPOSED Decision 0xz — Distribution and signing:** Direct download, no App Store or updater. Validate a Developer ID-signed, notarized and stapled DMG; sign locally first. Move signing to protected GitHub Actions only if recurring release work justifies it. Without paid credentials, stop at a local developer build; no public ad-hoc DMGs.

## Plan

| Slice | Size | Depends on | Deliverable and acceptance on this Mac |
| --- | --- | --- | --- |
| S1. Bundle and assets | S | Local-only approval (granted) | Platform-specific config, `.icns`, build instructions. Produce local arm64 `.app` and `.dmg`; inspect executable, plist and icon, and perform a bounded direct-binary launch smoke. Finder installation and interactive validation follow in S2. Preserve the Linux AppImage configuration and build command. |
| S2. Installed app and credential validation | M | S1 | macOS config path/test, native chrome smoke, real login Keychain lifecycle and denial handling, live WT/WSS and chat checks, startup/resource baseline. Keep platform fixes narrow and evidence in the 010 validation notes. |
| S3. Sign and qualify a release candidate (deferred) | M–L | S2, paid credentials; minimum-OS test environment for the full support claim | Locally sign, notarize and staple the final DMG; verify a quarantined Finder install with Gatekeeper enabled and revalidate Keychain behavior across same-identity updates. Qualify the advertised macOS floor separately; a newer host alone cannot do this. |
| S4. Release and build CI (deferred) | M | Future enrollment decision; S3 for publication | Add an unsigned arm64 build/check job, document and test the approved release path. Download the tagged candidate from GitHub on this Mac, compare checksum, install and smoke test. Signing automation is optional; Linux publishing does not depend on macOS. |

## Test

- [ ] Standalone desktop fmt/locked tests/all-target Clippy and root workspace checks pass; shared frontend build/browser smoke passes with no desktop-specific fork.
- [ ] Linux AppImage packaging remains AppImage-only; Mac Finder/Dock show the correct icon and the installed app supports editing/clipboard, traffic lights, window resize, close/reopen and quit.
- [ ] Fresh macOS profile persists only the instance URL, with app dir `0700` and config file `0600`; Keychain remember/relaunch, logout/revocation cleanup, deny/lock fallback and installed replacement are tested without logging secrets.
- [ ] Live HTTPS instance: registration/invite and login; roles, channels, DMs, threads and read state; native WebTransport with UDP and WSS without UDP; manual reconnect restores WT, and TLS certificate failure is rejected without fallback.
- [ ] Cold-start latency, process-tree RSS and average idle CPU are recorded with host/build/scenario and WebKit helper accounting.
- [ ] Public only: target and supported OS verified, Developer ID signature and hardened runtime verified, DMG notarized/stapled and clean quarantined install accepted with no Gatekeeper bypass. Release download matches the validated artifact and Linux release is unchanged.
