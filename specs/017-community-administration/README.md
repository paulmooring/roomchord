---
status: implemented
created: 2027-01-01
priority: high
tags:
- phase-1
- client
depends_on:
- '014'
- '016'
parent: '001'
---

# Community administration and access

[Desktop plan](../011-desktop-alpha-experience/) · [Graphite handoff](../../docs/design/graphite/Graphite-review.md) · [Decision log](../../docs/decisions.md)

Move the existing management controls behind the community menu and scoped actions. A regular member can invite where allowed, a moderator can review membership, and an owner can delegate within policy.

## Work slices

1. Build community overview, members, invitations, review queue and channel settings using ViewState.settings, invite, review, leave, roster, queue, can_manage_channels and target-specific flags. Use CoreBridge.action for settings, mod, remove, transfer and leave. Describe the exact target and consequences, including demotion of the previous owner. Show results from authoritative state. Keep the prototype role switch out of production.
2. Implement link creation, expiration, use cap, one-time display, manual copy fallback and revocation. Support direct invitations by exact username and incoming accept or decline. Reuse the existing community and invite routes in the handoff. Only expose received URLs during the current authorized view. Cancel or discard stale results on generation changes and clear private lists on permission errors.
3. Review pending requests per row, disable repeat submissions, reconcile concurrent decisions and announce outcomes. Disabling approval still requires invitations. Keep unauthorized queue data out of the DOM.
4. Reuse create, update and delete category/channel commands for name, position, access_mode, category assignment and channel archive. Explain that deleting a category uncategorizes its channels and deleting a channel removes its threads. Use set_role_scope for User and Mod only. Present view_channel, send_messages, moderate_messages and manage_channels as additional grants. Distinguish inherited grants from local ones where available. Defer custom roles and denies.

## Acceptance

- [x] Use separate Owner, Mod and User sessions. Verify row-level controls, rejected escalation, self/peer protection and atomic ownership transfer. Revoke an editor’s authority while it is open.
- [x] Exercise link limits, never-expire, clipboard denial, revoke, duplicate direct invites and conflicting reviews. Reload to confirm persistence and private data isolation.
- [x] Move a channel across scopes and confirm immediate removal of inaccessible channel history and child threads. Cover read-only, private, archive and both delete confirmations.
- [x] Verify settings remain operable at 800 × 600 with keyboard and large text. Run community and conversation browser regressions against a disposable database.

Record validation in this spec’s VALIDATION.md with the commit, environment, reproduction steps, observed outcomes and remaining blockers. Follow the [shared implementation checks](../011-desktop-alpha-experience/#implementation-checks).
