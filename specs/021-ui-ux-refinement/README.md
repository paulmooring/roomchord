---
status: implemented
created: 2027-01-01
priority: high
tags:
- phase-1
- client
- ui
depends_on:
- '013'
- '015'
- '016'
- '017'
- '019'
parent: '001'
---

# UI/UX refinement

[Graphite handoff](../../docs/design/graphite/Graphite-review.md) · [Rich messaging](../022-rich-messaging/) · [Desktop alpha](../011-desktop-alpha-experience/)

Refine the shared browser and Tauri experience through familiar, compact messaging interactions. Retain the established Graphite design and use the existing authoritative Rust client and server commands.

## Work slices

1. Add short, interruptible panel and menu transitions, interaction feedback on settings controls, and dismissible action feedback. Success notices expire automatically; errors stay actionable. Respect reduced-motion preferences, keyboard focus and the existing compact layout. Empty invitation states appear after the initial request resolves.
2. Replace sidebar administration pencil/role controls with accessible context menus on channels, categories, direct conversations and the community. Support right-click, a compact menu opener, keyboard context actions and Escape. Retain authorized edit, role, group and community actions. Add message context actions and a lightweight profile pane from authorized identity/roster data; never infer authority from display labels.
3. Create categories and channels inline at the top of their respective lists. Each category has its own add-channel control and the uncategorized target has one too. Keep advanced settings in editors; eliminate numeric position entry. Implement drag-and-drop and keyboard-accessible move commands using existing category and channel order/position patches. Compute sparse positions where possible; if a gap is exhausted, re-space authorized visible siblings sequentially with authoritative acknowledgement. Reject a move that would require changing unauthorized siblings. Confirm cross-category moves because inherited access may change; recheck authority before applying them. Preserve channel IDs, direct grants, history, threads and unread state. The server remains responsible for actual authorization and access revocation; abort on conflicts or session changes.
4. Render safe Markdown (bold, italic, strikethrough, inline/fenced code and supported language highlighting). Keep the message body and 4096-byte limit unchanged. Render plain text and Unicode emoji on all platforms. Disable HTML and externally embedded images; remote previews, reactions and custom assets belong to 022. Offer a compact formatting toolbar while editing the composer, keyboard-accessible emoji picker, standard Markdown syntax and selection-aware insertion. Preserve draft revisions, IME, send semantics and stream anchoring.
5. Reply directly to a message. Show a provisional replies pane without a thread name or creating an empty thread; on first send use the existing create-thread command with a neutral internal name. Resolve the authoritative unique thread (including concurrent creation), preserve the draft until acknowledgement and send to its immutable ID. Display reply counts without the old name on the message and use a thread header with the parent preview. Existing archive/permission restrictions and independent drafts remain. Cancel on navigation/session loss, preserve the draft on rejected creation and use core delivery status for ambiguous sends.

## Acceptance

- [x] Menus, animation, keyboard focus, dismiss/expiry, and loading/empty states work across the compact and desktop layouts with reduced motion.
- [x] Create without a position field; reorder categories/channels and move channels across categories with confirmation, permission checks and real authoritative state. Cancel and failed moves do not claim success.
- [x] Right-click and keyboard access provide the existing authorized actions; ordinary members do not receive admin options.
- [x] Markdown and emoji render safely, including inert hostile markup and code; formatting inserts exact text without losing drafts, selections or IME semantics.
- [x] Reply first creates at most one thread and sends to the actual thread ID; concurrent, revoked, canceled, and retry paths retain the existing security rules.
- [x] Re-run affected native and browser tests, accessibility and long-history performance; document remaining physical-platform checks.

No new shared messaging data model or protocol is necessary for this slice. If an existing command cannot represent a safe operation, report that boundary rather than simulating success. See [validation](VALIDATION.md).
