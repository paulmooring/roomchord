---
status: implemented
created: 2027-01-01
priority: high
tags:
- phase-1
- client
depends_on:
- '014'
parent: '001'
---

# Account settings and device security

[Desktop plan](../011-desktop-alpha-experience/) · [Graphite handoff](../../docs/design/graphite/Graphite-review.md) · [Decision log](../../docs/decisions.md)

A member can identify the active instance, recover a password using an operator code and revoke another device from the desktop app.

## Work slices

1. Place account identity, normalized origin, memory-only indicator, reconnect, sign out and change instance behind the account control. Reuse the session lifecycle from 014. Confirm draft loss for account transitions. Show a neutral fallback for missing labels or dates.
2. Add narrowly typed Rust controller commands and matching native adapter helpers for GET /api/v1/auth/sessions and DELETE /api/v1/auth/sessions/{id}. Match browser behavior with same-origin cookie auth. Parse only permitted session fields. Display each device label, available activity dates and the current session using current_session_id. Never forward raw auth responses or bearer tokens to the UI. Keep the generic native API allowlist restricted.
3. Confirm the selected device by label. Refresh on success, reconcile an already-revoked device and distinguish temporary failure from session loss. Route current-device removal through logout. Verify live revocation of the remote connection, including the periodic revalidation path.
4. Add signed-out reset with username, operator code and new_password via POST /api/v1/auth/reset. Keep the code and password in transient form state, clear on exit and return to login on success. Invalidate old client state and explain that every session must sign in again. Handle invalid, expired and throttled attempts without account enumeration.

## Acceptance

- [x] Use a browser and two desktop sessions. Revoke each class of remote device and verify that another account’s sessions are never exposed or mutable.
- [x] Verify reset with valid, expired and reused codes, simultaneous login and stale cached credentials. The old password and sessions cease working.
- [x] Simulate interrupted logout, keyring failures and lost authorization during list refresh. No secrets appear in IPC responses, rendered diagnostics, logs or config.
- [x] Test native command validation, redaction and cross-instance isolation with fake stores before running disposable HTTPS end-to-end checks.

Record validation in this spec’s VALIDATION.md with the commit, environment, reproduction steps, observed outcomes and remaining blockers. Follow the [shared implementation checks](../011-desktop-alpha-experience/#implementation-checks).
