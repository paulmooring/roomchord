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
- **Sessions**: each device login creates a session with an opaque 256-bit random token. Only its SHA-256 hash is stored. Sessions expire after 30 days unused and after 1 year at most.
- **Auth over HTTPS**: registration, login, logout and session management are HTTPS endpoints (decision 019). Realtime connections authenticate with a short-lived, single-use **connect ticket** obtained over HTTPS. The long-lived token is never sent on the realtime channel.
- **Client storage**: the Linux desktop app keeps the token in the OS keyring (Secret Service) and sends it as a bearer token. The browser gets it as an `HttpOnly; Secure; SameSite=Strict` cookie, so JavaScript and WASM never see it. A request may carry only the credential matching its client type.
- **Registration grant**: registering requires a single-use signup code. In this spec the operator CLI issues signup codes; spec 005 adds in-app invitations and makes a community invitation work as a signup code too.
- **Bootstrap and recovery**: an operator CLI command creates the owner account. Another issues a one-time password-reset code (24 hours). Redeeming it atomically sets the new password and revokes every session.
- **Revocation**: revocations are signalled with PostgreSQL `LISTEN/NOTIFY` so they reach the server from any process, including the CLI, backed by a 30-second re-validation sweep. Live connections of a revoked session close within 2 seconds; absolute expiry closes them on a timer.
- **Resource limits**: Argon2 work is capped by a semaphore with a bounded wait queue; throttle state is bounded and expires.

Out of scope: passkeys, SSO, email, two-factor authentication, home-instance profile sync, media grants.

## Plan

- [ ] Add decision 026 to docs/decisions.md (done in this spec PR)
- [ ] Schema: accounts (username, password hash, credential epoch, `is_instance_owner`), sessions, signup codes, reset codes; migrations
- [ ] HTTPS endpoints: register, login, logout, list sessions, revoke session, change password, reset, connect ticket
- [ ] Realtime `hello` accepts a connect ticket (with 003); remove the operator-issued device tokens
- [ ] Live-connection registry, `session_revoked` listener, re-validation sweep, expiry timers
- [ ] Operator CLI: create owner, issue signup code, reset password
- [ ] Hashing semaphore, throttling, log redaction
- [ ] Client core: Linux keyring adapter; browser cookie flow

## Test

- [ ] Registering without a valid, unused signup code is rejected, and a code can't be used twice, even by two requests at once
- [ ] Wrong password and unknown username return the same error and take about the same time, including once throttled
- [ ] An expired, revoked or reused connect ticket is rejected; a ticket can only be used once; at most 4 outstanding tickets exist per session (a fifth evicts the oldest)
- [ ] A session revoked over HTTPS **or by the CLI process** closes its live connections on both transports within 2 seconds
- [ ] A revocation committed while a connection is between ticket redemption and `welcome` still closes it
- [ ] With the listener disconnected, the sweep closes a revoked session's connection within 30 seconds
- [ ] An idle connection is closed when its session reaches absolute expiry
- [ ] Changing the password revokes every other session; redeeming a reset code revokes all sessions, including ones created after the code was issued; a login racing a reset or change cannot create a session with the old password, tested for **both commit orders** with coordinated database transactions (not just simultaneous HTTP requests), and the same for opportunistic rehash
- [ ] With hashing saturated, extra requests wait at most 5 seconds and then get `503 server_busy`; throttle maps never exceed their cap and do not evict actively-delaying entries; IPv4-mapped IPv6 addresses (`::ffff:a.b.c.d`) are bucketed per IPv4 address rather than sharing `::/64`
- [ ] Only hashes are stored for passwords, tokens, tickets and codes, and log output in tests never contains them
- [ ] Browser: the session cookie is `__Host-rc_session` with `Path=/`, `HttpOnly`, `Secure` and `SameSite=Strict`; every `/api` request (including `GET`) without `X-Roomchord-Client` is rejected; a request carrying both cookie and bearer token, or carrying duplicate session cookies, gets `ambiguous_credentials`
