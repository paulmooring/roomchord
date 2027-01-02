---
status: implemented
created: 2027-01-01
priority: high
tags:
- phase-1
- client
depends_on:
- '013'
- '014'
parent: '001'
---

# Conversation timeline and composer

[Desktop plan](../011-desktop-alpha-experience/) · [Graphite handoff](../../docs/design/graphite/Graphite-review.md) · [Decision log](../../docs/decisions.md)

A member can catch up, send and correct plain-text messages without losing drafts, duplicating uncertain sends or marking unseen content read.

## Work slices

1. Extract a conversation-ID keyed pane, history list, message row and composer. Use Pane.messages in core sequence order. Extend Rust projection and bridge types together for available author identity, authoritative display timestamps and history loading, exhaustion and error states. Fall back to display names and omit missing times. Render text safely, including multiline and unbroken strings. Display edited and deleted markers.
2. Prepend via loadOlder(id) with a visible-row anchor. Preserve the initial unread boundary across updates. Follow new messages near the bottom only. Otherwise keep position and expose Jump to latest. Preserve viewport visibility and occlusion checks from MessagePane. Report setSeenSeq only for visible latest messages. Leave read debounce, ordering and deduplication in Rust.
3. Scope in-memory drafts and scroll anchors by origin, account and conversation. Enter sends, Shift+Enter makes a newline and composition events suppress send. Await sendMessage(id,body), clear only the submitted revision on acceptance, retain later typing and failed input. Render Pane.pending separately until reconciled. Offer sendAgain only for unknown delivery, after explicit duplicate-risk confirmation.
4. Wire edit_message and delete_message with original conversation_id and message_id, plus body for edits. Gate by can_edit and can_delete. Revalidate on late responses. Disable sending for archived or forbidden panes. Purge private drafts on revocation and logout. Measure long histories before considering virtualization.

## Acceptance

- [x] Prepend, scroll, resize, switch and reconnect under live traffic. No duplicate rows or jumps away from older content. Verify correct cross-device unread state with a covered timeline.
- [x] Test IME, paste, keyboard and pointer send, whitespace, rapid double submit, edit during submission, rejection, unknown delivery, canceled retry and eventual acknowledgement.
- [x] Test owner, moderator and author deletion with an attached thread. Deleted content disappears from all previews. Exercise access loss while an editor is open.
- [x] Run web/tests/spec006-review-browser.mjs and web/tests/spec007-read-browser.mjs and compare the two bridge projections.

Record validation in this spec’s VALIDATION.md with the commit, environment, reproduction steps, observed outcomes and remaining blockers. Follow the [shared implementation checks](../011-desktop-alpha-experience/#implementation-checks).

## Long-history follow-up

Actual native measurements found sustained projection CPU and retained history memory. The timeline now bounds rendering to 200 loaded messages with overlapping earlier/newer controls. Rust retains ordered history and the existing server pagination behavior. See the [remediation and real long-history validation](../020-desktop-alpha-qualification/MEMORY.md#long-history-remediation).
