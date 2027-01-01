# Squelch • Graphite desktop design review

Open Squelch.html offline. Use invented details only. The workflow, identities, roles, devices, delivery times, links and responses are in-memory simulations. The demo never contacts an instance. Reload to restore the sample. Squelch.html contains the editable HTML, CSS, JavaScript, inline vectors and waveform drawing. Start at #workspace to skip onboarding.

## One review pass

1. From the example instance, select Connect → Create account. Use an invented alphanumeric invitation and invented credentials. Check status simulates approval. A signup code leads to the lobby. Use Prototype → Incoming invite for direct acceptance or decline.
2. In #build-log open Cold start tests. Scroll the two panes independently. Type in each, change channels and return. Try Prototype → Receive a message while scrolled up. Hover or Tab onto another message for Start thread. Send a reply. Archive and reopen it. Try Deleted parent and Archived parent.
3. Use + by Direct messages. Try a local username (mira), self (sam), a duplicate, an unknown name, then Group DM. Select two members and name the group. Open the participant count to add a member, rename or leave. Weekend crew is preloaded.
4. Open Signal Workshop → Members, Invitations, Join requests, and Channels & access. Try a direct invitation to robin before approving Robin. Create a link, copy it once and revoke it. Create a scoped channel and edit its grants. Delete a category to move its channels to Uncategorized. Use Members → Manage for promotion, removal and ownership transfer.
5. In Prototype, switch between Owner, Mod and User and compare the same menus. Use the account gear → Devices to revoke a session. Try Reset password with a short invalid operator code, then a longer made-up one.
6. Use Prototype → Fail next save, then change a channel and save. Retry. Repeat with Revoke on save. Explore Disconnected, History error, Unknown delivery and the onboarding exceptions. Close dialogs with Escape. Reset prototype restores all sample data.

## State and component inventory

| Component | Variants and transitions | Production source |
| --- | --- | --- |
| Instance form and session | First launch, checking, unreachable, TLS error, retry, saved session, expired, memory only, reset | BootstrapState.instance_url / has_token / ephemeral, AuthResult.code, sessionLost |
| Membership | Code, invited, lobby, pending, rejected, admitted | ViewState.state, community, synchronized, generation |
| Navigation | Expanded, collapsed, selected, archived, count, independent thread glyph, compact drawer | categories, uncategorized_channels, dms, group_dms, Conversation.unread_count / has_unread / has_unread_threads |
| Timeline | Older history, fetching, error, retry, empty, new boundary, scroll away, jump, access lost | Pane.messages, read_seq, Message.seq / edited / deleted / can_edit / can_delete / can_start_thread |
| Composer | Draft, sending, acknowledged, unknown, duplicate confirmation, read-only, archived | Pane.pending, can_send, archived, ThreadPane.parent_archived |
| Thread | Parent preview, deleted parent, named thread, unread, reply count, archive, reopen, compact replacement | active_thread, parent_message_preview, can_archive, Message.thread |
| Member picker | Local shortlist, exact match, duplicate, self, missing, one-to-one, optional group name, limit | users, participants, label, kind. Default group size 16 including self. |
| Settings | Owner / Mod / User menus, modal editors, confirmation, saving, retry, permission loss, empty list | roster, settings, leave, invite, review, queue, can_manage_channels, role_scopes, roles, action_busy, feedback, error |
| Connectivity | Reconnect, sync, session loss, resumption | CoreBridge.subscribe, reconnect, disconnect, connect, synchronized, error |

## Implementation map

Read web/src/bridge/types.ts, tauri.ts, wasm.ts, web/src/index.tsx and desktop/src-tauri/src/controller.rs. All HTTP paths below share /api/v1. Keep the native controller's ordered dispatch, auth isolation and session termination behavior. Production should use supplied booleans per target. The preview’s sample role switch and fake save outcomes belong solely to design review.

- Native onboarding uses getBootstrapState(), setInstance(url), clearInstance(), login({username,password}), register({username,password,signup_code or invite_token}), logout(). Browser uses auth/connect-ticket and cookies. Recognize an invite URL locally, show its origin and validate it before use. Native origin extraction at first launch is new.
- Select via selectConversation(id), openThread(id), closeThread(). Load via loadOlder(id). Report latest unobscured visible seq using setSeenSeq(id,seq). Rust owns markRead, debounce and unread rollups. sendMessage(id,body) reports submission. Keep input on rejection and use sendAgain(id,confirm) for uncertain delivery.
- CoreBridge.command payloads use type and the following fields. edit_message takes conversation_id, message_id, body. delete_message takes conversation_id, message_id. create_thread takes parent_conversation_id, parent_message_id, name. archive_thread takes conversation_id, archived.
- create_dm takes target_account_id or username. create_group_dm takes nullable name and members with account_id or username. add_group_dm_member takes conversation_id plus account_id or username. update_group_dm takes conversation_id and nullable name. leave_group_dm takes conversation_id.
- create_category and create_channel take community_id, name, position, access_mode (community or scoped). Channels also take nullable category_id. update_category uses category_id in place of community_id. update_channel uses conversation_id and includes archived. delete_category takes category_id. delete_channel takes conversation_id.
- set_role_scope takes community_id, role_id, scope_type (channel or category), scope_id and permissions. Exclude Owner. Scope grants add view_channel, send_messages, moderate_messages and manage_channels. Server enforces delegation, inherited authority and scoped access. Community-level capabilities also include manage_community, manage_roles, approve_members, remove_members and create_invite.
- CoreBridge.action uses settings with empty target and enabled, mod with account ID and enabled, remove and transfer with account ID, or leave. Honor toggle_mod, remove, transfer and approval_required flags. Clear stale forms on permission loss or generation changes.
- GET invites/{token} previews where supported. POST invites/{token}/accept. GET invites/incoming. POST invites/incoming/{id}/accept or /decline. GET and POST communities/{id}/invites with kind link and optional expires_in seconds and max_uses (0 expiry means never), or kind direct and username. Copy share_url only on creation. DELETE communities/{id}/invites/{invite_id}. POST communities/{id}/join-requests/{request_id}/approve or /reject.
- GET auth/sessions, DELETE auth/sessions/{id}, POST auth/reset with username, code, new_password. Implement narrow native commands. Current generic nativeApi permits community and invite routes only. Return sanitized session metadata and clear current credentials after revocation. Use operator reset codes, then sign in again.

### Data and platform gaps

Provide server time and stable author ID in Message for true times and avatars, thread last-reply time for the summary, current identity beyond account_id and member usernames where permitted. Use display labels as fallbacks. Add typed history loading/end/error, transport and TLS error categories, configurable membership limit and operation-specific acknowledgement/error state. Distinguish acceptance for processing from completion. Replace prototype timings and menu shortcuts with authoritative events. The settings demo changes local grants only. It does not evaluate server access rules.

Implement as shared SolidJS components with local CSS and platform adapters. Keep drafts and scroll offsets keyed by origin, account and conversation, clear private content on revocation/logout and never persist invitation inputs. Use Rust for transport, policy, identity, delivery, permissions and read state. Replace inline demo handlers with SolidJS bindings compatible with Tauri CSP. Use native chrome. Preserve existing browser regression behavior.

## Visual system and accessibility

- Window #15181D, navigator #101216, surface #1E2229, divider #2B3038, control edge #6A7888, selection #14372D, text #E8EBEF, secondary #A2ABB9, accent #16EE98, danger #FF9996. Reviewed contrast ratios are 14.88 for body text, 6.89 for secondary on surface, 8.50 for selected text, 10.40 for primary button text, 3.54 for field edges, 7.99 for destructive text.
- System sans at 15 px / 1.53 for messages, 19 px channel title, 24 px settings title. Menlo or local monospace at 11–13 px for section labels and times. 10–15 px gaps, 11–13 px vertical row padding, 9–13 px radii, 2 px keyboard outline. Outline icons use a 24-unit grid and 1.8-unit stroke. Panel, hash, chevron, plus, people, message, ellipsis, settings, close and send are inline. Pixel avatars use local shapes.
- At 1440 × 900 and 1100 × 800 use a 232–278 px navigator and optional 324–410 px thread. At 960 px and below the navigation overlays the channel and the thread replaces it. At 650 px settings navigation wraps and onboarding artwork hides. Compact 800 × 600 is the smallest target. Reduced motion disables spinner animation.
- Chromium checks cover review layouts, native dialog focus, Escape from compact navigation, multiline entry, actions and recovery. A 400 × 300 CSS viewport approximates 200% layout pressure at the compact size. Labels, focus outlines, named icon buttons, textual states, counts, live status and errors support keyboard and non-color use. Enter checks isComposing. Test actual IME, native zoom, high contrast, screen readers, platform clipboard prompts, focus after live updates and window occlusion on WebKitGTK and WKWebView before release.
- Brand/ contains redrawn vector references based on the supplied board, light and dark monochrome marks, horizontal and stacked variants, standalone wordmark, graphite tile source, transparent PNG sizes 16–1024 and a macOS ICNS. Use 512.png as Linux packaging source and Squelch.icns with the macOS overlay after approval. Confirm launcher and Dock legibility on device. The artwork is a proposed redraw. No tray service is included.
