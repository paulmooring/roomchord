---
status: implemented
created: 2027-01-01
priority: high
tags:
- phase-1
- client
depends_on:
- '013'
parent: '001'
---

# Onboarding and session recovery

[Desktop plan](../011-desktop-alpha-experience/) · [Graphite handoff](../../docs/design/graphite/Graphite-review.md) · [Decision log](../../docs/decisions.md)

Take an invited tester from a fresh install through authentication and approval to a usable conversation. Returning testers resume a valid session or receive an actionable recovery path.

## Work slices

1. Split the native bootstrap, address form and auth views around getBootstrapState, setInstance, clearInstance, login, register and logout. Keep browser same-origin cookie bootstrap and invite route behavior. Show the target origin before credentials. Accept a standalone HTTPS origin or a complete invitation URL. Parse locally, explicitly confirm a derived destination, then check health. Raw tokens require a configured instance. Reject mismatched origins, userinfo and malformed paths. Retain loopback exceptions only under existing development rules.
2. Support credentials, invitation registration, signup codes and existing-account invitation acceptance. Preserve invite intent through sign-in and consume once. Clear sensitive input on completion, destination change and dismissal. Never log URLs containing secrets. Use typed errors for credentials, code validity, TLS, rate limit and retryable reachability. Preserve fatal TLS behavior.
3. Show lobby, pending approval, rejected and admitted states from ViewState. Route into an accessible channel after synchronization. A status refresh must never redeem the invitation twice. Keep received invitation actions accessible through the transition to 017.
4. Handle restore, keyring denial or write failure, revoked sessions, account switching and explicit logout. Explain memory-only credentials before and after authentication. Discard obsolete async results after session transitions. Distinguish local cleanup from server revocation when offline. Coordinate session termination with 018.

## Acceptance

- [x] Exercise fresh and returning users with approval enabled and disabled, expired invites, repeated submit, signup-code lobby and rejection followed by another invitation.
- [x] Validate no secrets cross origins, appear in logs, remain in plaintext config or return through native IPC. Changing instance while requests are outstanding cannot resurrect another session.
- [x] Test saved token, revoked token, offline startup, certificate failure and retry after network recovery. Confirm loss of keyring access is visible and ephemeral login ends on quit.
- [x] Run web/tests/slice5-browser.mjs with disposable accounts and repeat the native onboarding journey against HTTPS.

Record validation in this spec’s VALIDATION.md with the commit, environment, reproduction steps, observed outcomes and remaining blockers. Follow the [shared implementation checks](../011-desktop-alpha-experience/#implementation-checks).
