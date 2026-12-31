# 006 Design: Channels, Categories, DMs, Threads and Message Edits

Parent: [README](./README.md) · Decision 030 · RBAC: [005 DESIGN](../005-community-roles-and-invitations/DESIGN.md) · Sync & barrier: [003 SYNC](../003-sync-protocol-and-resync/SYNC.md)

## Unified conversation model

Decision 017 models channels, DMs, group DMs, and threads as one `conversations` entity so per-conversation sequence ordering, idempotent sends, history paging, and read state work uniformly. Messaging tables (`messages`, `message_sequences`) remain free of foreign keys into `conversations` or `accounts` so message persistence stays independently replaceable (decision 013).

### Schema

All synced entity rows carry `version bigint NOT NULL DEFAULT nextval('entity_version_seq')` and `deleted_at timestamptz NULL`, updated under row lock per `003 SYNC`.

- **`categories`** (new synced entity):
  - `id uuid PRIMARY KEY` (UUIDv7)
  - `community_id uuid NOT NULL REFERENCES communities(id)`
  - `name text NOT NULL CHECK (char_length(name) BETWEEN 1 AND 64)`
  - `position integer NOT NULL DEFAULT 0`
  - `access_mode text NOT NULL DEFAULT 'community' CHECK (access_mode IN ('community', 'scoped'))`
  - `version bigint NOT NULL`, `deleted_at timestamptz NULL`
- **`conversations`** (replaces `channels` from `0001_messaging.sql`, preserving existing `#general` UUID):
  - `id uuid PRIMARY KEY` (UUIDv7)
  - `kind text NOT NULL CHECK (kind IN ('channel', 'dm', 'group_dm', 'thread'))`
  - `community_id uuid NULL REFERENCES communities(id)` (`NOT NULL` for `channel` and channel-parented `thread`; `NULL` for `dm`, `group_dm`, and DM-parented `thread`)
  - `category_id uuid NULL REFERENCES categories(id) ON DELETE SET NULL` (only permitted when `kind = 'channel'`)
  - `parent_id uuid NULL REFERENCES conversations(id)` (`NOT NULL` iff `kind = 'thread'`; application + trigger/check enforces parent `kind IN ('channel', 'dm', 'group_dm')` — **no nested threads**)
  - `parent_message_id uuid NULL` (`NOT NULL` iff `kind = 'thread'`; no FK to `messages` per decision 013; partial unique index `UNIQUE (parent_message_id) WHERE parent_message_id IS NOT NULL AND deleted_at IS NULL` enforces at most one active thread per message)
  - `name text NULL CHECK (name IS NULL OR char_length(name) BETWEEN 1 AND 64)` (`NOT NULL` for `channel` and `thread`; optional for `group_dm`; `NULL` for `dm`)
  - `position integer NOT NULL DEFAULT 0` (sort order for channels within a category or uncategorized group)
  - `access_mode text NOT NULL DEFAULT 'community' CHECK (access_mode IN ('community', 'scoped'))` (applies to `channel`; inherits `005` RBAC rules)
  - `created_by_account_id uuid NULL REFERENCES accounts(id)` (used for thread-starter archive permission)
  - `dm_pair_a uuid NULL`, `dm_pair_b uuid NULL` (`NOT NULL` iff `kind = 'dm'`, `CHECK (dm_pair_a < dm_pair_b)`, partial unique index `UNIQUE (dm_pair_a, dm_pair_b) WHERE kind = 'dm' AND deleted_at IS NULL`)
  - `archived_at timestamptz NULL`
  - `version bigint NOT NULL`, `deleted_at timestamptz NULL`
  - Partial unique channel-name index: `UNIQUE (community_id, lower(name)) WHERE kind = 'channel' AND deleted_at IS NULL`
- **`conversation_participants`** (explicit membership for `dm` and `group_dm` only; channels use `005` RBAC and threads inherit from `parent_id`):
  - `conversation_id uuid NOT NULL REFERENCES conversations(id)`
  - `account_id uuid NOT NULL REFERENCES accounts(id)`
  - `joined_at timestamptz NOT NULL DEFAULT now()`
  - `version bigint NOT NULL`, `deleted_at timestamptz NULL`
  - `PRIMARY KEY (conversation_id, account_id)`
- **Messaging tables (`messages` and `message_sequences`, decision 013 boundary):**
  - Rename `channel_id` → `conversation_id` on `messages` and `message_sequences` (no cross-domain FKs).
  - Add `version bigint NOT NULL DEFAULT nextval('entity_version_seq')`, `edited_at timestamptz NULL`, and `deleted_at timestamptz NULL` to `messages`.
  - Relax `body` to nullable with check:
    `CHECK ((deleted_at IS NULL AND body IS NOT NULL AND octet_length(body) BETWEEN 1 AND 4096) OR (deleted_at IS NOT NULL AND body IS NULL))`.

## Conversation behaviors and authorization

### Channels and categories

- Creating, updating, reordering, or deleting categories and channels requires `manage_channels` (at community scope for creation/deletion, or effective scope for channel updates).
- **Deleting a category** soft-deletes the category (`deleted_at = now()`, new `version`), moves its channels to `category_id = NULL` (bumping each channel's `version`), and soft-deletes category-scoped `role_scopes` rows. If any affected channel had `access_mode = 'scoped'` or relied on category grants, run as a `003` permission-changing transaction locking `communities` `FOR NO KEY UPDATE`.
- **Configuring private or read-only channels (`set_role_scope`):** Requires `manage_channels` and respects `005`'s escalation rule (an actor cannot grant permission bits they do not hold in that scope; `Owner` is always allowed). Changing `access_mode`, moving a channel between categories with differing `role_scopes`, deleting a channel, or modifying `role_scopes` runs as a `003` permission-changing transaction locking `communities` `FOR NO KEY UPDATE` and recomputing `visible_conversation_ids` for affected community members.
- **Channel archiving:** Setting `archived_at` prevents new messages, edits, and thread creation in that channel while preserving read-only history (`moderate_messages` may still delete violating messages).

### DMs and group DMs

- **No blocking in Phase 1** (consistent with spec 001 out of scope). Any account on the same instance may initiate a DM with another account without a friendship prerequisite (decision 005).
- **Target resolution:** DM creation and group DM member additions accept either `account_id` (known from a shared community or existing DM) or exact normalized `username` (no user directory, decision 005; exact-username lookups are rate-limited to 10/min per account and return `not_found` if unknown).
- **1:1 DMs (`create_dm`):**
  - Self-DMs are rejected (`bad_request`).
  - Canonical pair `(min(a, b), max(a, b))` deduplicates 1:1 DMs: if an active DM already exists between the two users, return it idempotently without creating a duplicate.
  - Participants cannot be added to or removed from a 1:1 DM.
- **Group DMs (`create_group_dm`, `update_group_dm`, `add_group_dm_member`, `leave_group_dm`):**
  - Peer model (no owner); maximum **16** active participants (`GROUP_DM_MAX_PARTICIPANTS`, default `16`).
  - `create_group_dm` requires 1–15 other valid accounts (2–16 total including creator) and optional `name`.
  - Any active participant may rename (`update_group_dm`), add another account (up to the 16-participant cap), or leave (`leave_group_dm`). Kicking peers is not part of Phase 1.
  - When the last participant leaves, soft-delete the `conversations` row in the same transaction.
- **Access barrier (`003 SYNC`):** `create_dm`, `create_group_dm`, `add_group_dm_member`, and `leave_group_dm` run as `003` permission-changing transactions locking the `conversations` row `FOR NO KEY UPDATE` (for updates) and updating `visible_conversation_ids` for all affected participants (sorted ascending by `account_id`).

### Threads (strictly message-attached)

- **Creation (`create_thread`):** Any user permitted to send messages in a top-level conversation (`channel`, `dm`, or `group_dm`) may start a thread from an existing, non-deleted message in that conversation (`parent_conversation_id`, `parent_message_id`, `name`).
  - Parent conversation must not itself be a `thread` (no nested threads) and must not be archived.
  - Verify `parent_message_id` exists in `parent_conversation_id` and is not soft-deleted via the messaging module.
  - Unique partial index on `parent_message_id` enforces at most one active thread per message (duplicate attempts with a different `request_id` return `conflict`).
- **Dynamic access inheritance (`AccessState` optimization):**
  - `AccessState.visible_conversation_ids` stores **top-level** visible conversations (`channel`, `dm`, `group_dm`).
  - Every authorization and event-delivery check for a thread resolves `thread.parent_id` and checks `visible_conversation_ids.contains(&parent_id)` (and, for `send_message` in a channel thread, checks effective `send_messages` permission on the parent channel).
  - Consequently, creating a thread does **not** mutate `AccessState` or trigger community-wide resnapshots, while revoking access to a parent channel or leaving a group DM immediately cuts off all child threads at write time.
- **Archiving (`archive_thread`):** Allowed for `created_by_account_id == caller` or `moderate_messages` on the parent channel (for DM/group DM threads, any active participant). Archived threads reject `send_message` and `edit_message` with `forbidden`; `moderate_messages` deletion still works on archived channel threads.

### Message editing and soft-deletion

- **Edit (`edit_message {conversation_id, message_id, body}`):**
  - Caller must have access to the conversation, be the message's author (`account_id == caller`), and the conversation (and parent if thread) must not be archived.
  - Message must exist in `conversation_id` and have `deleted_at IS NULL`; `body` must be 1–4096 UTF-8 bytes.
  - Updates `body`, sets `edited_at = now()`, allocates `version = nextval('entity_version_seq')` under row lock, commits, and publishes `message_updated`.
- **Delete (`delete_message {conversation_id, message_id}`):**
  - Caller must have access to the conversation and either be the author (`account_id == caller`) or hold `moderate_messages` on the channel (or parent channel for a channel thread). In DMs/group DMs, only the author may delete their own messages.
  - Soft-delete sets `body = NULL`, `deleted_at = now()`, and allocates `version = nextval('entity_version_seq')` under row lock.
  - **`seq` stays contiguous:** The row retains `id`, `conversation_id`, `seq`, `account_id`, and `created_at` so `history` paging and client gap detection never see sequence holes. Deleting an already-deleted message is idempotent.
  - Publishes `message_deleted`. Clients render tombstones for deleted messages (or collapse them unless a thread attaches to `parent_message_id`).

## Protocol v2 extensions (`003 SYNC` compliance)

### Synced entity updates

- **New entity `category`:** key `category_id`, audience `community_id`, snapshot list `categories?: [...]`, events `category_upserted` and `category_removed`.
- **`conversations[]` shape:** `{id, kind, community_id?, category_id?, parent_id?, parent_message_id?, created_by_account_id?, name?, position, access_mode?, participant_ids?, archived_at?, last_seq, version}`. Snapshots include all top-level conversations in `visible_conversation_ids` plus all non-deleted threads whose `parent_id` is in `visible_conversation_ids`. Thread snapshots and upserts include the durable creator account ID for archive authorization.
- **`users[]` in snapshots:** Includes accounts who share any visible community **or** any visible DM / group DM with the caller so DM headers and authors always resolve.
- **Message shape & events:** `message_created` and `history_response` items include `{id, conversation_id, seq, author_id, author_display_name, body, created_at, edited_at?, deleted_at?, version}`. Deleted rows have an empty wire body and a populated `deleted_at`; SQL retains NULL for the deleted body. Add events `message_updated {id, conversation_id, seq, body, edited_at, version}` and `message_deleted {id, conversation_id, seq, deleted_at, version}` (audience = conversation's visible set, resolved via `parent_id` for threads; clients apply highest-`version`-wins per `003 SYNC`).

Oversized `request_status` replies contain consecutive bounded frames with the same request ID and results partitioned in request order. WebTransport returns these frames on the request stream before finishing it; ordinary responses retain a single frame.

### Protocol v2 mutating requests (deduplicated via `003` `request_dedup`)

| `type` | Payload | Response | Authorization |
| --- | --- | --- | --- |
| `create_category` | `community_id`, `name`, `position?`, `access_mode?` | `category_created {category}` | `manage_channels` |
| `update_category` | `category_id`, `name?`, `position?`, `access_mode?` | `category_updated {category}` | `manage_channels` |
| `delete_category` | `category_id` | `category_deleted {category_id}` | `manage_channels` |
| `create_channel` | `community_id`, `name`, `category_id?`, `position?`, `access_mode?` | `channel_created {conversation}` | Community-scoped `manage_channels`; category must be active and belong to the community |
| `update_channel` | `conversation_id`, `name?`, `category_id?`, `position?`, `access_mode?`, `archived?` | `channel_updated {conversation}` | `manage_channels` |
| `delete_channel` | `conversation_id` | `channel_deleted {conversation_id}` | `manage_channels` |
| `set_role_scope` | `community_id`, `role_id`, `scope_type`, `scope_id`, `permissions[]` | `role_scope_updated {role_scope}` | `manage_channels` + escalation check |
| `create_dm` | `target_account_id?`, `username?` | `dm_ready {conversation}` | authenticated (not self) |
| `create_group_dm` | `name?`, `members[]` (`account_id` or `username`) | `group_dm_created {conversation}` | authenticated (2–16 total) |
| `update_group_dm` | `conversation_id`, `name?` | `group_dm_updated {conversation}` | active participant |
| `add_group_dm_member` | `conversation_id`, `account_id?`, `username?` | `group_dm_member_added {conversation}` | active participant (<= 16) |
| `leave_group_dm` | `conversation_id` | `group_dm_left {conversation_id}` | active participant |
| `create_thread` | `parent_conversation_id`, `parent_message_id`, `name` | `thread_created {conversation}` | `send_messages` / participant on non-archived parent |
| `archive_thread` | `conversation_id`, `archived` | `thread_updated {conversation}` | creator / `moderate_messages` / DM participant |
| `edit_message` | `conversation_id`, `message_id`, `body` | `message_updated {message}` | author on accessible non-archived conversation |
| `delete_message` | `conversation_id`, `message_id` | `message_deleted {conversation_id, message_id, deleted_at, version}` | author or `moderate_messages` |

## Minimal SolidJS navigation UI

- **Sidebar:** Community name, categorized channels (ordered by `position`, only visible channels shown, plus uncategorized channels), and DMs / Group DMs section with a "New DM / Group DM" dialog (selecting co-members or entering exact username).
- **Main pane:** Active conversation timeline showing messages, `(edited)` indicator, deleted tombstones, inline edit/delete controls (gated by permissions/authorship), and a "Start thread" / reply-count chip on messages.
- **Thread panel:** Collapsible side panel showing the thread's message stream, composer (disabled when archived), and archive/unarchive button when permitted.

## Open for later phases

Attachments, reactions, `@mentions`, full-text search, pinned messages, link previews, GIFs, user blocking, group DM kick/ownership controls, channel topic/slowmode.
