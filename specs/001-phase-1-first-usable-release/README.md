---
status: planned
created: 2026-12-19
priority: high
tags:
- phase-1
- umbrella
---

# Phase 1: First Usable Release

> **Status**: planned · **Priority**: high · **Created**: 2026-12-19 · Umbrella spec

## Overview

The planning docs use "phase one" for everything except the phase-two items (AI agents, E2EE). That is too broad to plan or ship as one unit. This umbrella spec narrows **Phase 1** to the first usable release: a small group of friends uses Squelch for **text chat** on one self-hosted instance, from a browser or the Linux desktop app.

Builds on the completed bootstrap, transport experiments and first `#general` messaging slice (see the validation record in [docs/roadmap.md](../../docs/roadmap.md)). Accepted decisions in [docs/decisions.md](../../docs/decisions.md) remain binding.

## Scope

| Spec | Area |
| --- | --- |
| [002](../002-account-registration-and-login/) | Account registration, login, device sessions |
| [003](../003-sync-protocol-and-resync/) | Application protocol: versioning, errors, snapshot + incremental sync, gap detection |
| [004](../004-production-transport/) | Production WebTransport adapter with authenticated WSS fallback |
| [005](../005-community-roles-and-invitations/) | One community, default roles, invitations and approval |
| [006](../006-channels-dms-and-threads/) | Multiple channels, DMs/group DMs, threads |
| [007](../007-read-state/) | Read state and unread indicators |
| [008](../008-linux-tauri-client/) | Packaged Linux Tauri client using the native Rust transport |
| [009](../009-moq-media-validation-spike/) | Parallel, non-blocking moq.dev media validation |
| [011](../011-desktop-alpha-experience/) | Proposed first end-user desktop UI/UX pass and Astra handoff |

Specs 002–008 gate the release. Spec 009 runs in parallel to retire the media risk early; its outcome does not block Phase 1.

## Out of scope

Voice/video/screen sharing; friends, blocking and presence beyond what DMs strictly require; attachments, reactions, search, previews, GIFs; notifications and push; gaming/Steam/LFG; webhooks; multi-instance client profiles; mobile, Windows and macOS packaging; distributed deployment; phase-two items.

## Plan

1. Settle foundations: 002 and 003 (protocol decisions unblock everything else).
2. 004 transport and 005 community model in parallel.
3. 006 conversations, then 007 read state.
4. 008 Linux client packaging once 004 lands.
5. 009 runs alongside any step.
6. Release check: install docs, PostgreSQL backup/restore, smoke test with real users.

## Success criteria

- [ ] An operator can deploy one instance (single binary/container + PostgreSQL) over TLS using documented steps.
- [ ] A new user can be invited, register, log in on browser and Linux desktop, and revoke a device.
- [ ] Members can chat in multiple channels, DMs, group DMs and threads, with authorization enforced server-side.
- [ ] Unread state stays correct across two devices and across reconnects.
- [ ] Clients recover all missed messages after network loss or server restart, with no duplicates (integration-tested).
- [ ] Works on UDP-blocked networks via WSS.
- [ ] At least three people use it for a week without data loss.

## Open decisions (needed during Phase 1)

- Open-source license (required before public release).
- Crate layout for protocol, client core and Tauri code.
