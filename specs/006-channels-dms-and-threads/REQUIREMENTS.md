# 006 Clarified Requirements: Channels, Categories, DMs, Threads and Message Edits

Parent: [README](./README.md) · Seed design: [DESIGN](./DESIGN.md) · Accepted decision: [Decision 030](../../docs/decisions.md) · Baseline: `cd75e3c` (post-Spec 005 PR #18)

## 1. Scope and authoritative constraints

Spec 006 generalizes the single `#general` channel to the Phase 1 unified conversation model (Decision 017, Decision 030) on top of Spec 003 (Protocol v2, access barrier, `request_dedup`) and Spec 005 (communities, default roles `Owner`/`Mod`/`User`, `role_scopes`, `AccessState`).

**Binding constraints (accepted decisions, do not contradict):**
- **Unified conversations (017, 030):** Channels, 1:1 DMs, group DMs, and threads share one `conversations` table with immutable application-generated UUIDv7 IDs (018).
- **Messaging persistence boundary (013, 030):** `messages` and `message_sequences` must have **zero foreign keys** into `conversations`, `categories`, `communities`, or `accounts`. No cross-domain joins from unrelated modules into `messages`.
- **RBAC (003, 029):** Additive 9-bit permissions (`community → category → channel`), no explicit deny rules or per-user overrides, no custom role creation in Phase 1. `Owner` (`communities.owner_account_id`) always holds all 9 bits regardless of `access_mode` or `role_scopes`.
- **Social privacy (005, 030):** Same-instance DMs require no friendship or shared community; no user directory (exact normalized username lookup only, rate-limited). User blocking is deferred past Phase 1.
- **Sync & write-time authorization (014, 027, 003 SYNC):** All mutations use UUIDv7 `request_id` + 24 h `request_dedup`; entity versions allocate under row locks via `entity_version_seq`; access-changing transactions run under the `003` lock order and stale-reconciliation barrier; access is enforced at connection write time; protocol v2 changes must remain forward-compatible for older v2 decoders.
- **Client boundary (025):** Rust (`chat-core`) owns sync state, conversation/thread caches, message version reconciliation, and permission-derived UI flags; SolidJS/TypeScript is presentation and transport glue only.
- **Spec 007 compatibility (031):** `conversations.id` stays stable, `conversations[].last_seq` is authoritative per conversation (including threads), and soft-deleted messages keep `seq` strictly contiguous with zero holes.

**Out of scope for Spec 006:** Read state / unread badges (Spec 007), Linux Tauri shell (Spec 008), media/MoQ (Spec 009), custom roles, multi-community creation, user blocking, friendships, presence, attachments, reactions, `@mentions`, full-text search, pins, link previews, GIFs, group DM kick/ownership, channel topics/slowmode, nested threads, standalone (non-message-attached) threads.

---

## 2. Discrepancies identified against live Spec 003/005 code

Audit of seed [DESIGN.md](./DESIGN.md) against `cd75e3c` surfaced eight concrete mismatches that the detailed design (`DESIGN.md` update) must resolve:

1. **Message wire field names (`006 DESIGN` vs `003 DESIGN` & `chat-core/src/v2.rs`):** Seed `006 DESIGN` wrote `{id, author_id, author_display_name, ...}`, but live v2 `Message` uses `{message_id, conversation_id, seq, author_account_id, body, created_at}` and resolves display names via `users[]`. Renaming fields breaks v2 compatibility; adding `author_display_name` causes stale display-name drift. **Requirement:** Keep `message_id`, `conversation_id`, `seq`, `author_account_id`, `created_at`; add optional `edited_at`, `deleted_at`, and `version` (`body` becomes `Option<String>`, `null`/omitted when deleted); use `message_id` consistently in `message_updated` and `message_deleted`.
2. **Duplicate `participant_ids` on `conversations[]` (`006 DESIGN` vs `003 SYNC`):** `003 SYNC` already models `participant` as an independent synced entity (`participants[]`, `participant_upserted`, `participant_removed`, wired in `chat-core/src/v2.rs`, `SnapshotReducer`, and `allows_lists`/`allows_event`) and forbids nesting one entity's state under another's version. **Requirement:** Do not add `participant_ids` to `conversations[]`; sync DM/group-DM membership exclusively via `participants[]` and `participant_upserted`/`participant_removed`.
3. **Missing `conflict` error code in v2 (`chat-core/src/v2.rs`):** `006 DESIGN` requires `conflict` (e.g., duplicate thread on `parent_message_id`), but `v2::ErrorCode` lacks a `Conflict` variant. **Requirement:** Add non-retryable `ErrorCode::Conflict` (`"conflict"`) to `chat_core::v2::ErrorCode`.
4. **JSON patch tri-state ambiguity (`update_channel.category_id`, `update_group_dm.name`):** Plain `Option<T>` cannot distinguish "omit field (no change)" from "`null` (uncategorize channel / clear group DM name)" while honoring `003 SYNC`'s omit-unset-fields dedup hashing rule. **Requirement:** Use explicit tri-state patch fields (`Absent` omitted on wire / `Null` clears to SQL `NULL` / `Value(T)` sets value) for nullable mutable fields.
5. **Hardcoded `communities`-only scope locks (`server/src/chat/access.rs`, `request.rs`):** `AccessState.stale_scope`, `scope_transaction`, `Completion`, `reconcile`, `send_message`, and `recover_unknown` currently lock only `communities WHERE id = $1 FOR NO KEY UPDATE`. DMs, group DMs, and DM threads have `community_id IS NULL`. Additionally, PostgreSQL `SELECT ... FOR NO KEY UPDATE` on a newly inserted uncommitted `conversations` row returns 0 rows immediately without waiting, which would break `003` stale reconciliation on `create_dm` / `create_group_dm`. **Requirement:** Generalize scope keys to `Community(Uuid)`, `Conversation(Uuid)` (always the top-level conversation), and an already-committed row lock for DM/group-DM creation (e.g., sorted `accounts` rows `FOR NO KEY UPDATE`).
6. **Thread dynamic access across write-time boundaries (`v2.rs`, `access.rs`, `request.rs`, `store.rs`):** `AccessState.visible_conversation_ids` holds only top-level conversations (`channel`, `dm`, `group_dm`), never thread IDs. **Requirement:**
   - `allows_lists` checks threads via `parent_id ∈ visible_conversation_ids`.
   - `Audience` for thread events carries both `conversation_id` (for `entity.key`) and `parent_id` (for `visible_conversation_ids` check).
   - `request_dedup` stored target metadata and `request::Target` record the top-level `access_conversation_id` (`parent_id` for threads) so `history`, dedup replays, and `request_status` authorize without DB lookups at write time; `delete_channel` and `leave_group_dm` require `CommunityLeft`-style first-response handling so the initial response is delivered to the caller while later replays return `forbidden`.
   - `store::policy_access` must load active DMs/group DMs into visible conversations, DM/group-DM co-participants into `peers`, and category `role_scopes` + `conversations.category_id` into `rbac::Channel`.
7. **Server `HistoryCache` staleness & `BrowserClient` single-conversation limit:** `HistoryCache` (`history_cache.rs`) has no edit/delete update path and overwrites by `seq` unconditionally, risking serving deleted/pre-edit bodies from cache. `BrowserClient` (`chat-core/src/v2/browser.rs`) stores only one active conversation's messages. **Requirement:** `HistoryCache` must update/reconcile cached messages by highest `version` on `edit_message`/`delete_message` (and never regress a higher cached `version` during SQL reads); `BrowserClient` must support switching conversations and viewing a parent conversation + open thread panel simultaneously.
8. **Live `0006` migration artifacts & tombstone purge safety:** `0006_community_roles.sql` defines view `public_channel_members` and trigger `validate_role_scope()` referencing `channels`, and `snapshot.rs` does not yet filter `role_scopes(scope_type='category')` against active `categories`. `store::purge_deleted` references `channels`. **Requirement:** Drop/replace `public_channel_members`, update `validate_role_scope()` for `conversations(kind='channel')` and `categories`, update `snapshot.rs` and `purge_deleted` for `categories`/`conversations`/`conversation_participants`, and **never** hard-purge soft-deleted `messages` rows while the conversation exists (preserves contiguous `seq`).

---

## 3. Clarified functional requirements

### 3.1 Categories and channels
- **Entities & sync:** Add `category` (`id`, `community_id`, `name`, `position`, `access_mode`, `version`) to `003 SYNC` (`categories[]` in `snapshot_chunk`, `category_upserted`, `category_removed`, audience = active community members). Extend `conversations[]` with `category_id?`, `parent_message_id?`, `position`, `access_mode?` (channels only), `archived_at?`.
- **Operations:** Deduplicated v2 requests `create_category`, `update_category`, `delete_category`, `create_channel`, `update_channel`, `delete_channel`, `set_role_scope`.
- **Authorization:** Creating/deleting categories or channels requires community-scoped `manage_channels`. Updating a category requires effective `manage_channels` on that category; updating a channel requires effective `manage_channels` on the channel (and, when changing `category_id`, `manage_channels` at community scope or on both source and destination scopes).
- **`set_role_scope`:** Requires effective `manage_channels` on the target scope (`category` or `channel`). Only channel-applicable bits (`manage_channels`, `moderate_messages`, `view_channel`, `send_messages`) are permitted (`bad_request` otherwise). Targeting the `Owner` role is rejected (`bad_request`). Actors cannot grant or revoke bits they do not themselves effectively hold in that scope (`Owner` always permitted). Passing `permissions: []` soft-deletes the active `role_scopes` row and emits `role_scope_removed` (no-op if none exists).
- **Category deletion:** Soft-deletes the category, moves its active channels to `category_id = NULL` (bumping each channel's `version` and emitting `conversation_upserted`), and soft-deletes category-scoped `role_scopes` (emitting `role_scope_removed`). Runs as a `003` permission-changing tx locking `communities` `FOR NO KEY UPDATE` whenever any affected channel's visibility or permissions could change (or unconditionally on category delete for simplicity).
- **Channel deletion & `#general`:** `#general` is an ordinary channel after migration (renameable and deletable; UI renders an empty state if 0 channels are visible). `delete_channel` runs as a `003` permission-changing tx: soft-deletes the channel, all its active child threads, and its channel-scoped `role_scopes`; preserves `messages` rows (inaccessible once deleted).
- **Channel archiving:** `update_channel { archived: true | false }` toggles `archived_at` (`now()` or `NULL`; idempotent if already in target state). When a channel is archived, `send_message`, `edit_message`, `create_thread`, and `archive_thread` (unarchive) are rejected with `forbidden` in the channel and its child threads; history remains readable.

### 3.2 DMs and group DMs
- **Target resolution:** `create_dm`, `create_group_dm`, and `add_group_dm_member` resolve each target by **exact one** of `account_id` or exact normalized `username` (both or neither → `bad_request`). Unknown or soft-deleted accounts return `not_found`. Exact-username lookups share a 10/min per-account rate limit (returning `rate_limited` with `retry_after_ms`).
- **1:1 DMs (`create_dm`):** Self-DMs return `bad_request`. Canonical pair `(min(a,b), max(a,b))` enforces at most one active 1:1 DM per account pair. Re-calling `create_dm` for an existing active pair (even with a new `request_id`) returns `dm_ready {conversation}` idempotently without creating a duplicate or resnapshotting. Newly created 1:1 DMs run as a `003` permission-changing tx for both accounts. Participants cannot be added to or removed from a 1:1 DM.
- **Group DMs (`create_group_dm`, `update_group_dm`, `add_group_dm_member`, `leave_group_dm`):**
  - Peer model (no owner, no kick in Phase 1). Cap configurable via `GROUP_DM_MAX_PARTICIPANTS` (default `16`, must be `>= 2`).
  - `create_group_dm` takes optional `name` and 1–15 distinct non-self targets (2–16 total including creator; self or duplicate targets → `bad_request`; exceeding cap → `bad_request`).
  - Any active participant may rename or clear the name (`update_group_dm`), add a non-member up to the cap (`add_group_dm_member`; at cap → `conflict`; already active participant → idempotent return without version bump; previously left member → clears `deleted_at`, updates `joined_at`, bumps `version`, grants access to full history), or leave (`leave_group_dm`).
  - Leaving a group DM with >= 1 remaining participant keeps the group active; when the last participant leaves (0 remaining), soft-delete the `conversations` row and all its active child threads in the same transaction.
  - All membership changes run as `003` permission-changing transactions updating `visible_conversation_ids` **and** `peers` for all affected accounts (including remaining group members on leave so former non-community peers are pruned from `AccessState.peers`).
- **User projection:** Snapshots include in `users[]` every account sharing at least one visible community **or** active DM/group DM with the caller (plus self).

### 3.3 Threads (strictly message-attached)
- **Creation (`create_thread`):** Caller must be authorized to send in a non-archived top-level conversation (`channel` with `view_channel | send_messages`, or active participant in `dm`/`group_dm`). Rejects `parent_conversation_id` that is a `thread` (no nesting → `bad_request`), archived parent (`forbidden`), or missing/soft-deleted `parent_message_id` in that parent (`not_found`, checked via messaging module boundary). Unique partial index enforces <= 1 active (non-deleted) thread per `parent_message_id`; duplicate creation with a different `request_id` returns `conflict`.
- **Dynamic inheritance:** `AccessState.visible_conversation_ids` stores top-level conversations only. Creating a thread does **not** mutate `AccessState` or trigger resnapshots. Revoking parent channel access or leaving a group DM immediately blocks thread live events, history, and dedup replays at the write barrier.
- **Archiving (`archive_thread {conversation_id, archived}`):** Permitted for `created_by_account_id == caller`, `moderate_messages` on the parent channel, or any active participant for DM/group-DM threads (unarchiving is rejected with `forbidden` if parent channel is archived). Archived threads reject `send_message` and `edit_message` with `forbidden`; history stays readable.
- **Deleted parent message:** Soft-deleting `parent_message_id` does not delete or archive the attached thread; clients show the deleted tombstone with its thread chip intact.

### 3.4 Message editing and soft-deletion
- **`edit_message {conversation_id, message_id, body}`:** Caller must have conversation access (and `view_channel` on parent if thread), be the author (`account_id == caller`), and neither the conversation nor its parent may be archived. `body` must pass `chat_core::valid_body` (trimmed non-empty, `<= 4096` UTF-8 bytes, no NUL). Target message must exist in `conversation_id` with `deleted_at IS NULL` (`not_found` if missing or deleted). Sets `body`, `edited_at = now()`, allocates `version` under row lock, updates `HistoryCache`, and publishes `message_updated`. No-op edit (identical `body`) returns current message without modifying `edited_at` or `version`.
- **`delete_message {conversation_id, message_id}`:** Caller must have conversation access and either be the author or hold effective `moderate_messages` on the channel/parent channel (in DMs/group DMs, author only). Soft-deletes by setting `body = NULL`, `deleted_at = now()`, allocating `version` under row lock, updating `HistoryCache`, and publishing `message_deleted`. Preserves `id`, `conversation_id`, `sequence`, `account_id`, `created_at` so `seq` stays contiguous. Deleting an already-deleted message is idempotent (returns current `deleted_at`/`version` without bumping `version` or emitting an event).
- **Event envelope & reconciliation:** `message_updated` and `message_deleted` carry `entity: {type: "conversation", key: "<conversation_id>"}` (routed via parent for threads), top-level `version` matching `data.version`, and reconcile in `HistoryCache` and `chat-core` via highest-`version`-wins per `003 SYNC`.

### 3.5 Client core and minimal SolidJS UI
- `chat-core` maintains per-conversation message caches, supports switching active top-level conversations and opening/closing one thread side panel concurrently, applies `category_*`, `participant_*`, `message_updated`, and `message_deleted` events (highest-`version`-wins), derives thread reply counts from `thread.last_seq` (no message scan), and exposes permission-gated UI flags (can manage channels, can edit/delete per message, can archive thread).
- SolidJS sidebar lists community name, categorized channels ordered by `(position, id)` + uncategorized channels (visible only), and DMs/group DMs with a "New DM / Group DM" dialog (co-member picker by `account_id` + exact username input). Main pane renders messages, `(edited)` label, deleted tombstones (preserving thread chip if attached), inline edit/delete controls, and "Start thread" / reply-count chip. Collapsible thread panel shows thread messages, composer (disabled when archived), and archive/unarchive control.

---

## 4. Documented assumptions and engineering defaults

| Area | Assumed default (for `DESIGN.md` unless overridden) | Rationale |
| --- | --- | --- |
| Name validation | Trim leading/trailing whitespace; require 1–64 Unicode chars, no ASCII control chars (`\x00`–`\x1f`, `\x7f`) or newlines, for categories, channels, threads, and group DM names | Matches `UpdateCommunity` trimming + prevents UI/log spoofing |
| Ordering ties | Sort categories and channels by `(position ASC, id ASC)`; `position` is signed 32-bit `integer`, default `0` | Deterministic ordering across SQL and clients |
| `conversations.access_mode` | Nullable in SQL (`CHECK ((kind = 'channel') = (access_mode IS NOT NULL))`) and omitted on wire for `dm`/`group_dm`/`thread` | Prevents meaningless `'community'` values on DMs/threads |
| Group DM responses | `dm_ready`, `group_dm_created`, `group_dm_member_added` return `{conversation}` while participants sync via `participants[]` / `participant_upserted` (or snapshot) | Follows `003 SYNC` non-nesting rule; matches `005` mutation responses |
| Re-added group DM member | Sees full existing group DM history; `joined_at` updates to `now()`; `deleted_at` cleared with new `version` | Phase 1 has no per-member history floor; matches channel model |
| Empty category UI | Hide categories with 0 visible channels for users lacking `manage_channels`; show empty categories to `manage_channels` holders so they can add/manage channels | Avoids clutter while keeping management usable |
| `GROUP_DM_MAX_PARTICIPANTS` | Server env var parsed in `config.rs`, default `16`, validated `>= 2`; lowering below an existing group's size blocks new adds without kicking existing members | Safe operational config behavior |
| `delete_message` on already-deleted | Idempotent success returning existing `(conversation_id, message_id, deleted_at, version)` with no `version` bump or bus event | Matches `006 DESIGN` line 92 and avoids churn |
| `edit_message` with identical body | Idempotent no-op returning existing message without setting `edited_at`, bumping `version`, or emitting `message_updated` | Avoids spurious `(edited)` markers |

---

## 5. Open questions requiring stakeholder clarification

Decisions 001–031 settle the high-level architecture. The following items are genuinely underspecified or represent policy tradeoffs and are flagged for Paul's confirmation (each has a recommended default so `t_721cd5ce` can proceed without blocking unless overridden):

- **OQ-1 — `categories.access_mode` semantics and private category visibility:**
  - *Question:* `006 DESIGN` puts `access_mode ('community' | 'scoped')` on `categories`, whereas `005 DESIGN` and `rbac.rs` only evaluate `access_mode` on `channels`. Should `category.access_mode = 'scoped'` act as a category-wide inheritance gate (blocking community channel grants for all channels inside it), AND should `scoped` category names remain in `categories[]` (audience = `community_id`) or be hidden from users without grants?
  - *Recommended default:* Keep `categories.access_mode` as an inheritance gate — a channel inherits community channel grants iff **both** `channel.access_mode = 'community'` and (its category is `NULL` or `category.access_mode = 'community'`). Keep `category` audience = `community_id` (consistent with `role_scopes` in Spec 005) and hide empty categories in UI for non-managers. *(Alternative: drop `categories.access_mode` entirely and rely on `channel.access_mode` + category `role_scopes`.)*
- **OQ-2 — `set_role_scope` revocation symmetry and Mod self-lockout:**
  - *Question:* Should `set_role_scope` prevent an actor from *revoking* bits they do not hold (matching `005`'s symmetric `set_member_roles` rule), and may a `Mod` lock themselves out of a channel (e.g., setting `access_mode = 'scoped'` before granting `Mod` access)?
  - *Recommended default:* Enforce symmetric grant-and-revoke anti-escalation against the actor's effective permissions in that scope; reject targeting `Owner`; permit `Mod` self-lockout because `Owner` always retains immutable full access.
- **OQ-3 — Author self-deletion inside archived channels and threads:**
  - *Question:* `006 DESIGN` states archived channels/threads reject `send_message` and `edit_message` while `moderate_messages` can still delete messages, but is silent on whether the *author* can soft-delete their own message in an archived channel/thread (or DM thread).
  - *Recommended default:* Allow authors to soft-delete their own messages even in archived channels and threads (preserving user control over own content), while `moderate_messages` can delete any message in archived channels/threads.
- **OQ-4 — DMs for accounts with zero community memberships:**
  - *Question:* Accounts registered with `approval_required = true` (pending/rejected) or via `signup_code` have 0 communities. Should they be permitted to initiate and receive DMs on the instance in Phase 1 (before user blocking exists)?
  - *Recommended default:* Allow any active authenticated account on the instance to initiate/participate in DMs per Decision 005 (no community prerequisite). *(Alternative: require active membership in >= 1 community to initiate new DMs in Phase 1 until blocking lands.)*
- **OQ-5 — Exact-username lookup rate limit on multi-member `create_group_dm`:**
  - *Question:* Charging 1 lookup token per `username` against the 10/min anti-enumeration limit prevents creating an 11–16 person group DM purely via usernames in one call; charging 1 token per request widens enumeration to 150 usernames/min.
  - *Recommended default:* Share a single 10/min per-account exact-username lookup bucket across Spec 005 direct invites and Spec 006 DM/group-DM lookups; charge 1 token per `username` entry (0 tokens for `account_id` entries).
- **OQ-6 — Channel/category name character set and category name uniqueness:**
  - *Question:* Should channel names restrict characters to lowercase slugs (`[a-z0-9-]`) or permit trimmed 1–64 Unicode names with case-insensitive uniqueness? Should category names also be case-insensitively unique per community?
  - *Recommended default:* Allow trimmed 1–64 non-empty Unicode without control chars/newlines for all names; enforce case-insensitive uniqueness (`lower(name)`) on active channel names **and** active category names per community.
- **OQ-7 — Legacy `messages.request_id` and `messages.author` columns:**
  - *Question:* Should Spec 006's migration drop the unused v1 `messages.request_id` (and unique index) and `messages.author` columns (removing legacy v1 test helpers in `messages.rs`), or leave them for a separate cleanup?
  - *Recommended default:* Drop legacy `messages.request_id` (plus its unique index) and `messages.author` in Spec 006 so the `messages` table cleanly matches v2 and Decision 013.

---

## 6. Definitive acceptance criteria

Spec 006 is complete when **all** criteria below pass automated verification (real PostgreSQL, both WSS and WebTransport, Rust workspace checks, and browser UI build/smoke tests):

### Schema, migration, and boundary (Decision 013)
- **AC-1:** Fresh installs and populated pre-006 upgrades produce the identical schema (`categories`, `conversations`, `conversation_participants`, renamed `messages.conversation_id` and `message_sequences.conversation_id`, `messages.{version, edited_at, deleted_at}`, nullable `messages.body` check), preserving `#general`'s UUID, existing messages, sequences, and `role_scopes`.
- **AC-2:** Zero foreign keys exist from `messages` or `message_sequences` to any other table.
- **AC-3:** DB constraints and triggers enforce conversation `kind` invariants (no nested threads, `dm_pair_a < dm_pair_b`, unique active 1:1 DM pair, unique active `parent_message_id`, case-insensitive unique active channel names, same-community `category_id`, and `validate_role_scope()` validating both `conversations(kind='channel')` and `categories`).
- **AC-4:** `store::purge_deleted` purges expired tombstones in dependency order for `conversation_participants`, `conversations` (threads before parents), `categories`, `communities`, and `accounts`, and **never** hard-deletes soft-deleted `messages` rows.

### Categories, channels, and scoped permissions
- **AC-5:** `Owner` and `Mod` (`manage_channels`) can create, update, reorder, archive/unarchive, and delete categories and channels, including moving a channel into a category and back to uncategorized (`category_id: null`); ordinary `User`s and non-members are rejected with `forbidden`.
- **AC-6:** `set_role_scope` grants/updates category and channel scopes for `CHANNEL_BITS` only, soft-deletes on `permissions: []` (`role_scope_removed`), rejects community-only bits and `Owner` targets (`bad_request`), and blocks privilege escalation (granting or revoking bits not held by the actor).
- **AC-7:** Private (`scoped`) and read-only (`view_channel` without `send_messages`) channels enforce visibility and send authorization across both `channel` and `category` `role_scopes`; `Owner` retains full access regardless of `access_mode` or `role_scopes`.
- **AC-8:** Deleting a category moves its channels to `category_id = NULL` (bumping versions), soft-deletes category `role_scopes`, and resnapshots affected members when visibility/permissions change. Deleting a channel soft-deletes its active child threads and channel `role_scopes`, and immediately revokes live access via the `003` barrier.
- **AC-9:** `#general` can be renamed or deleted without breaking server startup, snapshots, or UI; duplicate active channel names (case-insensitive) return `conflict`.

### DMs and group DMs
- **AC-10:** `create_dm` resolves by `account_id` or exact normalized `username` (never both/neither), rejects self-DMs (`bad_request`), rejects unknown/deleted targets (`not_found`), deduplicates concurrent or repeated creations via canonical pair (returning `dm_ready` idempotently), and updates `AccessState` (`visible_conversation_ids` + `peers`) and snapshots for both accounts.
- **AC-11:** Exact-username lookups in DM/group-DM requests enforce the 10/min per-account rate limit (`rate_limited` + `retry_after_ms`) without leaking user existence beyond exact matches.
- **AC-12:** `create_group_dm` enforces 2–`GROUP_DM_MAX_PARTICIPANTS` (default 16) total distinct active accounts; any active participant can rename/clear name (`update_group_dm`), add members up to the cap (`conflict` when full, idempotent if already a member, reactivates previously left members with full history), or leave (`leave_group_dm`). Non-participants are rejected with `forbidden`.
- **AC-13:** When the last participant leaves a group DM, the `conversations` row and its active child threads are soft-deleted in the same transaction.
- **AC-14:** `users[]` in snapshots and `user_upserted` events include DM/group-DM co-participants who share no community with the caller; leaving a group DM prunes former non-community peers from `AccessState.peers` and immediately blocks further events/history/dedup replays at write time.

### Threads
- **AC-15:** Any user authorized to send in a non-archived top-level conversation (`channel`, `dm`, or `group_dm`) can create a thread on an active non-deleted message in that conversation (`create_thread`). Nested threads (`bad_request`), archived parents (`forbidden`), missing/deleted `parent_message_id` (`not_found`), and duplicate active threads on the same `parent_message_id` (`conflict`) are rejected.
- **AC-16:** Creating a thread does **not** mutate `AccessState` or trigger community-wide resnapshots; revoking parent channel access or leaving a group DM immediately cuts off all child-thread live events, history, and dedup/status replays at write time (verified over both WSS and WebTransport).
- **AC-17:** `archive_thread` toggles `archived_at` for thread creator, `moderate_messages` holders (channel threads), or active DM/group-DM participants, and rejects unauthorized callers (`forbidden`). Archived channels and archived threads reject `send_message` and `edit_message` with `forbidden` while preserving history reads; soft-deleting `parent_message_id` leaves the thread intact.

### Message editing and soft-deletion
- **AC-18:** `edit_message` allows only the message author on an accessible, non-archived conversation (and non-archived parent for threads) to edit a non-deleted message with a valid body (`chat_core::valid_body`); sets `edited_at`, bumps `version`, updates `HistoryCache`, and emits `message_updated`. Identical-body edits are idempotent no-ops.
- **AC-19:** `delete_message` allows the author or `moderate_messages` (channel/channel-thread only; author only in DMs/group DMs) to soft-delete a message: sets `body = NULL`, `deleted_at = now()`, bumps `version`, preserves contiguous `seq`, updates `HistoryCache`, and emits `message_deleted`. Repeated deletes are idempotent without churning `version`.
- **AC-20:** Ordering, `request_dedup` idempotency/conflict detection, `request_status`, and `history` paging pass uniformly for channels, DMs, group DMs, and threads; `HistoryCache` and `chat-core` reconcile edits/deletes via highest-`version`-wins and never serve stale/deleted bodies after commit.

### Protocol, client core, UI, and verification gates
- **AC-21:** Protocol v2 extensions (`category` entity, `Conversation` additions, `Message` edit/delete fields, `ErrorCode::Conflict`, new requests/events) remain decodable by pre-006 v2 decoders (unknown lists/fields/events/codes ignored) and enforce `request_dedup` canonical hashing and `003` access-barrier lock ordering (including `ScopeKey` reconciliation for DMs/group DMs).
- **AC-22:** `chat-core` manages multiple conversations + an open thread side panel simultaneously, computes thread reply counts from `last_seq`, and exposes permission-gated UI state without duplicating domain logic in TypeScript.
- **AC-23:** SolidJS UI renders categorized + uncategorized visible channels, DMs/group DMs with "New DM / Group DM" modal, message `(edited)` indicators, deleted tombstones (retaining thread chips), inline edit/delete controls, and a collapsible thread panel with archive/unarchive controls.
- **AC-24:** All repository checks pass cleanly: `cargo fmt --all --check`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, `cargo test --workspace --locked`, `cargo test --workspace --locked -- --ignored` (real PostgreSQL), WASM build, and `npm --prefix web run build`.
