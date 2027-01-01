---
status: implemented
created: 2027-01-01
priority: high
tags:
- phase-1
- client
depends_on:
- '012'
parent: '001'
---

# Workspace shell and navigation

[Desktop plan](../011-desktop-alpha-experience/) · [Graphite handoff](../../docs/design/graphite/Graphite-review.md) · [Decision log](../../docs/decisions.md)

Give a signed-in member one clear place to find channels, unread conversations, direct messages and account controls. Mount existing conversation and administration handlers inside the new shell until their slices land.

## Work slices

1. Extract shell, navigator, conversation header and account strip from web/src/index.tsx. Retain one CoreBridge subscription per session, ordered native dispatch and disconnect cleanup. Drive the shell from ViewState.synchronized, state, generation, community, categories, uncategorized_channels, dms, group_dms and active_conversation. Show the active instance and a single community. Use native window decorations.
2. Key navigation by immutable IDs. Preserve Rust ordering and labels, including duplicate names and uncategorized entries. Expand the active section when navigating. Use selectConversation(id) and wait for the authoritative pane. Render unread_count, has_unread and has_unread_threads independently. Give screen readers the unread type and count.
3. At 1440 and 1100 allow a collapsible sidebar with room for the thread pane. At 800 present an overlay with an explicit opener, inert covered content, Escape dismissal and focus restoration. Keep account and community actions reachable with long lists and at enlarged text sizes.
4. Present unresolved startup, no selection, no visible channels, lobby, pending, rejected and lost-access states separately. Preserve accessible DMs when community access changes. Clear stale menus and covered panes during resynchronization. Derive signed-in display identity from authorized state, using a neutral account label if absent.

## Acceptance

- [x] Switch rapidly among two channels and a DM during live updates. Header, messages and send destination always resolve to the same ID.
- [x] Collapse and reopen sections, resize with a thread open, traverse by keyboard and revoke the active channel. Hidden panes never advance read markers.
- [x] Check long names, hundreds of rows, archived and restricted channels, empty membership and a user with only DMs. No offscreen navigation or inaccessible account actions.
- [x] Run the read-state browser regression and verify the same behavior in Tauri. Keep legacy selectors working or update them to semantic queries.

Record validation in this spec’s VALIDATION.md with the commit, environment, reproduction steps, observed outcomes and remaining blockers. Follow the [shared implementation checks](../011-desktop-alpha-experience/#implementation-checks).

The workspace acceptance checks passed using the browser, mocked Tauri boundary and final authenticated Linux AppImage. The local macOS bundle built and launched. Broader platform accessibility and release qualification remain in 019 and 020. See the [validation record](VALIDATION.md).
