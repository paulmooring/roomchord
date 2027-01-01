# Experience and functional design specification

**Status:** Proposed design brief for Astra and implementation review. Visual choices and any new capability remain subject to approval.

## 1. Product experience

Squelch is a self-hostable communications client for small groups. A first-time user receives an instance address or invitation, signs in, finds their people and starts a conversation. A returning user resumes their session, picks up unread conversations and can trust their messages to arrive. An operator or moderator can manage access without interrupting everyday conversation.

Use familiar desktop messaging conventions, a distinctive Squelch identity, calm dark surfaces and highly readable text. The target is an application people can leave open all day for gaming or work. The workspace should feel purposeful even with one channel and two people.

### Vocabulary

- Instance – independently operated Squelch deployment, identified by its HTTPS origin.
- Community – a group hosted on that instance. A channel belongs to a community.
- Direct message (DM) and group DM – private conversations on the same instance.
- Thread – a conversation attached to one message, inheriting parent access.

Current alpha has a single configured instance. Design extensible navigation for future communities and instances, with the first-use experience optimized for present single-instance behavior. No global directory or public discovery.

## 2. Priorities and capability map

| Experience | Evidence in current project | Design priority |
| --- | --- | --- |
| Connect, remember session, sign in, register by signup code or invitation, sign out, change instance | NativeApp, Tauri bootstrap and auth bridge | P0 |
| Lobby, pending/rejected membership, invitation acceptance | ViewState membership lifecycle; explicit native invite form | P0 |
| Channels and categories, direct and group DMs | Workspace and ConversationEditor | P0 |
| Message send, history, edit, delete, pending delivery | MessagePane/MessageRow; Rust state and permission flags | P0 |
| Message-attached threads, archive/unarchive, parent preview | ThreadPane and MessageRow | P0 |
| Unread counts and thread rollups | Conversation fields and setSeenSeq/markRead | P0 |
| Channel/category creation, edit, delete, scoped permissions, archive | ConversationEditor and Rust command handlers | P0 for authorized users |
| Invitations, approval settings, member list and reviews, mod roles, removal, ownership transfer, leave | Management and Incoming; existing API and action helpers | P0 for authorized users |
| Password reset, device session list/revoke | Server auth endpoints; first-class native UI still needs wiring and validation | P0 release completeness gap |
| Author avatars (initials), local appearance, keyboard navigation, draft retention, scroll anchoring | Presentation work; current bridge has identifiers, labels and messages | P0 polish |
| Message timestamps, sender identity for grouping, more precise delivery/connection states, history exhaustion indicators | Validate actual Rust projection; Message and Pane currently lack some needed fields | P0/P1 projection review |
| Voice/video/screen share, presence, gaming/Steam/LFG | Later product and media validation | Future |
| Threads beyond one level, reactions, attachments, rich formatting, mentions, search, push notifications, blocking, custom roles, multi-instance | Broader requirements, outside text alpha | Future |

P0 = necessary in the proposed end-user alpha. P1 = desirable polish if it fits the release. Future features should avoid live controls or promises in the alpha. Design expansion space without building those services. Keep plain-text input and rendering until supported message formatting is separately implemented.

## 3. Proposed information architecture

Use native system window chrome on Linux and macOS. Target a resizable 1100 × 800 baseline (current Tauri window), a comfortable 1440 × 900 design canvas and a compact 800 × 600 test size. Minimum supported window size is a design/validation choice.

- App shell: understated Squelch mark, instance/community context, clear navigation and a user/account menu with connection status and settings.
- Conversation navigator: approximately 236–280 px. Expandable categories, channels and direct messages, current selection, numeric unread counters and separate thread unread indication. Create actions near their sections only when authorized. A single configured instance needs no permanent icon rail.
- Main conversation: stable header for name and type, scrolling timeline, grounded composer at bottom. Use available width for reading with sensible text measure. Avoid message cards for every row. Let messages flow chronologically.
- Thread panel: optional independent history and composer, starting around 340 px on large windows. At compact size switch to a full conversation view with a clear return action and context. Choosing a new parent clears stale thread context.
- Members and management: optional drawer or explicit settings view reached from community context. Avoid showing administrative controls throughout the chat. Group settings, member list, pending requests, invites and access roles.
- Account settings: instance URL, signed-in identity (when available), session/device management, sign out and explicit reconnect. A native account or instance change needs a clear path and confirmation if local session will be removed. Appearance preferences are local where implemented.

At narrower sizes collapse navigation into an accessible drawer with a visible current channel and back control; don't compress all panes until text is unusable. Keep the composer usable during resize and preserve scroll/draft state across panel toggles.

## 4. Screen and task flows

| Flow | Screen progression | Required variations |
| --- | --- | --- |
| First launch | Welcome → enter HTTPS instance → connecting/health check → sign in or create account | Invalid URL, unreachable, TLS failure, busy, retry, URL already saved |
| Invitation | Instance URL + invited registration (paste link/token), or signed-in accept invitation → join result | signup-code path, wrong instance, invalid/expired/revoked token, pending approval, rejection, admitted |
| Returning user | Bootstrap/keyring check → sync → restored workspace or sign-in | revoked/expired session, keyring unavailable (memory-only warning), network failure, sign-out retry |
| Read channel | Select visible channel → history → load older → return to newest | empty, history loading/error, new/unread boundary, read-only, archived, access revoked |
| Send message | Composer → submitting/pending → acknowledged timeline | empty, rejected, unknown delivery with explicit duplicate-risk confirmation and retry |
| Direct/group chat | New DM → choose known local member or enter exact username → conversation | no match, duplicate target/self, validation, group name optional, cap 16, add member, rename, leave |
| Thread | Message action → existing thread or create named thread → side pane → close | empty, unread replies, deleted parent, parent archived, archive/unarchive, loss of inherited access |
| Community admin | Community menu → settings / members / invites / access | no access, pending, empty, changes in flight, server rejection, success |
| Invite others | Create revocable link (expiry/use limit), copy newly returned URL; or direct invite by exact username | default approval, optional no expiry, copy failure, revoke, received direct invitation accept/decline |
| Approve membership | Requests queue → inspect local user → approve/reject | empty, concurrent decision, success reflected in authoritative state |
| Role/channel config | Create/edit category or channel → position, category, access mode, role scope | owner/mod/user flags, read-only/private, invalid fields, inaccessible/deleted target |
| Account recovery | Sign-in → reset using operator-issued code → sign in again | invalid/expired code, server unavailable, old sessions revoked; bridge/API gap |
| Devices | Settings → list devices/current session → revoke another or confirm self sign-out | current label, dates where available, error, confirmation; bridge/API gap |

Avoid making invitation preview or automatically opening desktop links a requirement of the existing plumbing. The current native app accepts pasted links only for the configured instance; a guided invitation-first experience that extracts an origin and previews an invite is a potential UX enhancement requiring an explicit implementation slice. Never send tokens or passwords to a different origin.

## 5. Component behavior

### Navigation and read state

Use stable IDs and supplied counts. Unread count, unread-thread dot, selected, hover, keyboard focus, disabled, archived and restricted must be visually distinct. Group DMs and channels share timeline components. Show a new-message divider derived from delivered sequence/read state when feasible. Preserve existing read semantics: UI reports visible latest message sequence, Rust determines read progression and debounce. Do not mark hidden, occluded or non-viewed conversations read when opening panels. Review app focus handling. Preserve viewport when prepending history; follow new messages only when near the bottom, otherwise provide a jump-to-latest affordance. Avoid fabricated counts or dates.

### Composer and timeline

Message presentation: supplied sender display name, safely rendered content, edited/deleted markers, available thread name and reply count. Identity-based grouping and timestamps require stable author ID and authoritative timestamp in the projection. Initial avatars can be generated from display labels locally. Reserve an inline action strip for edit, delete and thread actions, exposed on focus as well as hover. Use a comfortable textarea with send button and multiline support. Proposed keyboard behavior Enter sends, Shift+Enter inserts newline, IME composition never triggers send. Keep drafts per conversation during navigation and retain input when submission fails. Send status derives from core; distinguish submitted/pending, acknowledged, failed/unknown. Never silently create duplicate messages.

### Management and settings

Use standard menus, dialog forms and tables/lists. Name capabilities using plain language (view channel, send messages, manage channels, etc.) while mapping to exact existing permission strings. Role flags come from Rust. Show only permissible actions; when permission changes while a form is open, dismiss or disable it and explain. Confirm destructive operations (message deletion, channel/category deletion, member removal, leave, ownership transfer, invite/device revocation) using a clear target and consequence. Administration changes are confirmed by authoritative updates; prevent double submission and preserve errors. Invite URLs are shown only when returned by the server and should be easy to copy; no persistent plaintext token storage.

### Connection and feedback

A compact connection indicator with status text is preferable to raw logs. Clearly distinguish connecting/synchronizing, ready, reconnecting/unavailable, authentication required and terminal validation failure when the bridge can report them. Current projection provides synchronized/state/error; detailed categories and TLS diagnostics may require narrow Rust additions. While resync occurs, hide unauthorized or stale state per existing core lifecycle and preserve safe local drafts as appropriate. Provide retry where supported and clear explanation when user input is necessary. Avoid promising offline send or durable local caching.

### Accessibility and interaction

Design keyboard-first with logical tab order, visible focus, Escape to dismiss non-destructive overlays, focus restoration and trapped focus for modal dialogs. Sidebar selection, thread close, send and all menu actions have accessible labels. Status and errors are announced appropriately; unread and state indicators use text/icon/shape in addition to color. Target WCAG AA contrast (4.5:1 normal text, 3:1 larger text and relevant control boundaries). Support system font scaling, reduced motion and 200% zoom/large text where the webview supports it. Avoid hover-only controls, excessive motion and tiny hit areas. Use native text selection and clipboard behavior.

## 6. Design to implementation contract

- Work in the same shared SolidJS/TypeScript/CSS frontend under web/src. Tauri is the first end-user target; the web bridge should remain functional.
- Read web/src/bridge/types.ts, tauri.ts, wasm.ts, index.tsx and desktop/src-tauri/src/controller.rs. Use the existing action/command payloads and ViewState flags; keep business logic, transport, auth, authorization and delivery/read state in Rust.
- Separate presentational components by shell, auth, conversation list, timeline, composer, thread, menus/dialogs and account/community settings as needed. Use local UI state for drawers, focus and preferences. Keep Tauri IPC narrow, ordered and secret-safe.
- Fixtures may exercise screen states in an isolated design preview. They must be clearly synthetic with no actual credentials and no production dependency. Map each visible action to a real bridge/API call or mark it as a design gap.
- Use local fonts/assets within the Tauri CSP. Keep styling portable to WebKitGTK and WKWebView. Treat new browser APIs, external font/CDN requests, platform plugins and custom window chrome as design/engineering review items.
- Carry forward browser smoke selectors or update affected scripts to semantic role/name selectors; retain existing behaviors.

### Existing bridge/action inventory for design handoff

| Component | Bridge / API action | Primary state |
| --- | --- | --- |
| Instance and auth | getBootstrapState, setInstance, login, register, clearInstance, logout | BootstrapState, AuthResult |
| Workspace | connect, subscribe, reconnect, selectConversation | ViewState.synchronized, state, error, community, categories, dms, group_dms |
| History/composer | loadOlder, sendMessage, sendAgain, setSeenSeq | Pane.messages, pending, can_send, archived, read_seq |
| Message menu | command edit_message, delete_message, create_thread; openThread | Message.can_edit, can_delete, can_start_thread, thread |
| Thread | openThread, closeThread, command archive_thread | ThreadPane.can_archive, parent_archived, parent_message_preview |
| Channel/category editor | command create/update/delete_channel, create/update/delete_category, set_role_scope | category.can_manage, channel.can_manage, can_manage_channels, roles, role_scopes |
| Direct/group editor | command create_dm, create_group_dm, update_group_dm, add_group_dm_member, leave_group_dm | users, participants, group_dms |
| Membership actions | action settings, mod, remove, leave, transfer | settings, leave, roster action flags, action_busy |
| Invites and approval | nativeApi under /api/v1/invites/ and /api/v1/communities/ | invite, review, roster, queue, HTTP result |
| Password reset/device sessions | server /api/v1/auth/reset and /api/v1/auth/sessions | Native controller needs dedicated safe commands or narrowly authorized endpoints; generic IPC currently allows community/invite paths only |

Exact permission names from chat-core/src/rbac.rs are approve_members, create_invite, manage_channels, manage_community, manage_roles, moderate_messages, remove_members, send_messages and view_channel. Scoped category/channel grants use manage_channels, moderate_messages, send_messages and view_channel. Confirm action availability from the existing view and server, including role-escalation rules.

## 7. Alpha acceptance checklist

- [ ] A tester given an instance URL and valid invite can install, connect, register, request access, be approved, send a message and find the reply unaided.
- [ ] Returning users resume valid sessions; expiry, wrong credentials, reset, remembered-token failure, sign-out and keyring fallback are understandable and actionable.
- [ ] Two users can use channel, 1:1 DM, group DM and thread, edit/delete permitted messages, paginate history and see correct unread counts across devices and reconnect.
- [ ] Disconnect during send, reconnect/resync and unknown delivery can be exercised without silently duplicating or losing a draft. Old or unauthorized data/actions are hidden on revocation.
- [ ] Owner, Mod and User can locate only their permitted flows; invite creation/acceptance/revocation, join review, scoped permission editing and destructive confirmations behave correctly.
- [ ] Keyboard-only first-use and workspace journeys work, screen reader labels and live status are meaningful, contrast is reviewed, and resize/zoom/long content do not obscure the composer or controls.
- [ ] Approved brand assets appear in app, window title, dock/menu launcher and package names. Test actual Linux AppImage and local Apple Silicon app with native window chrome; record platform gaps.
- [ ] Shared browser and native build checks pass; run existing regression scripts and real server-backed flows over HTTPS, preferred transport and WSS fallback on supported environments.
- [ ] No placeholder operations, fake status, unsupported feature buttons or internal debug controls are shipped to testers.
- [ ] Record the actual user-test observations and blockers in VALIDATION.md when implementation starts; Phase 1's week-long three-user test remains a separate release check.
