---
status: planned
created: 2026-12-19
priority: high
tags:
- phase-1
- auth
parent: '001'
---

# Account Registration and Login

> **Status**: planned · **Priority**: high · **Created**: 2026-12-19 · Parent: [001](../001-phase-1-first-usable-release/)

## Overview

Today accounts and device tokens are provisioned by the operator via CLI. Phase 1 needs self-service registration gated by invitation (decision 004), login, and per-device sessions that users can list and revoke. The roadmap lists authentication as an open decision.

## Design (decisions to make)

- **Credential mechanism**: password (Argon2id), passkeys/WebAuthn, or email magic links. Passkeys fit the project's preference for modern tech, but WebKitGTK/Tauri support must be checked; password is the simplest baseline. Email requires per-instance SMTP configuration.
- **Device sessions**: keep the existing hashed, expiring device-token model; add renewal, listing and revocation. Credentials never leave the instance.
- **Bootstrap**: instance owner created by operator CLI; everyone else via invitation.
- **Recovery**: operator-assisted reset is acceptable for Phase 1 if email is not configured.
- **Client storage**: OS keyring on Linux desktop; browser storage strategy to decide.

Out of scope: SSO, home-instance profile sync, media grants.

## Plan

- [ ] Decide credential mechanism and record it in docs/decisions.md
- [ ] Registration via invitation, login, logout
- [ ] Device session list and revocation
- [ ] Owner bootstrap command
- [ ] Client secure storage (browser + Linux)

## Test

- [ ] Registration without a valid invitation is rejected
- [ ] Revoked or expired sessions are rejected on every transport, including live connections
- [ ] Credentials and tokens are stored only hashed; no secrets in logs
- [ ] Login attempts are rate limited
