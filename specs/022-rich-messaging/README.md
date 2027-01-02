---
status: implemented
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

## Scope and implementation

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

- [x] Previews and GIFs fail gracefully and respect operator policy; no remote fetch of untrusted internal URLs or credential leakage.
- [x] Mentions resolve authorized identities, mass mention audiences respect actual presence/access, and delivery avoids duplicate notifications.
- [x] Reactions, pins and descriptions persist, synchronize across clients, and clear/restrict correctly after edit/delete/revocation.
- [x] Search finds older server history, authorized threads and opt-in private conversations. Combined filters work, pagination is bounded, and unauthorized/deleted content is not disclosed.
- [x] Browser/Tauri flows share the same authoritative core representations and server integration tests cover permission loss, concurrent mutations and resnapshot.

## Implementation decisions

- Migration 0009 adds indexed search, bounded per-message reaction state, pin state, channel descriptions, and durable mention recipient records. Reaction changes are idempotent set operations under the same scope lock as message edits. Each message supports up to 100 account/emoji reactions and each conversation up to 50 pins. Channel pins require message moderation authority; private participants can pin in writable private conversations. Channel descriptions require channel management authority and allow up to 512 characters.
- The server resolves up to 20 distinct mention tokens against authorized members. `@here` uses active writer registrations in the instance, while `@channel` includes all currently authorized recipients. Recipients are deduplicated by message/account across edits and devices, and presence is excluded from shared message payloads. Existing per-account request throttling applies. Live semantic mention events surface an in-app notice. Offline OS notifications and notification preference delivery remain future work.
- Search uses PostgreSQL `simple` full-text indexing and web-search query syntax with exact case-insensitive username and channel filters. Duplicate channel names match all visible channels with that label. Pages return at most 30 matches; private inclusion defaults off. Opening a result resolves the original message under current permission and loads up to eight surrounding messages, with a return-to-latest control.
- The server fetches the first supported HTTP(S) link in a visible message. DNS is resolved and pinned to a verified public address at every request or redirect. The client receives bounded plain-text metadata or an inline GIF payload and makes no direct asset requests. The service permits standard HTTP/HTTPS ports, rejects credentials in URL authority, follows at most three redirects, limits work to four concurrent requests and eight seconds per preview, and caches up to 64 results (15 minutes for success, one minute for failure). HTML inspection and GIF delivery are limited to 96 KiB, and GIF canvas dimensions to 1024 pixels. Unsupported or oversized content remains a usable ordinary link.
- Set `RICH_LINK_PREVIEWS=false` on the instance to disable outbound previews. Set `GIPHY_API_KEY` to enable optional GIPHY lookup and selection; query text is sent to GIPHY only on user search. Selection inserts the small GIF URL into the composer. The same preview policy and resource limits apply to posted GIFs. No shared service or account is required.
- Custom uploaded community emotes, per-user preview preferences, attachments, richer search filters, and a finer mention/pin RBAC pass remain follow-up work as specified above.

See the [validation record](VALIDATION.md) for verified behavior and remaining environment-dependent checks.
