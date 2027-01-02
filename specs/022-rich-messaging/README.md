---
status: planned
created: 2027-01-01
priority: high
tags:
- phase-1
- messaging
- server
- client
depends_on:
- '021'
---

# Rich messaging

[Requirements](../../docs/requirements.md#messaging) · [UI/UX refinement](../021-ui-ux-refinement/) · [Architecture](../../docs/architecture.md)

Implement the next set of shared messaging capabilities with authoritative persistence, authorization and synchronized presentation. Keep the Graphite client concise and extensible.

## Scope and proposed work slices

### Link previews and GIFs

- Default to expanded previews for posted HTTP(S) links and playable GIFs, with a per-message dismiss control; user-wide settings may follow later.
- Keep metadata fetching instance-controlled and asynchronous. Define safe outbound request policy, redirect/IP validation, response limits, cache/expiry, timeouts and failure states. Prevent internal service access through preview URLs and avoid passing private credentials to external services. Scope cached metadata visibility to authorized messages.
- Add optional GIPHY search/selection via an instance-configured integration. Avoid a mandatory shared account or official instance infrastructure. Define externally hosted asset delivery and privacy behavior. Link-only messages remain usable when integration is disabled.

### Mentions

- Suggest authorized accounts by username/display name; resolve durable account IDs on the server and render mentions consistently across clients. Define edit/deletion and mention notification deduplication behavior.
- Support `@here` for actively connected authorized users and `@channel` for all authorized channel members. All current roles may use these mentions initially; finer mention capabilities will be introduced in a later RBAC pass. Define presence across instances/devices, limit abusive traffic and honor notification settings when available.
- Separate semantic mention events from unread state. Support notification delivery as platform capabilities land.

### Reactions and emotes

- Standard Unicode emoji picker is implemented in 021. Add persistent message reactions keyed by authorized account and emoji with toggle semantics, real-time updates and stable counts. Define limits, authorization, message deletion and resnapshot behavior.
- Custom community-uploaded emotes require a later asset-management sub-slice: authorized upload, serving, limits, metadata, removal and cache invalidation; no placeholder upload UI until storage exists.

### Pins and descriptions

- Add server-managed pinned messages per conversation and channel descriptions. Define permission rules, ordering, limits, editing/deletion behavior, audit of authorization on read/update and sync/resnapshot representation.
- A header pins button opens a list of pinned messages, with navigation to the original message and authorized pin/unpin actions. Show channel descriptions in a compact header/detail surface. Pin membership must never expose inaccessible history.

### Search

- One compact search bar defaults to all accessible community channels, including threads. An unchecked **Include private messages** checkbox additionally searches authorized DMs and group DMs. Do not conflate private membership with community visibility.
- Plain text queries work by default; support optional combinable syntax such as `from:@paul channel:#general my cool search`. Resolve author names and channel labels within the requesting instance, with defined duplicate-name behavior and no hidden-channel disclosure. Support quoted terms and clear invalid-filter feedback as the query grammar permits.
- Implement indexed PostgreSQL full-history search and an authorized, bounded paginated API. Apply current access checks both on results and opening a match; honor edits, deletion, archive/history visibility and revocation. Show author, channel/conversation, timestamp and matching context; open the result through core navigation/history retrieval. Avoid sending queries to external indexing services.
- Search all visible channels even when the current pane is a DM; private inclusion remains explicit and defaults off. Attachments/date/type filters and expanded search settings can follow later.

## Acceptance

- [ ] Previews and GIFs fail gracefully and respect operator policy; no remote fetch of untrusted internal URLs or credential leakage.
- [ ] Mentions resolve authorized identities, mass mention audiences respect actual presence/access, and delivery avoids duplicate notifications.
- [ ] Reactions, pins and descriptions persist, synchronize across clients, and clear/restrict correctly after edit/delete/revocation.
- [ ] Search finds older server history, authorized threads and opt-in private conversations. Combined filters work, pagination is bounded, and unauthorized/deleted content is not disclosed.
- [ ] Browser/Tauri flows share the same authoritative core representations and server integration tests cover permission loss, concurrent mutations and resnapshot.

Implementation is deferred to its corresponding feature pass. Validate technical choices and any new data and wire formats in discrete slices before changing accepted project decisions.
