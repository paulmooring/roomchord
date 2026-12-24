# 002 Design: Accounts, Sessions and Connect Tickets

Parent: [README](./README.md) · Decision 026

## Accounts

- **Username**: unique per instance and case-insensitive. Store the original and a lowercase form, with a unique index on the lowercase form. 3–32 characters from `a-z 0-9 _ . -`. The display name is separate and editable.
- **Password**: 10–256 characters, no composition rules (NIST SP 800-63B). Reject passwords equal to the username. Checking against breached-password lists is out of scope, because instances must not need outside services.
- **Hash**: Argon2id with the `argon2` crate's defaults or stronger (at least m=19 MiB, t=2, p=1), stored as a PHC string. When the configured parameters are stronger than a stored hash, rehash at the next successful login.
- **Credential epoch**: `accounts.credential_epoch bigint`, incremented whenever the password changes (change or reset). It serializes logins against password changes (see Password changes).
- **Instance owner**: `accounts.is_instance_owner boolean NOT NULL DEFAULT false`, with a partial unique index `WHERE is_instance_owner` so at most one instance owner exists. Spec 005 maps the instance owner to the community `Owner` role.

## Sessions and secrets

| Item | Form | Stored | Lifetime |
| --- | --- | --- | --- |
| Session token | 32 random bytes from the OS CSPRNG, base64url | SHA-256 hash | 30 days idle, 1 year absolute |
| Connect ticket | 32 random bytes | SHA-256 hash, in memory | 60 s, single use |
| Signup code | 16 random bytes | SHA-256 hash | Set by the issuer (default 7 days), single use |
| Reset code | 16 random bytes | SHA-256 hash | 24 h, single use |

- A session row holds: id (UUIDv7), account id, token hash, a device label the client supplies, created_at, last_used_at, expires_at (absolute), revoked_at.
- **Session validity** (used by HTTPS checks, handshake validation, and the re-validation sweep): `revoked_at IS NULL AND expires_at > now() AND last_used_at > now() - interval '30 days'`.
- `last_used_at` is updated at most once an hour per session, to limit writes. HTTPS requests update it when older than 1 hour, and the 30-second re-validation sweep updates it for open realtime connections whose `last_used_at` is older than 1 hour, so a session with a live connection does not idle out.
- Connect tickets live in an in-memory map, because Phase 1 is a single server process (decision 012). If the server restarts, clients request a new ticket. A ticket is bound to its session. At most 4 outstanding connect tickets are allowed per session (issuing a fifth evicts the oldest for that session); a sweeper removes expired tickets every minute.
- Single use for signup and reset codes is enforced in PostgreSQL with `UPDATE … SET used_at = now() WHERE code_hash = $1 AND used_at IS NULL AND expires_at > now() RETURNING …`.

## HTTPS endpoints (prefix `/api/v1/auth`)

| Endpoint | Auth | Notes |
| --- | --- | --- |
| `POST /register` | signup code | Takes username, password, signup code and device label. Creates the account and the first session. |
| `POST /login` | none | Takes username, password and device label. Returns a session. |
| `POST /logout` | session | Revokes the current session. |
| `GET /sessions` | session | Lists sessions, marking the current one. |
| `DELETE /sessions/{id}` | session | Revokes one of the user's own sessions. |
| `POST /password` | session | Takes the current and new password. Revokes all other sessions. |
| `POST /reset` | reset code | Takes username, code and new password. Returns no session; the user logs in afterwards. |
| `POST /connect-ticket` | session | Returns `{ticket, expires_in}`. |

- **Token delivery**: native clients send `Authorization: Bearer <token>` and receive the token in the response body. Browsers (`X-Roomchord-Client: web`) get it only as a `__Host-rc_session` cookie (`Path=/; Secure; HttpOnly; SameSite=Strict`), never in the body.
- **One credential per request**: `X-Roomchord-Client: web` requests must use the cookie and must not carry `Authorization`; `native` requests must use the bearer token and must not carry `__Host-rc_session`. A request with both, with the wrong one for its client type, or carrying more than one `__Host-rc_session` cookie gets `400 ambiguous_credentials` and is not authenticated.
- **CSRF**: every `/api` request (including `GET` and `POST /connect-ticket`) requires `X-Roomchord-Client` (`web` or `native`). Browsers can't send a custom header cross-site without a CORS preflight, and the server allows no cross-origin requests. Together with `SameSite=Strict`, this covers CSRF. Tests keep this policy pinned.
- The web app is served by the instance itself, so the cookie is first-party. Third-party web clients are unsupported in Phase 1 (no cross-origin requests); third-party native clients use bearer tokens.

## Password changes and reset

All three paths hash the new password **before** opening a transaction, so no lock is held during Argon2 work.

- **Login** reads `password_hash` and `credential_epoch` without a lock and verifies the password outside any transaction. It then opens a transaction, locks the account row with `SELECT credential_epoch FROM accounts WHERE id = $1 FOR UPDATE`, and inserts the session only if the locked epoch still equals the epoch it verified against; otherwise it rolls back and returns the generic `invalid_credentials`. A plain conditional `INSERT … SELECT … WHERE credential_epoch = $read_epoch` is **not** enough: under MVCC it can read the old committed epoch while a reset is in flight, and the reset's revocation query cannot see the uncommitted session. The row lock makes login and password changes take turns.
- **Opportunistic rehash** (stronger parameters at login) follows the same rule: the new hash is computed outside the transaction, then written in the login transaction under the same row lock, only if the epoch is unchanged. If the epoch changed, the rehash is dropped.
- **Change password** (`POST /password`), in one transaction: lock the account row (`SELECT … FOR UPDATE`), check the epoch is unchanged since the current password was verified, set the new hash, increment `credential_epoch`, revoke every other session, mark outstanding reset codes used, `NOTIFY` (see Revocation).
- **Reset redemption** (`POST /reset`), in one transaction: lock the account row, consume the code with the single-use `UPDATE … RETURNING`, set the new hash, increment `credential_epoch`, mark all other outstanding reset codes for the account used, revoke **all** sessions, `NOTIFY`. Any session created between code issue and redemption is therefore revoked, and a login that verified against the old hash fails its epoch check.
- **Issuing a reset code** (CLI) also revokes all sessions and invalidates earlier unused reset codes, so an attacker holding a session is cut off immediately; redemption repeats the revocation for sessions created since.

## Revocation and expiry of live connections

The operator CLI is a separate process, so revocation must cross processes. PostgreSQL `LISTEN/NOTIFY` does that without adding infrastructure (decision 016).

- **Signal**: every transaction that revokes sessions (logout, revoke, password change, reset, CLI) runs `NOTIFY session_revoked, '<account_id>'` inside the transaction. PostgreSQL delivers it only on commit.
- **Listener**: the server keeps one `sqlx::postgres::PgListener` on `session_revoked`, polling with `try_recv()` (where `Ok(None)` signals a reconnect — never `recv()`, which reconnects silently and drops missed notifications). On a notification it re-reads `revoked_at`/`expires_at`/`last_used_at` for that account's live sessions and closes any failing the session-validity predicate with `error {code: "session_revoked"}` (or `session_expired`). Target: closed within 2 s of commit.
- **Missed notifications and `last_used_at` refresh**: after the listener reconnects, and every 30 s as a backstop, the server re-validates all live sessions in one query against the session-validity predicate (`WHERE id = ANY($live_ids) AND NOT (revoked_at IS NULL AND expires_at > now() AND last_used_at > now() - interval '30 days')`) and closes any that fail. The same 30 s sweep updates `last_used_at` for valid live sessions whose stored `last_used_at` is more than 1 hour old.
- **Handshake ordering** (canonical 8-step order, referenced by spec 003 DESIGN): on `hello` the server runs:
  1. Check `versions` (if no overlap, send `unsupported_version` and close without redeeming the ticket).
  2. Atomically remove the ticket from the in-memory map to obtain its `session_id` (if missing or expired, send `invalid_ticket` and close).
  3. Register the connection in the live-connection registry under that `session_id`.
  4. Validate the session in PostgreSQL using the session-validity predicate (if invalid, deregister and close with `session_revoked`, `session_expired`, or `invalid_ticket`).
  5. Connect and initialize the account's access-registry entry (spec 003 SYNC, Authorization).
  6. Send `welcome`.
  7. Subscribe to the in-process event bus (spec 003 SYNC, Snapshot watermark).
  8. Capture `access_epoch` and start the snapshot transaction (spec 003 SYNC).

  A revocation committed before step 4 fails validation; one committed after step 3 finds the connection in the registry. If step 4 or 5 fails, the connection is deregistered and closed.
- **Absolute expiry**: each connection arms a timer for its session's `expires_at` and closes with `session_expired` when it fires, independent of activity. Idle expiry cannot occur while the connection is open, because the 30 s sweep refreshes `last_used_at` hourly.
- **HTTPS**: every request validates the session in PostgreSQL using the same session-validity predicate.

## Resource limits and throttling (in memory, single process)

- **Hashing concurrency**: all Argon2 work (verify, dummy verify, register, change, reset, rehash) runs on `spawn_blocking` behind one semaphore with `auth.max_concurrent_hashes` permits (default: available CPU cores; memory ≈ permits × 19 MiB). At most `auth.max_hash_waiters` (default 64) requests wait, for at most 5 s. Beyond that the server returns `503 server_busy` with `Retry-After`, identical for any username.
- **Cheap checks first**: register and reset validate the signup/reset code hash before any Argon2 work, so unauthenticated callers can't trigger hashing on those endpoints without a valid code.
- **Per username**: keyed by the normalized (lowercase) username **whether or not the account exists**. After 5 failed logins in 15 minutes, add a delay that doubles from 1 s up to 60 s. The delay runs **before** acquiring a hashing semaphore permit so throttled attempts do not hold Argon2 slots. Return the same error and status as a wrong password.
- **Per IP**: 30 login, register or reset attempts per minute, then `429` with `Retry-After`. Normalize IPv4-mapped IPv6 addresses (`::ffff:0:0/96`) to IPv4 before keying; key IPv4 per address and IPv6 per /64. Take the client IP from the socket, or from the configured forwarding header only when the operator configures trusted proxies (taking the rightmost address not added by a trusted proxy).
- **Bounded state**: each throttle map is capped (default 10,000 entries) with LRU eviction, and entries expire 15 minutes after their last failure. Do not LRU-evict entries that are currently delaying requests (only idle/non-delaying entries are eligible for eviction). A sweeper removes expired entries every minute.
- Run a dummy Argon2id verification for unknown usernames so timing matches a real account.

## Operator CLI

- `roomchord admin create-owner <username>`: prompts for a password on a TTY, or reads it from stdin with `--password-stdin`. Fails if an owner already exists.
- `roomchord admin signup-code [--expires 7d]`: prints a code once.
- `roomchord admin reset-password <username>`: prints a reset code once, invalidates earlier reset codes, and revokes all of that account's sessions (with `NOTIFY`).
- The CLI never changes community, conversation or permission state. If a later CLI command does, it must use the same NOTIFY mechanism.
- Remove the old device-token provisioning command. No compatibility is needed, because nothing has been released.

## Logging and storage

- Never log request bodies on auth endpoints. Redact `Authorization`, `Cookie` and `Set-Cookie`. Secrets are wrapped in a type whose `Debug`/`Display` output is redacted.
- Linux client: store the token with the `keyring` crate (Secret Service), keyed by instance origin and account. If no Secret Service is available, show an error. Plaintext fallback is out of scope.
- Browser: the core never handles the token. HTTPS requests use `credentials: "same-origin"`.

## Open for later phases

Passkeys (WebAuthn), email verification and recovery, two-factor authentication, admin UI for sessions, breached-password checks.
