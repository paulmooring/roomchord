---
status: implemented
created: 2027-01-01
priority: high
tags:
- phase-1
- client
depends_on:
- '015'
parent: '001'
---

# Direct messages and threads

[Desktop plan](../011-desktop-alpha-experience/) · [Graphite handoff](../../docs/design/graphite/Graphite-review.md) · [Decision log](../../docs/decisions.md)

Let members open private conversations and follow a side discussion without losing their place. Reuse the timeline and composer from 015.

## Work slices

1. Build a recipient picker from authorized ViewState.users plus exact local usernames. Submit create_dm with target_account_id or username. Let the server resolve unknown names, duplicates and existing pairs. Avoid a browsable instance directory. Explain self selection, no match, rate limits and permission errors.
2. Submit create_group_dm with nullable name and members containing account_id or username. Show participant count including self and the applicable server cap (default 16). Support add_group_dm_member, update_group_dm and confirmed leave_group_dm. Refresh from Conversation.participants and label. Discard inaccessible drafts and threads on leave. A stale member list must not overwrite a concurrent update.
3. Offer create_thread only on an eligible parent message, using parent_conversation_id, parent_message_id and name. Reopen via Message.thread.id. Handle simultaneous creation by resolving the existing thread from state. Render ThreadPane.parent_message_preview, including deleted or unavailable parent. No nested threads.
4. Use openThread and closeThread, independent histories, drafts, read reports and reply counts. Restore focus to the source message. At compact size replace the main timeline and offer Back. Honor can_archive, parent_archived and can_send. Submit archive_thread with conversation_id and archived. Only show last-reply times when supplied.

## Acceptance

- [x] Verify two accounts open the same 1:1 DM. Try unknown, self and duplicate targets, a named and unnamed group, the cap and one above it, concurrent add, rename and leave.
- [x] Open two message threads successively with different drafts, prepend parent history and receive replies. Hidden parent or thread remains unread until actually viewed.
- [x] Exercise channel, DM and group threads with deleted parents, parent archive, lost access and reconnect. Confirm one thread per parent and no leaked content.
- [x] Verify desktop and browser clients converge on participant changes, archive state, reply counts and private read markers.

Record validation in this spec’s VALIDATION.md with the commit, environment, reproduction steps, observed outcomes and remaining blockers. Follow the [shared implementation checks](../011-desktop-alpha-experience/#implementation-checks).
