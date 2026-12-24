---
status: planned
created: 2026-12-19
priority: high
tags:
- phase-1
- community
depends_on:
- '002'
- '003'
parent: '001'
---

# Community Roles and Invitations

> **Status**: planned · **Priority**: high · **Created**: 2026-12-19 · Parent: [001](../001-phase-1-first-usable-release/)

## Overview

Phase 1 supports one community per instance with the default roles from decision 003 (`Owner`, `Mod`, `User`) and invitation-based membership from decision 004. The schema supports multiple communities without migration pain; Phase 1 limits creation to one community at the application layer. Decision 029 records the accepted design; permissions, schema, invitation/approval flows, and `003` access-registry integration are in [DESIGN.md](./DESIGN.md).

## Decisions (accepted, decision 029)

- **Roles & permissions:** Defer custom roles in Phase 1; store the 3 default roles (`Owner`, `Mod`, `User`) in `roles` with a 9-permission `bigint` bitmask (serialized as sorted snake_case strings). Support additive `community → category → channel` grants via `role_scopes` plus channel `access_mode` (`community` vs `scoped`) so spec 006 can build private and read-only channels with no explicit deny rules.
- **Escalation safety & protected ownership:** `communities.owner_account_id` is `NOT NULL` and protected; `Owner` implicitly holds all permissions, cannot be edited/left vacant, and changes only via atomic `transfer_ownership` (demoting the previous owner to `Mod`). Nobody can grant/revoke permissions they lack; `Mod` cannot remove `Owner` or another `Mod`.
- **Bootstrap:** `admin create-owner <username> [--community <name>]` atomically creates the owner account, initial community (`approval_required = true`), default roles, owner membership, and `#general`.
- **Invitations & registration:** Support revocable link invites (16-byte token stored SHA-256 hashed, optional expiry/use limits) and 1-use direct invites by exact username. `POST /api/v1/auth/register` accepts either a `002` `signup_code` or an `invite_token` (validated before Argon2 work). When `approval_required = true`, registration creates the active account immediately, increments invite `uses_count`, and creates a `pending` join request (account waits on a pending screen until approved).
- **Live sync & `003` barrier:** Extend `003`'s `AccessState` with `community_permissions: HashMap<Uuid, Permissions>`. Add `join_request` and `role_scope` to the protocol v2 entity set so `Owner`/`Mod` receive live join-request updates and demoted/removed accounts immediately lose access at the write barrier.

## Plan

Implementation slice order:

1. **Schema, bootstrap & RBAC evaluator:** Migration for `communities` (`name`, `owner_account_id`, `approval_required`), `roles`, `role_scopes`, `community_members`, `member_roles`, `invitations`, `join_requests`, and `channels.access_mode`; backfill from `channel_members` and drop `channel_members`; update `admin create-owner [--community]`; pure Rust permission evaluator & escalation checks.
2. **`003` AccessState & protocol v2 entity extensions:** Extend `AccessState` to `community_permissions` + `visible_conversation_ids`; add `role_scope` and `join_request` to snapshot chunks, event kinds, and write-time authorization checks; populate `communities[].settings`.
3. **Member & role mutations:** Protocol v2 requests (`update_community`, `set_member_roles`, `remove_member`, `leave_community`, `transfer_ownership`) wired through `request_dedup` and `003`'s permission-changing transaction lock order.
4. **Invitations & approval flow:** HTTPS endpoints for invite preview, link/direct invite CRUD, unified `POST /api/v1/auth/register` (`signup_code` or `invite_token`), existing-user invite accept/decline, and join-request approve/reject (with `003` permission-changing tx on approve/immediate join).
5. **Minimal SolidJS UI:** Invite link registration/accept flow, waiting-for-approval state, community settings (`approval_required`), invite management, pending approval queue, and member role/removal controls.

## Test

- [ ] Authorization matrix tests covering `Owner`, `Mod`, `User`, and non-member across every community, role, invite, approval, and channel-scope action (both `community` and `scoped` channels)
- [ ] Escalation attempts are rejected (`Mod` cannot grant `Mod`/`Owner`, remove another `Mod`/`Owner`, or toggle `approval_required`; `User` cannot revoke others' invites; `Owner` cannot leave without transferring ownership)
- [ ] `transfer_ownership` atomically moves ownership, demotes previous owner to `Mod`, and resnapshots both accounts
- [ ] Expired, revoked, and used-up invitations are rejected; concurrent last-use redemption allows exactly one winner; invalid/expired/revoked preview returns identical `404 invalid_invite`; invalid invite on `/register` is rejected before Argon2 hashing
- [ ] New-user registration via invite with `approval_required = true` creates an active account with 0 communities and a `pending` request, pushes live `join_request_upserted` only to `Owner`/`Mod` (not `User`), and grants access via resnapshot upon approval; rejection updates the applicant without deleting the account
- [ ] Removing a member or demoting a `Mod` immediately blocks private channel events, `join_request` events, and history/dedup replays at write time via `003`'s access registry and triggers resnapshot
- [ ] `admin create-owner --community` bootstraps a ready community, and upgrading a populated pre-005 database preserves `#general` messages and UUIDs
