# Astra prompt pack

Use the repository's [brand reference](../../docs/brand/squelch-brand-reference.jpeg) as the image attachment and [DESIGN.md](DESIGN.md) as the functional brief. Each prompt can be sent as a standalone next task in the same Astra conversation. Review the design after each stage before proceeding. Astra is the design tool; production implementation comes after the prototype is approved.

## 1. Explore and choose the direction

```text
Design Squelch, a self-hostable communications desktop client for small gaming groups, friends and technical communities. Attached is the approved launch identity, The Tight Gate, with the distinctive two-trace waveform, signal-green accent, graphite surfaces and custom SQUELCH wordmark. The tagline is Own your signal. Use this artwork as the brand reference.

This is a real application, currently built with Tauri 2, SolidJS/TypeScript/CSS and a native Rust client core. The first end-user alpha is single-instance, text-first: channels/categories, 1:1 and group DMs, conversations with message-attached threads, unread state and moderation. Voice, video, gaming, discovery, search, file uploads, and rich media are future work and should have no active controls in the prototype.

Create two visually distinct high-fidelity directions for the same populated workspace at 1440 × 900 with normal OS window chrome. One direction should feel compact and technical: flat graphite surfaces, crisp alignment and efficient navigation. The second should feel warmer and more spacious: softer surface hierarchy, editorial-quality typography and a calmer timeline. Both need to work for all-day communication and be recognizable as Squelch. Invent original visual expression using familiar messaging conventions. Avoid a visually identical copy of existing messaging apps.

Use this consistent sample: local instance chat.example.com, community "Signal Workshop", categories Hangout (#general, #off-topic) and Projects (#build-log, #testing), two direct conversations with Ada and Kai, and a group DM "Weekend crew". The active #build-log contains realistic short and long messages, an edited message, a thread with reply count, and an unread channel. Use synthetic data.

Show the app shell, navigation, timeline, composer, and discreet connection/account controls. Use signal green with restraint, text-rich hierarchy, and clear selected/unread/focus styles. Avoid excessive decoration, oversized empty areas or decorative cards. Respect accessible contrast and small-window usability. Show each direction at 1100 × 800 as well. Explain the differences and give a proposed token set. Stop for direction selection.
```

## 2. Establish onboarding and the everyday workspace

```text
Continue with the selected Squelch direction, using the same visual language and fixture content. Read the experience specification attached. Turn the design into a linked, functional interaction prototype for the most common desktop flow.

Create first launch and connection check, sign in, registration with signup code or invite URL/token, session restore, lobby, waiting for membership approval, rejected join, and successful entry to #general. Make the server/instance origin visible and explain it in one plain-language sentence. Design input, loading, error, retry and keyring-unavailable states. Users may bring a pasted link or token; a raw token requires the configured instance. Password and invite token inputs must never appear in logs or fixture data. Do not imply a central Squelch account or public community directory.

Design the main workspace with expandable categories, channels and DMs, independent unread and thread-unread indications, conversation header, timeline, and anchored composer. Prototype selecting a channel, reading older messages, composing a multiline message, send pending to acknowledgement, editing/deleting a permitted message, and handling unknown delivery with a clear duplicate-risk confirmation. Show empty, permission-denied/read-only, archived and long-message states, and a jump-to-latest affordance when scrolled away. Use plain text content and honest status.

Show responsive variants at 1440 × 900, 1100 × 800 and 800 × 600, including keyboard focus and collapsed navigation. Retain native window chrome. Use a realistic interaction sequence with synthetic data, plus reusable components and state variants. Document any data field or capability needed beyond the current supplied interface.
```

## 3. Add DMs, group DMs and threads

```text
Extend the selected Squelch workspace prototype without changing its visual foundation. Design New DM using an admitted community member or exact local username, a group DM with optional name and up to 16 participants, and group management (add member, rename, leave). Use local identity lookup, with no global user search. Include empty, invalid, duplicate/self target, error and read-only states as applicable.

For a message in a channel or DM, show a discoverable thread action and a named message-attached thread. Prototype opening it in a right panel, reading/replying, closing it, archive/unarchive where permitted, and accessing the existing thread from its message. Include a parent-message preview, unread and reply count, deleted-parent and archived-parent states. Thread access follows the parent. At compact widths show the thread as a full conversation with a clear back action. There is no nested thread or standalone thread directory.

Show how independently scrolling panes, focus order, read indication, new-message behavior and per-conversation draft preservation work. Use the same fixtures, components, permissions and state styles from earlier. Connect the screens; list implementation gaps separately.
```

## 4. Design membership, settings and administration

```text
Continue the same Squelch prototype. Move administration behind intentional community/account menus and settings screens, while retaining permission-gated context actions. Use Owner, Mod and User roles. Custom role creation and individual override rules are outside alpha. Show what a regular user can access and how an authorized moderator/owner sees additional sections.

Design invite creation (link with expiry/use limit, copy returned link once; direct invitation to exact local username), invite listing/revocation, received invitation acceptance/decline, and pending membership review with approve/reject. Design approval-required setting, member list, role promotion/demotion, removal, ownership transfer and leaving a community. Design create/edit/delete category and channel, archive and access mode, and an accessible role-scope editor with the existing granular permissions in the functional brief/repository. Explain scopes in plain language. All access flags and decisions are server/Rust-authoritative.

Add account settings with configured instance, sign out, reconnect, device session list/revoke and an operator-issued password-reset-code flow. These last two already have server endpoints but require native UI/bridge validation; label implementation gaps in handoff. No email reset or passwordless auth. For all destructive operations show a clear confirmation naming target/consequence, and for all asynchronous operations show busy, failure, permission loss and successful authoritative update. Provide empty and compact screen variants.

Use consistent native-feeling dialogs, menus and keyboard focus behavior. Keep the main chat visually clean. Produce clickable flows and annotate real actions and state conditions.
```

## 5. Design failure states and final implementation handoff

```text
Complete the Squelch desktop alpha design. Review all screens against the attached functional brief and current repository interface. Build a concise state matrix across startup/session restore, network/HTTPS validation, synchronizing, disconnected/reconnecting, keyring unavailable, authentication required, membership pending/rejected, lost authorization, read-only/archived, loading/error/empty history, message pending/delivery unknown, and permission-dependent destructive actions.

Do a comprehensive accessibility review: keyboard navigation, focus order/restoration and modal behavior, accessible names, status announcements, color-independent indicators, WCAG AA contrast, reduced motion, 200% zoom/large text, IME composition and long strings. Demonstrate at 1440 × 900, 1100 × 800, and 800 × 600. Verify primary interaction journeys in the prototype with realistic synthetic content.

Deliver:
1. Final design source and linked prototype covering all agreed flows.
2. Component inventory with variants, token names/values, local font choice, spacing/typography, responsive rules, icon set and brand asset export requirements.
3. Screen/state/action mapping to actual ViewState, Conversation, Pane, Message, ThreadPane, BootstrapState and CoreBridge fields and methods in web/src/bridge/types.ts; inspect existing ui and bridge files for exact command payloads and REST paths. Include a gap list by missing property, action, or platform capability.
4. Implementation handoff for SolidJS and CSS. UI may hold interaction state such as dialogs, drafts and layout. Rust remains responsible for authorization, state sync, read semantics, transport, and session credentials; the same web UI supports both Tauri and WASM. Keep local assets compatible with existing Tauri CSP.
5. Final marks and platform asset plan using the supplied Squelch logo: vector reference, horizontal/stacked and monochrome variants, app icon source and small-size exports for Tauri Linux/macOS.

If data is missing, show a design fallback and mark the integration requirement. The prototype may use isolated mock fixtures; there must be no unimplemented active controls or mock behavior in the eventual release app. Keep unsupported future capabilities outside the alpha. Preserve existing capabilities and ease of use at every step.
```

## Review checkpoints

- First choice: visual direction and daily-use hierarchy.
- After prompt 2: onboarding, navigation, timeline and composer behavior.
- After prompts 3–4: completeness and permission/status handling.
- Before implementation: field/action map, final assets, compact sizes, accessibility and explicit gaps.
