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
  | Tombstoned local/general rows are not restored: the community is restored for
  | bootstrap but a tombstoned #general channel stays tombstoned so its deleted
  | history remains inaccessible. This deliberately limits the compatibility
  | projection to community-mode channels until slice 2.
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

# Slice 3 validation

2026-12-28, macOS arm64, branch
`spec/005-community-roles-and-invitations`, baseline `ffc1d99` on
`origin/main` `ea44ff1`. This covers the member and role mutations only.
The working tree remains uncommitted.

## Transaction and wire contract

All five community requests use the shared v2 request dispatcher and the
per-account mutating-request bucket on WSS and WebTransport. Settings are
typed optional fields. Empty patches and unchanged role sets return the
existing entity version. Explicit false is retained. Duplicate input role
IDs are invalid. Role IDs retain input order in the hash and are sorted in
membership responses and events.

Send and community mutations use the same reservation helper. A conflict
is read before the community domain lock. A send to a missing target
continues to return forbidden, including when an earlier request used the
same ID. The existing send hash and stored envelope remain readable.
Community envelopes carry their own routing ID, with the nested response's
request and community IDs checked before replay. Lookup and hand-off both
enforce current target visibility.

The access barrier acquires stable registry entries in ascending account
order after domain work, dedup completion, and xid acquisition. The worker
retains its PostgreSQL connection through commit and non-locking refresh.
The completion guard schedules independent recovery on drop, after which
the same scope is locked before reconciliation. Unresolved recovery
closes registered writers with retryable internal after five seconds and
keeps stale entries fail-closed until they can be refreshed. Recovery
resnapshots the request audience even when the permission maps remain
unchanged. Epoch changes include channel permission masks as well as
community masks, visible channels and peers.

The landed assignment trigger versions each changed assignment row. For
a valid Phase 1 role set the only possible difference is Mod, so a changed
set allocates one membership version. Transfer uses an Owner-to-Mod row
update when the former owner lacks Mod, or removes Owner when Mod is
already assigned. It adds Owner to the recipient. The transfer test
observes exactly three version allocations (both memberships and the
community), one active Owner mirror, and preserved instance operator
identity. Removal and leave necessarily allocate intermediate membership
versions when deleting assignments and tombstoning the membership because
0006's row triggers are immutable. The emitted tombstone uses the actual
final returned version, with no manual version allocation or extra
membership update. A single allocation for the entire removal would
require a schema/trigger change.

## Evidence

PostgreSQL 19.0 (Debian 19.0-2.pgdg13+1, aarch64, GCC 14.2.0).
The existing disposable Compose test database was used at
`postgres://chat:chat@127.0.0.1:5433/chat`. SQLx isolated the test
databases.

The wire mutation regression was also run against a disposable source
archive of `ffc1d99` with only the new WSS test transplanted. It failed
at the first update, receiving an error instead of `community_updated`
(red), and passes on the working tree on both transports (green). The
isolated baseline red run was performed after the initial implementation,
so this is not evidence of strict test-first sequencing for every behavior.

An initial ignored suite run had 73 passes and one failure. The existing
WSS staged-response test expected history immediately after a send-only
permission loss. The new channel-permission epoch now causes a legitimate
server resnapshot even though channel visibility is unchanged. An
unchanged `ffc1d99` archive passed all 70 ignored tests with four threads.
The test was updated to consume the new snapshot before checking the
response. It now also exercises production role mutations to stage
revoked history/replay/status. No failure was classified as pre-existing.

| Command | Final result |
| --- | --- |
| `cargo fmt --all --check` | Pass |
| `cargo check --workspace --locked` | Pass |
| `cargo clippy --workspace --all-targets --locked -- -D warnings` | Pass |
| `cargo check -p chat-core --target wasm32-unknown-unknown --locked` | Pass |
| `cargo test --workspace --locked` | Pass, 60 tests (10 chat-core, 48 server, 2 CLI), 87 ignored |
| `RUST_TEST_THREADS=4 cargo test --workspace --locked -- --ignored` | Pass, 87 tests, 0 failures |

Production request and PostgreSQL coverage includes concurrent identical
role promotion (one allocation/event), both directions of the same-ID
send/community conflict with observed database lock waits, role array
order conflicts, authorized no-op versions, hierarchy and inactive
member denials, unknown/custom/tombstoned/foreign role denials, and
community rate limiting. Competing transfers, demotion versus removal
and transfer versus removal assert committed legal states, including
the single Owner mirror, with a two-connection pool. A separate observer
transaction holds the scope until both contenders are waiting on database
locks. A separate
one-connection test cancels a worker after observing committed dedup,
holds the recovery scope past five seconds, observes internal writer
closure and failed reconnect, then releases the scope and verifies
recovery. Other transaction tests cover the four-second contended
writer rollback, deferred commit rejection, cancellation while COMMIT
is blocked, caller cancellation after commit, and explicit stale-entry
rollback/retry with observation of a released database scope. No
speculative membership event is accepted in the uncertain-outcome tests.
A policy-query failure after commit is injected by temporarily withholding
the role scopes table in an isolated test database. Recovery retains the
stale entry and resnapshots after the table is restored. A metadata-only
commit cancellation produces account-routed recovery for both unchanged
access epochs, with the final name and dedup status consistent.

Real TLS WSS and WebTransport control/request stream tests ran the
community mutations, including transfer snapshots on both parties and
an extra live connection, protected owner/operator checks, removal,
positive first leave acknowledgement and forbidden leave replay. Both
transports staged community replay and mixed status before demotion and
removal, preserving a completed community result while stripping the
now-inaccessible conversation response, then stripping both after
removal. Both exercised production mod demotion with unchanged channel
visibility and staged other-applicant join-request data, retaining the
actor's own eligible request. Scoped role loss rechecks queued history,
send replay and status at the writer, and aborts/rebuilds staged snapshot
chunks while dropping buffered channel events. The mutation transport
tests replay an older membership upsert and the removal tombstone after
a snapshot that excludes the departing peer, then fence with a fresh
community event. Existing stalled WT control/request writer, WSS
backpressure, history, send and snapshot watermark regressions pass.
Both real transports also disconnect during an advisory-gated membership
COMMIT, followed by the continuing observer's resnapshot and persisted
leave/dedup verification.

The isolated baseline red run followed the initial implementation, as
noted above. The races force both contenders to overlap and assert the
legal outcome and persisted state of whichever wins, without forcing
each winner in separate runs. No invitation, approval or UI slice was
started, and Spec 005 remains open.

## Slice 4 — Invitations and approval flow

Implemented on the slice 3 baseline `2c9a584` of
`spec/005-community-roles-and-invitations`. Spec 005 remains open.
Migration 0006 and the v2 protocol types are unchanged.

The HTTPS router receives a clone of the production Chat with its existing
registry, request layer and event bus. Link capabilities are generated from
16 random bytes and encoded as unpadded URL-safe base64. The SHA-256 digest
of that encoding is the database lookup key. Share URLs use the configured
origin. All authentication and invitation responses carry `Cache-Control:
no-store` and `Referrer-Policy: no-referrer`. Deployments using the trusted
reverse-proxy mode need access-log redaction for token-bearing
`/api/v1/invites/{token}` and `/api/v1/invites/{token}/accept` paths.
The built-in listener does not log request paths or bodies.

### Transaction order

The nonlocking discovery/preflight cannot redeem an invitation. Registration
validates the link before entering the existing hash gate, then takes the
same scope-first path as acceptance. Each write takes the active community
row `FOR NO KEY UPDATE`, all scoped membership rows (including tombstones)
by ascending account ID, active roles by ascending role ID, and existing
role assignments by account ID and role ID. This is the order used by
slice 3, extended to include tombstoned memberships. Involved existing
account rows are then locked by ascending account ID, followed by the
scoped invitation or join-request row. Account/session creation and
membership/assignment FK writes are completed before the access barrier.
Expiry is checked with `clock_timestamp()` after the scope and invite locks.
The linked signup path and review path do not use the v2 dedup ledger.

Immediate acceptance, registration and approval obtain the affected
registry entries (including existing peers), capture final row versions
and top-level xid before taking the registry locks, mark stale before
commit, then refresh on the retained database connection. The existing
Completion guard handles uncertain commit and refresh failure. Pending
and rejected requests use the same commit/publication guard with no
access-state mutation. Its recovery audience is the applicant and
eligible reviewers. The actual writer still checks its current
access state against the typed routing metadata. HTTP workers are
detached from connection cancellation.

### Evidence

PostgreSQL 19.0 (Debian 19.0-2.pgdg13+1, aarch64 Linux, GCC 14.2.0)
from the existing disposable `roomchord-test` Compose project.
SQLx created isolated databases with
`DATABASE_URL=postgres://chat:chat@127.0.0.1:5433/chat`.
The full test runs used `RUST_TEST_THREADS=4`.

The original TLS fixture was extended with the invalid-link preview
assertion before implementing the route. On `2c9a584` it returned an empty
404 body and failed to parse the required JSON error (red). It passes
with the new endpoint (green). Additional transaction and transport
assertions were added and run in focused green tests as the implementation
was expanded. A separate pre-implementation red run was not recorded for
each assertion.

The TLS HTTPS fixture exercised the browser cookie attributes and native
bearer response, including both invite registration modes, legacy signup
code alias, neither/both credential errors, mixed or duplicate cookie
credentials, no-client denial, target-only direct lookup, active management
and incoming lists, Owner/Mod/User/nonmember access, reviewer queue and
review, wrong recipient and wrong-scope revocation, both approval settings,
explicit null link expiry, and both limiters. Malformed, unknown, consumed,
expired, revoked and inactive-community previews returned the same error.
The fixture compared the persisted hash with the returned link and
checked that lists omitted the capability and digest. An observable hash
gate counter stayed unchanged on invalid invitation registration and
advanced on a valid registration. Verified persisted session/account,
invite uses, requests, membership and default User grant.

The invitation transaction tests used a scope-blocking observer to
overlap registration versus accept and two distinct existing accounts
on the last use, duplicate pending accepts, competing approve/reject, accept versus revoke, direct
accept/decline and duplicated direct accept, and invite redemption versus
a v2 settings update. Assertions check permitted committed outcomes,
usage counts, membership/request state and exactly-once bus effects.
The races assert the outcome of whichever contender wins; they do not
force both winner orders in separate executions. A registration preflight succeeded, followed by expiry while the worker
waited on a scope lock; no account or session was created. Duplicate username,
injected session-write failure and injected membership-write failure
rolled back the claimed use, account/session and join effects. A
tombstoned membership with an old Mod assignment rejoined with only
User; the initialized applicant and owner peer access refreshed.

The two-connection recovery test cancelled a caller after commit,
cancelled an invitation worker during an advisory-gated COMMIT, and
temporarily renamed the channels table after commit to cause a
policy-refresh SQL failure. Safe reads remained blocked while stale,
no speculative event was published, and independent recovery delivered
account-routed resyncs reflecting the final persisted state.

The paired `wss_https_invitation_flow` and `wt_https_invitation_flow`
tests used real TLS HTTPS on the same Chat as real TLS WSS and Quinn
WebTransport. The latter exercised both control and request streams.
Pending and rejected requests reached live Owner, Mod and applicant
clients. Later eligible events fenced them off from unrelated User and
nonmember clients. History was forbidden while pending or rejected;
the applicant saw the rejected request on reconnect. A delayed copy
of the actual committed rejection event was suppressed by the reconnect
snapshot watermark. Approval and immediate accept resnapshotted the
applicant and existing peers, immediate registration had membership on
first connect, and history worked after membership. A real HTTPS
connection was disconnected after commit while the worker was blocked
at the commit gate; the live reviewer still received the new roster.
The existing paired staged-mod-demotion tests now include a real
invitation-generated join-request event buffered before demotion and
verify the private data is dropped while the actor's own request remains
eligible. Prior slice writer and dedup regressions were included in the
full suites.

### Final checks

| Command | Result |
| --- | --- |
| `cargo fmt --all --check` | Pass |
| `cargo check --workspace --locked` | Pass |
| `cargo clippy --workspace --all-targets --locked -- -D warnings` | Pass |
| `cargo check -p chat-core --target wasm32-unknown-unknown --locked` | Pass |
| `cargo test --workspace --locked` | Pass, 60 tests (10 chat-core, 48 server, 2 CLI), 92 ignored |
| `RUST_TEST_THREADS=4 cargo test --workspace --locked -- --ignored` | Pass, 92 tests, 0 failures |

The first normal test invocation omitted DATABASE_URL and eight database
tests failed at SQLx setup with `EnvVar(NotPresent)`. The configured
normal and ignored suites above passed. No unresolved test failures or
database/transport blockers remain. No slice 5 work was started.

## Slice 5 — Minimal SolidJS UI

### Implementation and status

Implemented on `spec/005-community-roles-and-invitations` at the slice 4
baseline `7ea1e16` (based on `ea44ff1`). The changes are uncommitted.
The browser uses the actual invitation, approval and authentication routes
from slice 4. The Rust browser projection distinguishes a synchronized
account from a visible chat conversation, derives membership and management
capabilities from the accepted snapshot and events, and creates typed v2
mutations. The web layer owns the account and invitation forms, transient
HTTP operations, confirmations, transport hand-off and presentation. Scope
generation and cancellation guard invitation management results, and queued
transport writes are checked by Rust before hand-off.

The UI implementation and WSS journeys pass. Whole-spec acceptance remains
open for browser WebTransport validation and the default HTTP/2 WebSocket
upgrade compatibility issue described below. The slice 4 server,
migrations, protocol and transport fallback policy were preserved.

### Automated checks

PostgreSQL 19.0 (Debian 19.0-2.pgdg13+1, aarch64 Linux, GCC 14.2.0)
was provided by the existing disposable `roomchord-test` Compose project on
loopback port 5433. Both Cargo test runs used its database URL and
`RUST_TEST_THREADS=4`. SQLx created isolated test databases.

| Command | Observed result |
| --- | --- |
| `cargo fmt --all --check` | Pass |
| `cargo check --workspace --locked` | Pass |
| `cargo clippy --workspace --all-targets --locked -- -D warnings` | Pass |
| `cargo test --workspace --locked` | Pass, 18 chat-core + 48 server + 2 owner-bootstrap tests |
| `RUST_TEST_THREADS=4 cargo test --workspace --locked -- --ignored` | Pass, 92 PostgreSQL tests |
| `npm --prefix web ci` | Pass, Node 26.14.0 and npm 12.2.3 |
| `npm --prefix web run build` | Pass, pinned Rust 1.100.1, wasm-bindgen-cli 0.2.130, TypeScript 7.0.2, Vite 8.4.1 |

The focused empty-snapshot test failed on the baseline (missing synchronized
lobby projection), then passed after implementation. Additional recorded
red-to-green regressions were reply-before-resnapshot feedback on leave,
account replacement during reconnect (a different cookie account must never
replay the prior account's pending sends), and an orphan channel without
active membership incorrectly enabling chat. Other focused tests were added
and passed during implementation; a separate pre-implementation red run
was not recorded for every assertion.

The Rust tests exercise pending/rejected precedence and request removal,
membership precedence, demotion while chat remains visible, live membership
changes and target hierarchy, empty and aborted snapshot visibility,
message/delivery clearance after replacement, protected self and owner
actions, all five typed mutation payloads and replies, explicit false
settings, same-ID/payload retry, the one-hour expiry with forbidden and
missing status replies, the leave reply/resnapshot race in either order and
pre-hand-off eligibility. Existing message/history and retry tests pass.
The backend authorization and transaction checks from slices 2–4 ran in
the workspace test suite as well.

### Real browser evidence

Added `web/tests/slice5-browser.mjs` as a repeatable end-to-end journey.
The final passing run used Playwright 1.66.1 and Chromium 161.0.8219.4 in
the isolated Linux arm64 Playwright container. The server was built from
the repository with pinned Rust in the Linux Rust container, and the
browser loaded the pinned Node/npm-built `web/dist` via Axum
`WEB_DIST_DIR` on the same static-TLS origin. The server and browser shared
a disposable Docker network with PostgreSQL. A freshly issued test CA was
trusted only inside the browser container (system CA store and NSS profile).
The Node-side response-hold test also trusted that CA. HTTPS was verified
with a health request and browser navigation with certificate verification
enabled. No browser certificate-ignore flag was used in this passing run.
Accounts and signup codes came from `admin create-owner --password-stdin`
and `admin signup-code`; every run used a fresh disposable database.

For the genuine WSS fallback run, Chromium was launched with
`--disable-quic` (no WebTransport negotiation) and `--disable-http2`
(the HTTP/2 upgrade limitation below). CDP observed successful HTTP 101
WebSocket handshakes. Each account used a separate browser context. All
of the following completed against the real HTTPS and v2 routes:

- Deep-link register with approval required, clean pathname after redemption,
  waiting without chat, cookie-backed reload, live reviewer queue and
  approval into chat, message delivery and history after reload.
- Live promotion to Mod, reviewer visibility, demotion during a held
  genuine reviewer invitation-list HTTP response, clearing the queue and
  reviewer invite metadata while chat remained available. The delayed
  response was released after the replacement view; the member panel
  still had the server-filtered ordinary-member list. Rejection was live
  and survived reload with the account signed in.
- Signup-code registration opened the lobby. Direct invitation decline
  and accept were exercised as the intended recipient, pending approval
  appeared on the reviewer and approval entered chat. An unrelated
  ordinary member did not see that request.
- Link creation, actual clipboard copy, one-time link dismissal,
  ordinary-member own-list and reviewer-wide listing, own revocation,
  owner revocation between preview and registration, generic revoked,
  unknown and malformed link surfaces, clean pathname on dismissal.
- Approval toggle to false with a request still pending (no automatic
  approval), immediate registration, signed-out existing-account login
  and explicit acceptance of the preserved link, and cold deep-link
  entry with a valid cookie followed by explicit acceptance.
- Owner, Mod and User controls with simultaneous sessions, Mod peer
  removal and owner protection, owner leave protection, removal while
  chat/draft/roster/invitations were open, lobby without private data,
  rejoin with the removed draft cleared, ownership transfer and former
  owner demotion, explicit leave, sign-out of both a lobby account and
  the active owner.

The transport check for that run observed **WSS** throughout. It included
live join refresh and multiple management round trips. The browser test
can require WSS or WebTransport explicitly, with successful CDP negotiation
and a complete journey required in WebTransport mode.

To rerun the browser test, supply Playwright externally (the matching
`mcr.microsoft.com/playwright:v1.66.1-noble` image was used). Set
`PLAYWRIGHT_MODULE` to its module path if it is outside normal Node
resolution. Provide `ROOMCHORD_TEST_ORIGIN`, `ROOMCHORD_TEST_OWNER`,
`ROOMCHORD_TEST_PASSWORD`, and three comma-separated CLI-generated
`ROOMCHORD_TEST_SIGNUP_CODES` in the process environment. Serve
`web/dist` from a fresh instance over trusted HTTPS, with its CA installed
in the isolated browser and the Node trust store (e.g.
`NODE_EXTRA_CA_CERTS` for the delayed-response assertion). Run
`node web/tests/slice5-browser.mjs` with
`ROOMCHORD_TEST_WSS=1` for WSS fallback or
`ROOMCHORD_TEST_REQUIRE_WT=1` for required preferred WebTransport.
`ROOMCHORD_TEST_HTTP1=1` is available to isolate HTTP/2 behavior without
disabling QUIC. The test runner in the Playwright image used Node 26.15.1;
the application build used the repository-pinned Node/npm versions.

### Remaining validation and upstream observations

- Chromium with preferred WebTransport enabled was attempted over the
  trusted same-origin TLS deployment, including the direct Linux Docker
  network to eliminate host UDP forwarding as a dependency. The API was
  present in a secure context, but `WebTransport.ready` rejected with
  `WebTransportError`. The unauthenticated negotiation probe recorded
  Chromium QUIC error 199 / net error -356; the actual server QUIC listener
  recorded TLS handshake failure 46 (certificate unknown /
  `CERTIFICATE_VERIFY_FAILED`). TCP HTTPS accepted the same locally
  trusted CA. Firefox 162.0 also exposed WebTransport in a secure context
  with the CA imported into its isolated profile, but its negotiation
  rejected with `WebTransportError` and the server reported a peer
  application-protocol handshake closure. No browser WebTransport session
  or UI management round trip over WebTransport was established.
- With Chromium HTTP/2 enabled, the attempted WebSocket fallback received
  HTTP 405 on the handshake. The landed server registers `/chat` with
  Axum GET routing; the browser test disabled HTTP/2 to exercise the
  successful HTTP/1.1 upgrade. This needs upstream transport compatibility
  validation and is outside slice 5's server edit boundary.
- Browser-specific rate-limit, expired/exhausted preview and transient
  network-error displays were implemented using the landed error envelope;
  those specific error cases were not separately forced in the final
  browser journey. The backend tests exercise expiry, exhaustion and
  limits. The real revocation race and generic invalid previews passed.

Axum already supplies `Referrer-Policy: no-referrer` for the built app;
the HTTP glue also sets no-referrer. Reviewed the existing listener and
main router: normal request-path tracing is not enabled. The test script
prints only stage results, browser version and transport observations;
it takes no screenshots or traces. An earlier failed diagnostic route
fetch raised an uncaught Playwright error which emitted a disposable
test session cookie in tool output. Its isolated database was dropped
by the cleanup trap. The route handler now catches and sanitizes failures,
and the final runs completed without credential or invitation-link output.
No such credential values are retained in the repository or included
in these notes.
