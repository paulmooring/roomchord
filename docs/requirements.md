# Product and functional requirements

## Product principles

Open, hackable, performant, cross-platform communication with a familiar Discord/Slack experience. No business or market-fit objective. Open-source clients and server, documented protocol, no artificial restrictions on third-party clients or modified software. Hosted service is the convenient default; independent deployments have equivalent capabilities. Linux is a primary platform. Privacy comes from independent infrastructure and explicit sharing, not a mandatory central operator.

## Accounts, instances and client profiles

An **instance** is an independently administered deployment. A **community** is a logical group on an instance (roughly Discord's server). An account is instance-local. A client profile has a designated home instance, which can be any compatible instance; the official instance is only the default. The home instance synchronizes known instance addresses, aliases and client preferences, never credentials sufficient to access secondary instances. A client connects directly to each instance and aggregates communities, DMs, notifications and presence. Already authenticated secondary instances remain usable during home failure or suspension. No federation, global identity/user registry, instance registry, public directory or mandatory official infrastructure contact (including telemetry/discovery). Explicit invitations or addresses discover instances. Support for device-local registrations and encrypted configuration sync should be evaluated; privacy of synchronized addresses is unresolved. On a new device, registered instances may appear unauthenticated until the user signs in locally. No assumption that all instances share a username or account.

## Communities and conversations

Communities contain administrator-defined categories and channels; shallow organization, no mandatory complex hierarchy. Every channel supports persistent text; voice, video and screen sharing are configurable capabilities, not distinct channel types. Channels, DMs, group DMs and threads share a conversation model. Channel membership is derived from community membership and access policy; DMs have two participants, group DMs mutable explicit membership, threads inherit parent access. Familiar client presentation hides the implementation abstraction.

Each eligible conversation has an optional live media session, created on demand and ending when the last participant leaves. Voice rooms and calls use the same implementation; joining silently and ringing recipients are independent interaction behaviors. Users can browse other conversations while in a call. Media is not recorded or durably retained. Default to a single active session per conversation; multiple sessions and persistent call metadata deferred.

## Permissions and invitations

Additive granular RBAC scoped to community/category/channel; multiple roles permitted, no explicit deny or individual overrides initially. Default roles automatically created:

| Role | Behavior |
| --- | --- |
| Owner | Full community control, ownership transfer, deletion; protected ownership relationship. |
| Mod | Routine administration, channel management, member management and moderation. |
| User | Participate in permitted conversations and activities. |

Custom roles supported; members cannot delegate authority beyond their own. Exact permission sets and inheritance rules remain open. Server enforces permissions. Restrict mass mentions via RBAC.

No community discovery directory. Members can invite others by default, via DM/friend list or externally shared links. Accepting a valid invitation normally creates a pending membership request approved or rejected by Owner/Mod. Owners may turn off approval, enabling immediate joining through the same invitation mechanism; this never enables public discovery. Invitation links can identify instance and community, prompt local registration/authentication and resume joining. Revocable invitations are the proposed baseline; expiration, limits and recipient restriction remain details. Instance operators control reachability and account registration policy.

## Social relationships and presence

Friendship is mutually accepted, optional and independent of community membership. A shared instance is required for DMs and friend requests; friendship and shared community membership are not required, subject to recipient privacy and blocking. Discover users via shared communities or exact identity lookup on a shared instance. No user browsing outside admitted communities; no global user registry. Blocking prevents direct communication, requests and direct invitations; shared-channel/media behavior and granular privacy controls deferred.

Presence consists of independent connectivity, availability (available/away/DND/invisible), custom status, media activity, gaming activity and gaming intent. Each instance reconciles its own devices and state. Client bulk controls may update multiple connected instances but cannot override policies or privacy. Gaming information must not be published to gaming-disabled instances, and must not appear in gaming-disabled communities. Detailed audience visibility and reconciliation rules deferred.

## Gaming

Gaming is optional per instance and community, and operates independently of provider linking. Steam is the first provider; Epic, Xbox/Microsoft, Sony/PlayStation may follow. Users may link a Steam identity, expose display name/profile link (not private login name), and explicitly opt in to library and activity sharing. Instance-local integration and data. View shared libraries, find owners of a game and identify games jointly owned by selected users. Game presence can show active games. Game ownership and activity sharing are not required for group participation.

LFG is community-scoped, not channel-scoped. Support any game, co-op only, competitive only, specific games, partner or group sizes. An announcement has a destination channel, with joining routing to that channel; interest registration and joining media are distinct intentions. Surface active gaming groups at community level from media sessions and game activity; explicit game association may distinguish playing together from coincidental shared activity. Screen/game streaming uses ordinary media capabilities, even if Steam is not linked. Scheduled intent, LFG expiration, group status, notification preferences, manual declarations and visibility granularity are implementation details to refine; no full matchmaking service needed. Steam visibility restrictions may prevent API access to private libraries.

## Messaging

- Markdown, syntax-highlighted code, attachments (images, video, general files), inline GIF playback and GIPHY search.
- Link previews, standard emoji and community-defined emotes/reactions.
- User/role mentions, `@here`, `@channel`, replies, message and channel links.
- Editing, deletion, pinning, search (messages and attachments), synchronized read state.
- Threads in channels, DMs and group DMs; created from a message or explicitly, independent history/read state/subscription, parent access, archive without deletion, no nested threads initially.
- External integrations configurable at instance level; private instances need not contact external providers. Server-side link fetching needs safe implementation.

## Notifications

Slack-like, configurable and coordinated across desktop/mobile, with native notifications, synchronized unread state and phone-like incoming DM/group DM ringing, accept/decline. Scope preferences by instance, community, category, conversation and thread; respect DND, mutes and privacy. Separate events, unread state and delivery. Default notifications for DMs, direct mentions and applicable authorized mass mentions, calls, friend requests, invitations, and membership approval requests (authorized recipients). Ordinary channel messages produce unread indicators; subscribed threads configurable; LFG opt-in only. No friend presence/activity notifications, engagement bait, inactivity reminders, unsolicited suggestions or activity digests. Exact push delivery, background behavior and cross-device coordination remain open.

## Extensibility and later phases

Open documented protocols, webhooks, clean separation of presentation, integration and core code. No artificial restrictions on third-party clients. Do not require a plugin/SDK ecosystem in initial release. First-party integrations planned later. AI agents as first-class participants and optional conversation E2EE are phase two; formal SDKs, bot APIs, extension framework and further integrations deferred. No cross-instance federation planned.
