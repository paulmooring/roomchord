---
status: implemented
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

> **Status**: implemented · **Priority**: medium · **Created**: 2026-12-19 · Parent: [001](../001-phase-1-first-usable-release/)

## Overview

Users need to see which conversations have unread messages, consistently across devices and reconnects. Notifications, push, and `@mentions` are out of scope for Phase 1. Decision 031 records the accepted design; schema, clamping/idempotency rules, auto-advance, and client rollup math are in [DESIGN.md](./DESIGN.md).

## Decisions (accepted, decision 031)

- **Monotonic clamped `mark_read`:** `read_states(account_id, conversation_id, read_seq, version)` updated atomically with `GREATEST(read_seq, clamped_seq)` clamped to `<= conversation.last_seq`. Bypasses `003`'s `request_dedup` (naturally idempotent; lightweight per-connection rate limit 20/s burst 40) with ~500 ms client debounce.
- **Auto-advance on own messages:** `send_message` advances the author's `read_seq` in the same transaction and emits `read_state_upserted` to their other devices so own messages never flag unread.
- **Snapshot filtering:** Snapshots filter `read_states[]` strictly to currently accessible conversations (including threads of accessible parents); inaccessible rows are never exposed.
- **Client-side math & thread rollup:** `chat-core` computes `unread_count = max(0, last_seq - read_seq)` (O(1), contiguous with `006` soft-deletes) and `has_unread_threads` rollup dots on parent channels.

## Plan

Implementation slice order:

1. **Schema & server `mark_read`:** Migration for `read_states`, `mark_read` handler (access check, `last_seq` clamping, conditional monotonic upsert, rate limit), and private `[account_id]` `read_state_upserted` live broadcast.
2. **Self-send auto-advance & snapshot filtering:** Advance sender's `read_seq` inside `send_message` and populate access-filtered `read_states[]` in `003` snapshots.
3. **`chat-core` unread state & UI indicators:** Unread counts, parent-channel thread rollup dots, 500 ms debounced `mark_read` dispatch (with immediate flush on channel switch), and initial SolidJS sidebar/thread indicators.
4. **Indicator alignment & verification:** Render Rust-derived unread flags in SolidJS, align navigation flush and tick timing, and exercise read state over WSS and WebTransport. See [VALIDATION.md](./VALIDATION.md).

## Test

- [x] Marking read on one device updates a second connected device live and survives reconnect/resnapshot
- [x] Read markers never move backwards and never exceed `conversation.last_seq` (clamped on oversize client values); no-op/backwards requests do not churn `version` or emit events
- [x] Sending a message on Device A advances `read_seq` atomically so Device B does not show the conversation as unread
- [x] Inaccessible or removed conversations are rejected on `mark_read` and omitted from `read_states[]` in snapshots
- [x] Unread threads display an indicator on the thread and roll up a subtle dot onto the parent channel in `chat-core`
