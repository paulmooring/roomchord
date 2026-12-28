# Slice 1 validation

2026-12-28, branch `spec/005-community-roles-and-invitations`, baseline
`ea44ff1`. Slice 1 only.

## Offline upgrade and bootstrap

Stop the old server before running the new server or admin commands. The
application applies migrations 0001–0005, then prepares a connection-local
UUIDv7 handoff under the SQLx migration lock. Migration 0006 consumes it
transactionally, including the migration ledger entry. The previous migrations
are immutable. No database UUID generator is used.

- Fresh empty databases receive the schema only. Run
  `cargo run --locked -p server -- admin create-owner Ada` or supply
  `--community "Home" --password-stdin`. The flags may be given in either order.
  Log in with that username and password.
- A live flagged legacy owner is assigned ownership, Owner and User; a missing
  local community or general channel is created. Existing local/general IDs
  and message rows and sequence watermarks are preserved.
- On an ownerless populated database or with a tombstoned flagged owner, the
  migration creates a new flagged recovery account with a generated username,
  no password hash, and Home ownership. The old tombstoned account is retained,
  with its operator flag cleared. The startup log reports the recovery username
  after commit. An operator can obtain the username from
  `SELECT username FROM accounts WHERE is_instance_owner;` and run
  `admin reset-password USERNAME`, then redeem the reset code through the
  existing auth reset flow. No existing ordinary account is promoted implicitly.
- The legacy runtime exposed only local/general. Backfill preserves the active
  general memberships and seeds only Owner, Mod and User. Other legacy channels
  are retained in scoped mode. For an unusual legacy layout, membership in a
  different channel alone does not grant access to existing general history.
  Tombstoned local/general rows are restored for bootstrap after capturing
  the old active membership set. This deliberately limits the compatibility
  projection to community-mode channels until slice 2.
- Legacy join times were unavailable. Backfilled `joined_at` values use the
  migration transaction timestamp.

## Evidence

PostgreSQL 19.0 (Debian 19.0-2.pgdg13+1), existing disposable
`roomchord-test` Compose project from `compose.test.yaml`, bound to
127.0.0.1:5433. SQLx creates isolated test databases using
`DATABASE_URL=postgres://chat:chat@127.0.0.1:5433/chat`.
The first attempt to launch another Compose project failed because that port
was already occupied. The failed additional container was removed.

The initial policy test failed in the red phase on the missing evaluator
constants and conversion function, then passed after implementation.
The first full ignored regression run exposed fixture and existing baseline
failures. The new database tests exercise the actual migration and CLI
rather than substituting schema mocks. A separate red run was not recorded
for every individual new behavior.

| Command | Result |
| --- | --- |
| `cargo fmt --all --check` | Pass |
| `cargo check --workspace --locked` | Pass |
| `cargo clippy --workspace --all-targets --locked -- -D warnings` | Pass |
| `cargo test --workspace --locked` | Pass, 56 tests (8 chat-core, 46 server unit/DB, 2 CLI integration); 62 existing ignored |
| `cargo test --workspace --locked -- --ignored` | 54 passed, 8 failed on the final rerun; same failure set with one test thread |

The new non-ignored tests passed against PostgreSQL: default/named real CLI,
duplicate initialization, transaction rollback, concurrent bootstrap, owner
login and v2 snapshot/send/history, owner-only/ownerless/deleted-owner
upgrades, populated 0005 upgrade with active/tombstoned memberships, preserved
message ID/body/sequence and append continuation, failed migration and retry,
invalid invite and cross-community assignments, pending uniqueness, and policy
mask/scope/hierarchy checks. Existing access, dedup, history, message and purge
regressions passed in the post-cutover ignored run.

An unchanged archive of baseline `ea44ff1` was built and tested separately
using the same database. Six WebTransport v2 tests timed out establishing
connections on both baseline and slice 1. The handshake stage-order test
also failed on both (unexpected `private_response_write` stage).
The backpressure resnapshot rate-rule test failed on the slice 1 parallel
and serial runs. The baseline parallel run also failed that test, initially
with a pool timeout. A focused baseline run reproduced the same
`stages.try_recv().is_err()` assertion failure.

The baseline dedup conflict regression supplied a random nonexistent target
and expected a conflict, but the request path rejects nonexistent targets
before dedup lookup. The unchanged baseline test reproduced that failure.
The slice 1 fixture now uses a real second scoped channel to exercise the
different-target conflict without changing production dedup behavior.

No production transport fixes or later-spec functionality are included.
