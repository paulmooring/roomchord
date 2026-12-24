---
status: planned
created: 2026-12-19
priority: medium
tags:
- phase-1
- messaging
depends_on:
- '006'
parent: '001'
---

# Read State

> **Status**: planned · **Priority**: medium · **Created**: 2026-12-19 · Parent: [001](../001-phase-1-first-usable-release/)

## Overview

Users need to see which conversations have unread messages, consistently across devices. Notifications and push are out of scope for Phase 1.

## Design

- Per-user, per-conversation last-read sequence number, stored server-side and synced to all devices via 003.
- The initial snapshot carries `read_state` (`read_seq`) and each conversation's `last_seq` (spec 003); unread state and counts are calculated in the client core rather than sent by the server.
- Mentions are out of scope, so start with all-message unread only.

## Plan

- [ ] Schema and read-marker update request
- [ ] Read state in snapshot and live updates; client-side unread calculation
- [ ] UI indicators

## Test

- [ ] Marking read on one device updates the other live and after reconnect
- [ ] Read markers never move backwards
