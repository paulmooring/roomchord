---
status: planned
created: 2026-12-19
priority: high
tags:
- phase-1
- messaging
depends_on:
- '003'
- '005'
parent: '001'
---

# Channels, DMs and Threads

> **Status**: planned · **Priority**: high · **Created**: 2026-12-19 · Parent: [001](../001-phase-1-first-usable-release/)

## Overview

Generalize the single `#general` slice to the conversation model in decision 017: channels (membership derived from roles), DMs and group DMs (explicit participants), and threads (child conversations inheriting parent access, no nesting).

## Design

- One conversation entity; existing per-conversation sequence ordering and idempotent sends carry over.
- Channels and categories managed by permitted roles (005).
- DMs between users on the same instance; no friendship prerequisite where privacy permits (decision 005). Decide whether a minimal block feature is required in Phase 1.
- Threads start from a message; archive supported.
- Message edit and delete: decide whether in Phase 1 (recommend yes for basic usability).
- Messaging owns its persistence and stays replaceable (decision 013).

Out of scope: attachments, reactions, mentions, search, pins, previews.

## Plan

- [ ] Conversation schema and migration from the v1 tables
- [ ] Channel and category management
- [ ] DMs and group DMs
- [ ] Threads
- [ ] Minimal SolidJS navigation UI

## Test

- [ ] Non-members cannot read or post in private conversations or their threads
- [ ] Ordering and idempotency tests pass for every conversation type
- [ ] History paging works per conversation
