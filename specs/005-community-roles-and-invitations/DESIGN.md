# 005 Design: Community Roles, Scoped Permissions and Invitations

Parent: [README](./README.md) · Decision 029 · Auth: [002 DESIGN](../002-account-registration-and-login/DESIGN.md) · Sync & barrier: [003 SYNC](../003-sync-protocol-and-resync/SYNC.md)

## Permissions and default roles

Phase 1 ships the three default roles from decision 003 (`Owner`, `Mod`, `User`) stored in the `roles` table so custom roles can be added post-Phase-1 without schema changes. Permissions are additive, granular, and scoped across `community → category → channel`, with no explicit deny rules or per-user overrides.

### Permission bitmask

Stored in PostgreSQL as `bigint` bitmasks and serialized on the wire as sorted arrays of stable `snake_case` strings (for readability and canonical dedup hashing).

| Bit | Wire name | Scopes | Meaning |
| --- | --- | --- | --- |
| 0 | `manage_community` | Community | Edit community name and settings (`approval_required`) |
| 1 | `manage_roles` | Community | Assign/unassign roles within escalation limits (never `Owner`) |
| 2 | `manage_channels` | Community / Category / Channel | Create, edit, archive, delete categories and channels in scope; manage channel `role_scopes` |
| 3 | `create_invite` | Community | Create invitations and view/revoke own invitations |
| 4 | `approve_members` | Community | View pending join requests; approve or reject membership; view/revoke any community invite |
| 5 | `remove_members` | Community | Remove members from the community (subject to hierarchy rules below) |
| 6 | `moderate_messages` | Community / Category / Channel | Delete others' messages and archive/unarchive threads in scope (used by spec 006) |
| 7 | `view_channel` | Community / Category / Channel | See channel metadata, read history, receive live events, and access its threads |
| 8 | `send_messages` | Community / Category / Channel | Post messages and start threads in accessible channels (requires `view_channel`) |

### Default roles (created with every community)

| Role | `system_kind` | Default community-scoped permissions |
| --- | --- | --- |
| `Owner` | `'owner'` | Implicitly holds **all** permissions across the community and every category/channel (protected ownership; cannot be edited or deleted) |
| `Mod` | `'mod'` | `manage_channels`, `create_invite`, `approve_members`, `remove_members`, `moderate_messages`, `view_channel`, `send_messages` |
| `User` | `'user'` | `create_invite`, `view_channel`, `send_messages` |

- Every active community member holds at least the community's `User` role; `set_member_roles` rejects attempts to remove `User` from a member (use `remove_member` or `leave_community` instead).
- Custom role creation/editing/deletion is deferred past Phase 1.

### Additive scoped evaluation (public, private and read-only channels)

Each channel (and category in spec 006) has an `access_mode`:

- **`community`** *(default)*: inherits community-scoped permissions plus any explicit grants on its category and channel. Effective permissions on a channel for an account holding roles `R` are:
  `community_grants(R) | category_grants(R) | channel_grants(R)`.
- **`scoped`** *(private or restricted channels, e.g. `#mods` or read-only `#announcements`)*: does **not** inherit community-scoped channel permissions (`view_channel`, `send_messages`, `moderate_messages`, `manage_channels`). Effective channel permissions come solely from explicit category/channel `role_scopes` grants for `R`:
  `category_grants(R) | channel_grants(R)`.
- **`Owner` invariant:** The community's `owner_account_id` always evaluates to the full permission set on every scope, regardless of `access_mode` or `role_scopes`.

This supports public channels, Mod-only private channels, and read-only channels using purely additive grants with no explicit deny rules or per-user overrides.

### Escalation safety and protected ownership

- **Protected ownership:** `communities.owner_account_id` is `NOT NULL` and is the authoritative ownership link (mirrored by the `Owner` role in `member_roles`). `set_member_roles` cannot add or remove `Owner`. Only `transfer_ownership` (callable solely by the current owner targeting another active community member) changes ownership, atomically moving `owner_account_id`, assigning `Owner` to the target, and demoting the former owner to `Mod` + `User`.
- **Owner cannot abandon:** `leave_community` returns `forbidden` if the caller is `owner_account_id`; the owner must transfer ownership first.
- **No privilege escalation:** An actor executing `set_member_roles` must hold `manage_roles` and cannot grant or revoke any role whose permissions include bits the actor does not themselves effectively hold (in Phase 1, only `Owner` holds `manage_roles` and can promote/demote `Mod`).
- **Removal hierarchy:** An actor executing `remove_member` must hold `remove_members` and cannot remove `owner_account_id`, themselves (use `leave_community`), or any member who holds `remove_members` or `manage_roles` unless the actor is `owner_account_id` (so `Mod` can remove `User`, and only `Owner` can remove `Mod`).

## Schema and data boundary

The schema supports multiple communities per instance with zero migration pain; Phase 1 enforces at most one community at the application layer. Community tables never join or foreign-key into `messages` or `message_sequences` (decision 013).

All synced entity tables carry `version bigint NOT NULL DEFAULT nextval('entity_version_seq')` and `deleted_at timestamptz NULL`, updated under the row lock per `003 SYNC`.

- **`communities`** (migrated from `0001_messaging.sql`):
  - `id uuid PRIMARY KEY`, `slug text NOT NULL UNIQUE`, `name text NOT NULL CHECK (char_length(name) BETWEEN 1 AND 64)`
  - `owner_account_id uuid NOT NULL REFERENCES accounts(id)`
  - `approval_required boolean NOT NULL DEFAULT true`
  - `version bigint NOT NULL`, `deleted_at timestamptz NULL`
- **`roles`**:
  - `id uuid PRIMARY KEY`, `community_id uuid NOT NULL REFERENCES communities(id)`
  - `system_kind text NULL CHECK (system_kind IN ('owner', 'mod', 'user'))` (unique per `(community_id, system_kind) WHERE system_kind IS NOT NULL AND deleted_at IS NULL`)
  - `name text NOT NULL CHECK (char_length(name) BETWEEN 1 AND 64)`
  - `permissions bigint NOT NULL`
  - `version bigint NOT NULL`, `deleted_at timestamptz NULL`
- **`role_scopes`**:
  - `id uuid PRIMARY KEY`, `community_id uuid NOT NULL REFERENCES communities(id)`, `role_id uuid NOT NULL REFERENCES roles(id)`
  - `scope_type text NOT NULL CHECK (scope_type IN ('category', 'channel'))`, `scope_id uuid NOT NULL`
  - `permissions bigint NOT NULL`
  - `version bigint NOT NULL`, `deleted_at timestamptz NULL`
  - `UNIQUE (role_id, scope_type, scope_id)`
- **`community_members`** + **`member_roles`**:
  - `community_members (community_id uuid, account_id uuid, joined_at timestamptz NOT NULL DEFAULT now(), version bigint NOT NULL, deleted_at timestamptz NULL, PRIMARY KEY (community_id, account_id))`
  - `member_roles (community_id uuid, account_id uuid, role_id uuid REFERENCES roles(id), PRIMARY KEY (community_id, account_id, role_id))` with FK `(community_id, account_id) REFERENCES community_members(community_id, account_id)`
  - Mutating a member's roles locks the `community_members` row `FOR UPDATE`, updates `member_roles`, and allocates a new `community_members.version = nextval('entity_version_seq')`.
  - Replaces v1 `channel_members`: `#general` gets `access_mode = 'community'` on `channels` (later generalized to `conversations` in spec 006), and `channel_members` is dropped after migrating existing members into `community_members` + `User` (and `Owner` for `is_instance_owner`).
- **`invitations`**:
  - `id uuid PRIMARY KEY`, `community_id uuid NOT NULL REFERENCES communities(id)`, `created_by_account_id uuid NOT NULL REFERENCES accounts(id)`
  - `kind text NOT NULL CHECK (kind IN ('link', 'direct'))`
  - `target_account_id uuid NULL REFERENCES accounts(id)` (`NOT NULL` iff `kind = 'direct'`)
  - `token_hash bytea NULL UNIQUE CHECK (token_hash IS NULL OR octet_length(token_hash) = 32)` (`NOT NULL` iff `kind = 'link'`; 16 random OS CSPRNG bytes base64url, stored SHA-256 hashed)
  - `max_uses integer NULL CHECK (max_uses IS NULL OR max_uses > 0)` (always `1` for `direct`; optional limit or unlimited `NULL` for `link`)
  - `uses_count integer NOT NULL DEFAULT 0 CHECK (uses_count >= 0)`
  - `expires_at timestamptz NULL` (default 7 days; optional no-expiry for `link`)
  - `created_at timestamptz NOT NULL DEFAULT now()`, `revoked_at timestamptz NULL`
- **`join_requests`**:
  - `id uuid PRIMARY KEY`, `community_id uuid NOT NULL REFERENCES communities(id)`, `account_id uuid NOT NULL REFERENCES accounts(id)`, `invitation_id uuid NOT NULL REFERENCES invitations(id)`
  - `status text NOT NULL CHECK (status IN ('pending', 'approved', 'rejected'))`
  - `reviewed_by_account_id uuid NULL REFERENCES accounts(id)`
  - `created_at timestamptz NOT NULL DEFAULT now()`, `reviewed_at timestamptz NULL`
  - `version bigint NOT NULL`, `deleted_at timestamptz NULL`
  - Partial unique index: `UNIQUE (community_id, account_id) WHERE status = 'pending' AND deleted_at IS NULL`

## Bootstrap (`admin create-owner`)

Extend `roomchord admin create-owner <username> [--community <name>] [--password-stdin]` (`002 DESIGN`):

- In the same transaction that inserts the instance owner account (`is_instance_owner = true`), create:
  1. The initial community (`name` from `--community`, defaulting to `"Home"`, `slug = "local"`, `owner_account_id = account.id`, `approval_required = true`).
  2. Its three default roles (`Owner`, `Mod`, `User`).
  3. The owner's `community_members` row with both `Owner` and `User` roles.
  4. The default `#general` channel (`access_mode = 'community'`).
- The owner therefore lands directly in a working community on first login and can rename it or adjust settings via the UI.
- Upgrading a populated pre-005 database preserves existing `communities` (`slug = 'local'`) and `#general` UUIDs/messages, backfills default roles and `community_members`, sets `owner_account_id` to the existing `is_instance_owner`, and drops `channel_members`.

## Invitations, registration and approval flow

### Invitation creation and preview

- **Link invites (`kind = 'link'`):** Created by any member holding `create_invite`. Returns the raw token once (`https://<origin>/invite/<token>`). Optional `expires_in` (default 7 days) and `max_uses` (optional positive integer).
- **Direct invites (`kind = 'direct'`):** Created by any member holding `create_invite` targeting an exact normalized `username` on the same instance (no user directory, decision 005). Per-account rate limited (10/min) to prevent username enumeration; returns `not_found` if no matching account exists or `conflict` if already a member. Always `max_uses = 1`, default 7-day expiry.
- **Unauthenticated link preview:** `GET /api/v1/invites/{token}` (rate-limited per IP, 30/min) returns `{community_name, approval_required}` for a valid active link invite, or generic `404 invalid_invite` for unknown, expired, revoked, or exhausted tokens.
- **Revocation:** An invite creator can revoke their own invites; `Owner`/`Mod` (`approve_members`) can list and revoke any invite in the community.

### Unified registration (`002` integration)

`POST /api/v1/auth/register` accepts **either** `signup_code` (operator CLI single-use code, creates an account with 0 communities) **or** `invite_token` (link invitation token). Supplying neither or both returns `400 bad_request`.

1. **Cheap check first (`002` Argon2 DoS protection):** Validate `invite_token` hash exists, is unrevoked, unexpired, and `max_uses IS NULL OR uses_count < max_uses` **before** running Argon2id hashing.
2. **Atomic redemption & account creation:** Inside the registration transaction:
   - Atomically claim one invite use: `UPDATE invitations SET uses_count = uses_count + 1 WHERE token_hash = $1 AND kind = 'link' AND revoked_at IS NULL AND (expires_at IS NULL OR expires_at > now()) AND (max_uses IS NULL OR uses_count < max_uses) RETURNING id, community_id`. If no row updates, abort with `400 invalid_invite`.
   - Create the account and initial device session (`002` rules).
   - Check `communities.approval_required` (locking the community row `FOR SHARE` or `FOR NO KEY UPDATE`):
     - If `approval_required = true`: insert `join_requests` (`status = 'pending'`). The account is logged in immediately with 0 communities and sees a waiting screen until approved. After commit, publish `join_request_upserted` (with top-level `xid8`) so `Owner`/`Mod` see it live.
     - If `approval_required = false`: insert `community_members` + `User` role immediately. After commit, publish `membership_upserted` and `user_upserted`.

### Accepting invites as an existing user

- `POST /api/v1/invites/{token}/accept` (link) and `POST /api/v1/invites/incoming/{id}/accept` (direct; verifies `target_account_id == caller`):
  - If caller is already an active member of the community, return `200` (`{status: "member"}`) without consuming a use.
  - If caller already has a `pending` join request for the community, return `200` (`{status: "pending"}`) without consuming a use.
  - Otherwise atomically increment `uses_count` (failing with `400 invalid_invite` if expired/revoked/used up):
    - If `approval_required = true`: insert `pending` `join_requests`, commit, publish `join_request_upserted`, return `{status: "pending"}`.
    - If `approval_required = false`: run the `003` permission-changing transaction below to insert `community_members` + `User` role, recompute caller's `AccessState`, resnapshot caller's live connections, publish `membership_upserted` + `user_upserted`, and return `{status: "member"}`.
- `POST /api/v1/invites/incoming/{id}/decline`: marks the direct invite revoked (`revoked_at = now()`) for the target account.

### Approving and rejecting join requests

- Requires `approve_members` in `community_id`.
- **Approve (`POST /api/v1/communities/{id}/join-requests/{req_id}/approve`):**
  - Runs as a `003` permission-changing transaction (locking `communities` `FOR NO KEY UPDATE`, then `join_requests` `FOR UPDATE`, verifying `status = 'pending'`).
  - Updates `join_requests` (`status = 'approved'`, `reviewed_by_account_id`, `reviewed_at = now()`, new `version`), upserts `community_members` (`deleted_at = NULL`, new `version`), ensures `User` role in `member_roles`.
  - Commits, recomputes applicant's `AccessState`, clears stale, triggers server-driven `Snapshotting` on applicant's live connections, and publishes `join_request_upserted`, `membership_upserted`, and `user_upserted`.
- **Reject (`POST /api/v1/communities/{id}/join-requests/{req_id}/reject`):**
  - Locks `join_requests` `FOR UPDATE`, verifies `status = 'pending'`, sets `status = 'rejected'`, `reviewed_by_account_id`, `reviewed_at = now()`, bumps `version`, commits, and publishes `join_request_upserted` (delivered to `Owner`/`Mod` and to the applicant so their waiting screen updates). The applicant's account remains valid on the instance and may accept a future invite.

## Protocol v2 and AccessState extensions (`003 SYNC` compliance)

### AccessState extension

Extend `003`'s per-account `AccessState` in the in-process access registry from a plain community-ID set to:

- `community_permissions: HashMap<Uuid, Permissions>` — every community the account is an active member of, mapped to its effective community-scoped permission bitmask (`Owner` = all bits).
- `visible_conversation_ids: HashSet<Uuid>` — every channel the account has `view_channel` on (via `community_members`, `roles`, `role_scopes`, and `access_mode`), plus DMs/group DMs in spec 006.

Every outbound check at the writer boundary uses this `AccessState`:
- `community`, `role`, `role_scope`, `membership`: allowed iff `community_permissions.contains_key(&community_id)`.
- `join_request`: allowed iff `account_id == req.account_id` **or** `community_permissions.get(&req.community_id)` has `approve_members`.
- `conversation` / `message_created` / `history`: allowed iff `visible_conversation_ids.contains(&conversation_id)`.
- `read_state`: requires both conversation visibility and the owning account.

Demoting a `Mod` to `User` changes their `community_permissions` entry, increments `access_epoch`, stops delivery of other users' `join_request` events at write time, and triggers a server-driven resnapshot omitting other applicants’ requests. Their own eligible requests remain visible.

### Extended entity table (`003 SYNC`)

Add two entity types following all 5 rules of `003 SYNC` ("Extending the entity set"):

| Entity | Key | Holds | Audience |
| --- | --- | --- | --- |
| `role_scope` | `role_scope_id` | `community_id`, `role_id`, `scope_type`, `scope_id`, `permissions[]` | `community_id` |
| `join_request` | `join_request_id` | `community_id`, `account_id`, `username`, `display_name`, `status`, `created_at`, `reviewed_at?` | accounts with `approve_members` in `community_id`, plus `account_id` itself |

- `communities[].settings` (reserved as `{}` in `003 DESIGN`) carries `{approval_required: bool}`.
- `roles[]` carries `{id, community_id, system_kind?, name, permissions: string[], version}`.
- `snapshot_chunk` adds optional lists `role_scopes?: [...]` and `join_requests?: [...]` (for `Owner`/`Mod`: all `pending` requests in their communities; for any account: their own `pending` and `rejected` requests reviewed within 30 days of snapshot time).
- Each new snapshot item includes its row UUID as `id` and its own `version`. The event entity key is that same UUID as a string. Upserts carry the snapshot item as `data`; removals carry `data: {}`. The rejection window is a snapshot projection, independent of tombstone purge.
- New event kinds: `role_scope_upserted`, `role_scope_removed`, `join_request_upserted`, `join_request_removed`.

Example snapshot items (the same items are used in upsert `data`):

```json
{
  "role_scopes": [{
    "id": "019b5fd0-0000-7000-8000-000000000001",
    "community_id": "019b5fd0-0000-7000-8000-000000000002",
    "role_id": "019b5fd0-0000-7000-8000-000000000003",
    "scope_type": "channel",
    "scope_id": "019b5fd0-0000-7000-8000-000000000004",
    "permissions": ["send_messages", "view_channel"],
    "version": 42
  }],
  "join_requests": [{
    "id": "019b5fd0-0000-7000-8000-000000000005",
    "community_id": "019b5fd0-0000-7000-8000-000000000002",
    "account_id": "019b5fd0-0000-7000-8000-000000000006",
    "username": "ada",
    "display_name": "Ada",
    "status": "pending",
    "created_at": "2026-12-28T00:00:00Z",
    "version": 43
  }]
}
```

A key-only removal carries the row UUID and a new version.

```json
{
  "type": "event",
  "kind": "join_request_removed",
  "entity": {"type": "join_request", "key": "019b5fd0-0000-7000-8000-000000000005"},
  "version": 44,
  "data": {}
}
```

The server retains the request's community and applicant IDs alongside the removal for authorization at write time. The snapshot item excludes invitation and reviewer identifiers.

### API surface summary

#### HTTPS endpoints (`/api/v1`)

All authenticated state-changing endpoints enforce `002`'s `X-Roomchord-Client` CSRF and single-credential rules and return `003`'s `{code, message, retryable, retry_after_ms?}` error JSON.

| Endpoint | Auth / Permission | Behavior |
| --- | --- | --- |
| `GET /api/v1/invites/{token}` | none (IP rate-limited) | Preview `{community_name, approval_required}` or `404 invalid_invite` |
| `POST /api/v1/auth/register` | `signup_code` OR `invite_token` | Register account (+ create pending join request or join immediately) |
| `POST /api/v1/invites/{token}/accept` | session | Accept link invite as existing account |
| `GET /api/v1/invites/incoming` | session | List caller's active direct invites |
| `POST /api/v1/invites/incoming/{id}/accept` | session | Accept direct invite |
| `POST /api/v1/invites/incoming/{id}/decline` | session | Decline direct invite |
| `POST /api/v1/communities/{id}/invites` | `create_invite` | Create link or direct invite |
| `GET /api/v1/communities/{id}/invites` | member | `Owner`/`Mod`: all active community invites; `User`: own invites |
| `DELETE /api/v1/communities/{id}/invites/{invite_id}` | creator or `approve_members` | Revoke invite |
| `GET /api/v1/communities/{id}/join-requests` | `approve_members` | List pending join requests |
| `POST /api/v1/communities/{id}/join-requests/{req_id}/approve` | `approve_members` | Approve join request (`003` permission-changing tx) |
| `POST /api/v1/communities/{id}/join-requests/{req_id}/reject` | `approve_members` | Reject join request |

#### Protocol v2 mutating requests (deduplicated via `003` `request_dedup`)

| `type` | Payload | Response | Permission & lock |
| --- | --- | --- | --- |
| `update_community` | `community_id`, `name?`, `settings?: {approval_required?}` | `community_updated {community}` | `manage_community`; locks `communities` row |
| `set_member_roles` | `community_id`, `account_id`, `role_ids[]` | `member_roles_updated {membership}` | `manage_roles` + escalation rules; `003` permission-changing tx |
| `remove_member` | `community_id`, `account_id` | `member_removed {community_id, account_id}` | `remove_members` + hierarchy rules; `003` permission-changing tx |
| `leave_community` | `community_id` | `community_left {community_id}` | member & not `owner_account_id`; `003` permission-changing tx |
| `transfer_ownership` | `community_id`, `target_account_id` | `ownership_transferred {community_id, owner_account_id}` | `owner_account_id` only; `003` permission-changing tx for both accounts |

### Permission-changing transaction lock order (`003 SYNC`)

Every access-changing operation (`accept` with `approval_required = false`, `approve`, `set_member_roles`, `remove_member`, `leave_community`, `transfer_ownership`, and `role_scopes` updates in spec 006) follows `003 SYNC` verbatim:

1. Acquire scope lock: `SELECT id FROM communities WHERE id = $1 FOR NO KEY UPDATE`.
2. Acquire table row locks (`community_members` in ascending `account_id` order, `join_requests`, `roles`/`role_scopes` as needed) `FOR UPDATE` and compute the affected `account_id` set.
3. Under the access-registry mutex, get or create entries for all affected accounts; release mutex.
4. Acquire entry write locks in ascending `account_id` order (if any entry is stale, roll back, release locks, wait for reconciliation, retry from step 1 up to 3 times).
5. Mark affected entries `stale` with `stale_generation` and scope key `community_id` **before `COMMIT`**.
6. `COMMIT`, recompute `AccessState` (`community_permissions` + `visible_conversation_ids`) for initialized entries, bump `access_epoch` on change, clear `stale`, release locks, trigger server-driven `Snapshotting` for changed accounts, then publish post-commit events with top-level `xid8`.

## Open for later phases

Custom role creation/editing/deletion, multiple communities per instance (remove single-community check), bans/timeouts, audit log UI, bulk role management.
