# 002 Design: Accounts, Sessions and Connect Tickets

Parent: [README](./README.md) · Decision 026

## Accounts

- **Username**: unique per instance and case-insensitive. Store the original and a lowercase form, with a unique index on the lowercase form. 3–32 characters from `a-z 0-9 _ . -`. The display name is separate and editable.
- **Password**: 10–256 characters, no composition rules (NIST SP 800-63B). Reject passwords equal to the username. Checking against breached-password lists is out of scope, because instances must not need outside services.
- **Hash**: Argon2id with the `argon2` crate's defaults or stronger (at least m=19 MiB, t=2, p=1), stored as a PHC string. When the configured parameters are stronger than a stored hash, rehash at the next successful login.
- Hash on a blocking thread pool (`spawn_blocking`) so the async runtime isn't stalled.

## Sessions

| Item | Form | Stored | Lifetime |
| --- | --- | --- | --- |
| Session token | 32 random bytes from the OS CSPRNG, base64url | SHA-256 hash | 30 days idle, 1 year absolute |
| Connect ticket | 32 random bytes | SHA-256 hash, in memory | 60 s, single use |
| Signup code | 16 random bytes | SHA-256 hash | Set by the issuer (default 7 days), single use |
| Reset code | 16 random bytes | SHA-256 hash | 24 h, single use |

- A session row holds: id (UUIDv7), account id, token hash, a device label the client supplies, created_at, last_used_at, expires_at, revoked_at.
- `last_used_at` is updated at most once an hour per session, to limit writes. The idle expiry is extended from it.
- Connect tickets live in an in-memory map, because Phase 1 is a single process (decision 012). If the server restarts, clients simply request a new ticket. A ticket is bound to its session. Redeeming one checks that the session is still valid and removes the ticket in the same step.
- Single use for signup and reset codes is enforced in PostgreSQL with `UPDATE … WHERE used_at IS NULL RETURNING`, so two requests can't both use the same code.

## HTTPS endpoints (prefix `/api/v1/auth`)

| Endpoint | Auth | Notes |
| --- | --- | --- |
| `POST /register` | signup code | Takes username, password, signup code and device label. Creates the account and the first session. |
| `POST /login` | none | Takes username, password and device label. Returns a session. |
| `POST /logout` | session | Revokes the current session. |
| `GET /sessions` | session | Lists sessions, marking the current one. |
| `DELETE /sessions/{id}` | session | Revokes one of the user's own sessions. |
| `POST /password` | session | Takes the current and new password. Revokes all other sessions. |
| `POST /reset` | reset code | Takes username, code and new password. |
| `POST /connect-ticket` | session | Returns `{ticket, expires_in}`. |

- **Token delivery**: native clients send `Authorization: Bearer <token>` and receive the token in the response body. Browsers (requests with `X-Roomchord-Client: web`) get the token only as a `rc_session` cookie (`HttpOnly; Secure; SameSite=Strict; Path=/api`) and never in the body.
- **CSRF**: every state-changing endpoint requires the `X-Roomchord-Client` header (`web` or `native`). Browsers can't send a custom header cross-site without a CORS preflight, and the server allows no cross-origin requests. Together with `SameSite=Strict`, this covers CSRF.
- The web app is served by the instance itself, so the cookie is first-party. Third-party web clients would use bearer tokens.

## Throttling (in memory, single process)

- **Per username**: after 5 failed logins in 15 minutes, add a delay that doubles from 1 s up to 60 s. Return the same error and status as a wrong password, so the delay doesn't reveal whether the account exists.
- **Per IP**: 30 login, register or reset attempts per minute, then `429` with `Retry-After`. Take the client IP from the socket, or from a proxy header only when the operator configures a trusted proxy.
- Run a dummy Argon2id verification for unknown usernames so the timing matches a real account.

## Realtime handshake (with 003)

The client calls `POST /connect-ticket`, then opens WSS or WebTransport and sends `hello {versions, ticket}`. The server redeems the ticket and attaches the session id to the connection. Each live connection registers with a per-session revocation signal (an in-process broadcast). Revoking or expiring a session triggers it, and the server sends `error {code: "session_revoked"}` and closes. The session is also checked on every HTTPS request. The connection checks expiry each time `last_used_at` is refreshed (hourly), so a long-lived connection doesn't outlive its session.

## Operator CLI

- `roomchord admin create-owner <username>`: prompts for a password on a TTY, or reads it from stdin with `--password-stdin`. Fails if an owner already exists.
- `roomchord admin signup-code [--expires 7d]`: prints a code once.
- `roomchord admin reset-password <username>`: prints a reset code once and revokes all of that account's sessions.
- Remove the old device-token provisioning command. No compatibility is needed, because nothing has been released.

## Logging and storage

- Never log request bodies on auth endpoints. Redact `Authorization`, `Cookie` and `Set-Cookie`. Secrets are wrapped in a type whose `Debug`/`Display` output is redacted.
- Linux client: store the token with the `keyring` crate (Secret Service), keyed by instance origin and account. If no Secret Service is available, show an error. Plaintext fallback is out of scope.
- Browser: the core never handles the token. HTTPS requests use `credentials: "same-origin"`.

## Open for later phases

Passkeys (WebAuthn), email verification and recovery, two-factor authentication, admin UI for sessions, breached-password checks.
