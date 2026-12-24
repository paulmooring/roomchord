---
status: planned
created: 2026-12-19
priority: high
tags:
- phase-1
- community
depends_on:
- '002'
parent: '001'
---

# Community Roles and Invitations

> **Status**: planned · **Priority**: high · **Created**: 2026-12-19 · Parent: [001](../001-phase-1-first-usable-release/)

## Overview

Phase 1 supports one community per instance with the default roles from decision 003 (Owner, Mod (admin + moderator), User) and invitation-based membership from decision 004. The data model should not assume a single community, so more can be added later without migration pain.

## Design (decisions to make)

- Phase 1 permission set (manage channels, invite, approve, moderate messages, manage roles) and scope inheritance community → category → channel.
- Escalation safety: nobody grants permissions they lack; ownership is protected.
- Invitations: direct and link; expiry, use limits and revocation; approval on by default, toggleable.
- Custom roles: include in Phase 1 or defer (decision 003 allows them; recommend defer).
- Community data stays inside the community boundary (decision 012): no cross-domain joins into message tables.

## Plan

- [ ] Record permission set and grant rules in docs/decisions.md
- [ ] Community, membership, role and invitation schema and migrations
- [ ] Invite, approve, join, leave, remove member
- [ ] Server-side authorization checks used by 006

## Test

- [ ] Authorization matrix tests per role and action
- [ ] Escalation attempts are rejected
- [ ] Expired, revoked and used-up invitations are rejected
