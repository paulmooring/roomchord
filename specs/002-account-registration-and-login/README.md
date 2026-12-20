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

Today the operator creates accounts and device tokens with a CLI. Phase 1 needs self-service registration gated by an invitation (decision 004), password login, and per-device sessions that users can list and revoke. Decision 026 records the accepted design. Details are in [DESIGN.md](./DESIGN.md).

## Decisions (accepted, decision 026)

- **Credentials**: an instance-local username and password, hashed with Argon2id. Passkeys are deferred to a later phase. No email or SMTP is required.
- **Sessions**: each device login creates a session with an opaque 256-bit random token. Only its SHA-256 hash is stored, which keeps the current model. Sessions expire after 30 days unused and after 1 year at most.
- **Auth over HTTPS**: registration, login, logout and session management are HTTPS endpoints (decision 019). Realtime connections authenticate with a short-lived, single-use **connect ticket** obtained over HTTPS. The long-lived token is never sent on the realtime channel.
- **Client storage**: the Linux desktop app keeps the token in the OS keyring (Secret Service) and sends it as a bearer token. The browser gets it as an `HttpOnly; Secure; SameSite=Strict` cookie, so JavaScript and WASM never see it.
- **Registration grant**: registering requires a single-use signup code. In this spec the owner (CLI or API) issues signup codes. Spec 005 makes a community invitation work as a signup code too.
- **Bootstrap and recovery**: an operator CLI command creates the owner account. Another CLI command issues a one-time password-reset code that lasts 24 hours and revokes all of that account's sessions.
- **Revocation**: revoking a session, or changing the password (which revokes every other session), closes that session's live connections within about 1 second.

Out of scope: passkeys, SSO, email, two-factor authentication, home-instance profile sync, media grants.

## Plan

- [ ] Add decision 026 to docs/decisions.md (done in this spec PR)
- [ ] Schema: accounts (username, password hash), sessions, signup codes, reset codes; migrations
- [ ] HTTPS endpoints: register, login, logout, list sessions, revoke session, change password, connect ticket
- [ ] Realtime `hello` accepts a connect ticket (with 003); remove the operator-issued device tokens
- [ ] Operator CLI: create owner, issue signup code, reset password
- [ ] Rate limiting and log redaction
- [ ] Client core: Linux keyring adapter; browser cookie flow

## Test

- [ ] Registering without a valid, unused signup code is rejected, and a code can't be used twice, even by two requests at once
- [ ] Wrong password and unknown username return the same error and take about the same time
- [ ] An expired, revoked or reused connect ticket is rejected; a ticket can only be used once
- [ ] A revoked or expired session is rejected on HTTPS and over both transports, and its live connections close within 2 seconds
- [ ] Changing the password revokes every other session; a reset code revokes all sessions
- [ ] Login throttling kicks in after the limits in DESIGN.md
- [ ] Only hashes are stored for passwords, tokens, tickets and codes, and log output in tests never contains them
- [ ] Browser: the session cookie is `HttpOnly`, `Secure` and `SameSite=Strict`, and state-changing endpoints reject requests that lack the custom CSRF header
