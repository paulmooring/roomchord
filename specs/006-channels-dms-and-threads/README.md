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

Generalize the single `#general` slice to the unified conversation model in decision 017: channels and categories (RBAC-derived membership from spec 005), DMs and group DMs (explicit participants), and message-attached threads (child conversations inheriting parent access, no nesting), plus basic message edit and soft-delete. Decision 030 records the accepted design; schema, authorization, protocol extensions, and UI scope are in [DESIGN.md](./DESIGN.md).

## Decisions (accepted, decision 030)

- **Categories:** Included in Phase 1 as a synced `category` entity (`id`, `community_id`, `name`, `position`, `access_mode`, `version`, `deleted_at`) supporting spec 005's category-level `role_scopes`.
- **Unified `conversations` table:** Replaces `channels` (preserving `#general` UUID/messages); `messages` and `message_sequences` rename `channel_id` → `conversation_id` with zero cross-domain FKs (decision 013).
- **Message edit & soft-delete:** Included in Phase 1. Authors edit own non-deleted messages; authors and `moderate_messages` Mods/Owners soft-delete messages (`body = NULL`, `deleted_at` set, `version` bumped, `seq` kept strictly contiguous).
- **DMs & group DMs:** User blocking deferred past Phase 1 (matches spec 001). 1:1 DMs deduplicated by canonical `(min(a,b), max(a,b))` pair; peer group DMs capped at 16 participants (any participant may rename, add by exact username/ID, or leave; soft-deleted when empty). Exact-username lookups are rate-limited (no user directory, decision 005).
- **Threads:** Strictly message-attached (`parent_message_id`, max 1 active thread per message, no nesting). Dynamic access checks resolve via `parent_id` against `AccessState.visible_conversation_ids` so thread creation never triggers community-wide resnapshots; archivable by creator, `moderate_messages`, or DM participants.

## Plan

Implementation slice order:

1. **Schema & messaging boundary:** Migration replacing `channels` with `categories`, `conversations`, and `conversation_participants`; rename `channel_id` → `conversation_id` and add `version`/`edited_at`/`deleted_at` (nullable `body`) on `messages`; backfill `#general`.
2. **Channels, categories & `role_scopes`:** Protocol v2 requests (`create/update/delete_category`, `create/update/delete_channel`, `set_role_scope`), `category` entity sync, and `003` permission-changing transaction integration for `access_mode`/scope changes.
3. **DMs & group DMs:** `create_dm`, `create_group_dm`, `update_group_dm`, `add_group_dm_member`, `leave_group_dm` (with `conversations` `FOR NO KEY UPDATE` lock + `003` access barrier), rate-limited exact-username lookup, and DM co-participant `users[]` snapshot inclusion.
4. **Threads & message edit/delete:** `create_thread`, `archive_thread`, dynamic parent-based thread access checks, `edit_message`, `delete_message`, and `message_updated` / `message_deleted` events.
5. **Minimal SolidJS navigation UI:** Sidebar (categorized channels + DMs/group DMs + new DM modal), message edit/delete/tombstone rendering, and collapsible thread side panel.

## Test

- [ ] Non-members cannot read, list, edit, delete, or post in private (`scoped`) channels, DMs, group DMs, or any of their threads
- [ ] Revoking access to a private channel or leaving a group DM immediately cuts off live events and history for all child threads at write time
- [ ] Ordering, idempotency, and per-conversation history paging pass for channels, DMs, group DMs, and threads
- [ ] 1:1 DM creation is idempotent (no duplicate pair); group DM enforces the 16-participant cap and soft-deletes when the last member leaves
- [ ] Message edits (author only) and soft-deletes (author or `moderate_messages`) keep `seq` contiguous, clear `body` on delete, and reconcile cleanly via highest-`version`-wins
- [ ] Nested threads and duplicate threads on the same `parent_message_id` are rejected; archived threads reject new messages and edits
- [ ] Deleting a category moves its channels to uncategorized and updates visibility/resnapshots when category scopes change
