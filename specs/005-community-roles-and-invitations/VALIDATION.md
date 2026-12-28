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

# Slice 2 validation

2026-12-28, macOS arm64, Rust 1.100.1, uncommitted changes on
`spec/005-community-roles-and-invitations` at `c7755b1` (base
`origin/main` at `ea44ff1`). This evidence covers slice 2.

## Read policy and wire contract

The registry, scope-locked reconciliation, snapshot and request paths now use
a single-statement SQLx policy-input loader and the slice-1 RBAC evaluator.
The writer's current state holds community permission masks, visible
conversations and shared-community profile scope. Permission changes and
profile-scope changes can independently advance the access epoch. Send requires
both view and send permission. History, dedup replay and status disclosure
require current target visibility.

Snapshots obtain policy and entity rows in the same repeatable-read read-only
transaction as the PostgreSQL snapshot watermark. Community settings, active
roles, memberships and role scopes are independent of channel visibility.
Reviewers see pending requests and applicants see their own pending requests
and rejections reviewed in the preceding 30 days. Old rejections remain stored
until separately tombstoned and eligible for purge. The two new entity lists and
four event kinds use row UUID keys and row-lock-allocated versions.

Outbound items carry typed private routing metadata. The existing access-entry
guard covers the bounded hand-off for WSS, WT control and WT request streams.
A key-only removal retains its entity UUID and community/applicant scope
internally. Unknown-commit resync signals check conversation visibility.
Read-state events require both the visible target and the owner; a snapshot
read-state list without owner metadata fails closed. This slice has no
read-state or permission-mutation production writer.

## Evidence

PostgreSQL 19.0 (Debian 19.0-2.pgdg13+1), aarch64 Linux, existing disposable
`roomchord-test` Compose project from `compose.test.yaml`. Test databases
were isolated by SQLx with
`DATABASE_URL=postgres://chat:chat@127.0.0.1:5433/chat`. Final full-suite runs
used `RUST_TEST_THREADS=4` to avoid transient SQLx setup pool exhaustion under
default parallelism.

| Command | Result |
| --- | --- |
| `cargo fmt --all --check` | Pass |
| `cargo check --workspace --locked` | Pass |
| `cargo clippy --workspace --all-targets --locked -- -D warnings` | Pass |
| `cargo check -p chat-core --target wasm32-unknown-unknown --locked` | Pass |
| `cargo test --workspace --locked` | Pass, 58 tests (9 chat-core, 47 server, 2 CLI integration), 70 ignored |
| `cargo test --workspace --locked -- --ignored` | Pass, 70 PostgreSQL tests with four test threads |

Targeted red-to-green runs:

- `cargo test -p chat-core --locked new_role_scope_event_is_versioned` failed on
  the original reducer (zero entities after re-add), then passed after adding
  the new entities. Expanded coverage includes both entity types, equal/older
  suppression, abort and replacement, mismatched versions, and frozen
  pre-slice decoding of new fields/lists/event kinds plus new decoding of old
  snapshots.
- `cargo test -p server --locked slice2_private_event_routing` failed when a
  key-only join-request removal with a mismatched UUID was allowed. It passed
  after tying the typed routing metadata to the row UUID.
- `cargo test -p server --locked invisible_conversation_does_not_trigger_resync -- --ignored`
  failed when a resync for an invisible target was delivered, then passed
  after applying the current access guard to targeted recovery signals.
- The expanded database and transport scenarios were verified in focused
  runs and the full suites. A separate pre-implementation red result was not
  recorded for every database and transport assertion.

PostgreSQL fixture coverage includes Owner, Mod, User, nonmember and applicant,
community and scoped channels, view-only and send-only grants, deleted
members/roles/channels/grants, cross-community constraints, an untrusted Owner
assignment, zero-mask membership, exact conversation and roster projections,
both approval settings, recent/old rejections, tombstone purge, duplicate
send and denied append. A previously committed send still replays and reports
completed status after send permission alone is removed. History remains
readable. Fresh bootstrap and populated-schema upgrade regression tests passed.

The actual TLS WSS test listener uses an ephemeral trusted test certificate.
WebTransport uses the real Quinn listener and certificate-hash verification.
Both transports passed the paired `*_mod_demotion_snapshot_and_events` and
`*_scoped_view_revocation_snapshot_and_events` tests, including positive
live deliveries before change, deterministic buffering and second-chunk gates,
snapshot abort/rebuild, unchanged channel visibility on Mod demotion, and
retention of the applicant's own request. The paired
`*queued_private_responses_recheck_after_revocation` tests passed gated history,
dedup and status responses on both transports, including positive read-only
hand-offs and denied new sends. These changes used test-only scope-locked
registry reconciliation. The existing stale/recovery and stalled writer tests
also passed. The WT request-stream and control-stream paths were observed
directly.

The new-entity visibility test uses real transactions and version triggers,
soft-delete and re-add of the same UUID, publication gated before
`snapshot_end` and after it, and a newer snapshot-invisible upsert as a
delivery fence. The snapshot chunk test checks actual serialized byte sizes
and list counts for the new lists with escaped strings. Missing or
inconsistent private routing is denied.

## Baseline reproduction and test adjustments

An unchanged archive of `c7755b1` was built and run against the same
disposable PostgreSQL environment using
`cargo test -p server --locked -- --ignored`. The result was 52 passed and
10 failed. Six WT tests reproduced `Connection(TimedOut)` during
establishment. The handshake stage-order and resnapshot-rate assertions
also reproduced. The two other baseline failures were a SQLx setup pool
timeout in `history_page_after_seq` and EOF in
`backpressure_responses_outside_queue`.

The v2 WT test client now connects to the explicit IPv4 loopback address of
its bound listener, matching the already-working spec-004 transport test
fixture. Its snapshot reader accepts multiple chunks. Private-response stage
instrumentation records private responses instead of ping/pong. The
missed-notify sweep test validates the close reason and deadline, allowing
the initial periodic sweep to occur immediately after the SQL change. These
are test-fixture and instrumentation corrections. The existing deleted-peer
snapshot fixture now removes membership through the scope/registry barrier
before tombstoning the account.

A default-parallel slice-2 run reported two SQLx setup pool timeouts before
the affected tests could start. Both tests passed in the bounded-concurrency
full run. An intermediate four-thread run exposed the initial-sweep timing
assumption; the corrected test and subsequent full runs passed.

Slice 2 evidence is limited to the read policy, additive entities and real
write boundary. Later permission and invitation mutations are outside this
validation.
