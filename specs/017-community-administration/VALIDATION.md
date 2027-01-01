# Community administration validation

## 2027-01-01 · Implementation and verification

Baseline d86d63c (Spec 016). The implementation commit contains this record. Validation used macOS 27.3.1 arm64, Node 26.15.1, Rust 1.100.1, Chromium 161, Playwright WebKit, disposable PostgreSQL 15 and trusted HTTPS. Linux was packaged on Debian bookworm ARM64.

### Implementation

Community settings opens a Graphite modal from the workspace, including the lobby. The overview, roster, review queue and channel controls follow the synchronized Rust view and its target-specific flags. Membership mutations use the existing core actions with explicit confirmations naming the affected community or member. Ownership transfer describes the resulting Mod + User role. Scoped navigation actions remain available in the channel tree.

Invitation management uses the existing browser and native routes. List responses are local to the currently authorized panel. Closing the panel, losing synchronization or changing account or generation aborts or discards pending responses. The native command queue also checks the abort signal before invoking a queued API operation. A permission error removes the private list and any one-time link. Link creation supports the default seven-day expiry, explicit expiry seconds, no expiry and an optional maximum use count. The creation URL is accepted only for the configured instance and valid invitation path; it is dismissed on close, permission loss or a new mutation. Clipboard failures select the link for manual copying. Direct invitations use an exact username; separate valid invitations to the same account remain supported by the existing server policy, with independent accept and decline operations.

Reviews have per-request guards and feedback for in-progress, submitted, conflicting and failed decisions. A permission denial clears the queue. The authoritative membership update reconciles requests and controls. Role scope editing uses the existing create, update, delete and set-role-scope commands; the shared client now projects the acting member's effective channel permission bits for categories and conversations. Only system User and Mod roles are selectable. Local grants are editable within the actor's authority, inherited community and category grants are labeled, and a changed baseline requires the editor to refresh before submitting. Category and channel deletion use explicit Graphite confirmations.

### Acceptance evidence

| Check | Observation |
| --- | --- |
| Locked frontend build | npm ci, WASM release generation, TypeScript and Vite passed. No new frontend dependency. Production JS 149.95 kB (48.72 kB gzip), CSS 16.97 kB (4.28 kB gzip). |
| Real HTTPS administration | Expanded web/tests/slice5-browser.mjs passed using WebTransport on a fresh disposable owner, moderator and separate member/lobby browser contexts. Verified approval and reload, member promotion/demotion, rejected requests, reviewer-only data, delayed genuine invite-list response across demotion, duplicate direct invitations with independent decline and acceptance, member-only invite filtering, link copy, expiry, revoke between preview and redemption, a nonexpiring one-use link exhausted after registration, rejoin, self and peer protection, ownership transfer and leave. Disabling approval preserved pending requests and invitation requirements. |
| Scoped channel lifecycle | The same real browser journey created a scoped category and public channel, sent a parent and child-thread reply as a regular member, moved the channel into the scoped category and verified immediate loss of the channel, parent history and thread content. A category User view grant restored read-only access. The owner archived the channel, confirmed category deletion and verified the channel was uncategorized and still archived, then confirmed channel deletion and verified the inaccessible history was removed. |
| Tauri bridge and compact UI | web/tests/spec017-administration-native.mjs passed against the production UI through mocked native IPC. Verified modal bounds at 1440 × 900, 1100 × 800 and 800 × 600, keyboard focus and Enter navigation with 24px root text, capped no-expiry creation payload, clipboard rejection with the full URL selected, one-time dismissal on close/reopen, cancellation and confirmation of revoke, 403 list and link clearing, concurrent-review conflict feedback and duplicate-decision prevention, inherited grants, disabled escalation fields, and loss of an open editor when authority changed. No page errors. |
| Visual review | Inspected the three rendered window sizes. The wide layouts present section navigation and a scrolling content column; on 800 × 600 the navigation wraps above that content and the Back action remains visible. The UI keeps the existing Graphite typography, surfaces and focus treatment. |
| Existing browser and native regressions | spec006-review-browser, spec007-read-browser, both spec012 Graphite tests, spec013-workspace-native, both spec014 onboarding tests, spec015-timeline-native and spec016-private-native passed. The real spec015-timeline-browser test passed with 125 seeded messages and separate authenticated sessions. The real spec016-private-browser test passed for exact recipient validation, DM and group membership, threads, archive, reconnect, access revocation and draft purge. |
| Rust and server | Workspace fmt/check/test, WASM-target check and all-target Clippy passed. All 62 core tests passed; the existing scoped-access test additionally asserts effective category and channel grants. The disposable database ran all 8 Spec 006 end-to-end tests, all 10 Spec 007 end-to-end tests, all 3 channel/category mutation tests, 2 member mutation tests, 2 scoped-view revocation tests, the invite claim/review contention test and HTTPS authenticated invitation test. These exercise actual server escalation, atomic membership changes, conflicting review decisions and access enforcement over WSS/WebTransport. Standalone desktop 21 library tests and all-target Clippy passed. |
| Linux installed application | Built Squelch_0.1.0_aarch64.AppImage (94.77 MiB, SHA-256 d6ac485d3904c97fa3e6c4c1ee2b28c6a7dc4511efa98a76263d4ce15d7871bd). The extracted package's icon matched the reference. An isolated Debian graphical container with Xvfb, D-Bus, temporary configuration and the real HTTPS fixture authenticated as owner, opened Community settings, inspected members and pending requests, created an invitation, dismissed the one-time URL, confirmed revoke, verified removal from the active list, navigated to channel settings and returned to conversations. The final run exited zero and the database recorded exactly one additional revoked invitation. An earlier harness attempt looked for the live status text via AT-SPI after the database already recorded the revoke; the final harness verified list removal and database persistence. |
| macOS | Built the unsigned debug Squelch.app using the macOS overlay, copied it into a temporary installation, launched it and confirmed it remained running for eight seconds before stopping the test process. Full interactive macOS and native assistive-technology qualification remains in Specs 019–020. |

### Reproduction

Follow the [shared implementation checks](../011-desktop-alpha-experience/#implementation-checks). Start Vite preview on 127.0.0.1:4173 after the locked frontend build. Run the native and mock-protocol browser scripts above using Node from the repository root, including:

```sh
node web/tests/spec017-administration-native.mjs
```

Bootstrap a fresh disposable PostgreSQL database with one owner and three single-use signup codes. Configure a trusted HTTPS server to serve the built web/dist. Supply SQUELCH_TEST_ORIGIN, SQUELCH_TEST_OWNER, SQUELCH_TEST_PASSWORD and comma-separated SQUELCH_TEST_SIGNUP_CODES.

```sh
node web/tests/slice5-browser.mjs
```

For the separate real conversation regression, use a fresh instance with the same variables, seed the timeline as described in [Spec 015](../015-timeline-and-composer/VALIDATION.md), and configure GROUP_DM_MAX_PARTICIPANTS=3 for the group journey. Run spec015-timeline-browser.mjs and spec016-private-browser.mjs.

Run the relevant isolated server integration tests with DATABASE_URL pointing to disposable PostgreSQL:

```sh
cargo test -p server --locked chat::request::channels::tests -- --ignored
cargo test -p server --locked member_mutations -- --ignored
cargo test -p server --locked scoped_view_revocation_snapshot_and_events -- --ignored
cargo test -p server --locked invite_claim_and_review_contention -- --ignored
cargo test -p server --locked https_cookie_and_authenticated_wss -- --ignored
cargo test -p server --locked spec006_e2e_tests -- --ignored
cargo test -p server --locked spec007_e2e_tests -- --ignored
```

Use [desktop/README.md](../../desktop/README.md) to build the native packages. In the installed Linux client, authenticate to the disposable owner account, open Community settings, inspect the roster and queue, create and dismiss a link, confirm revocation, verify list removal and return to chat. Verify the corresponding database revocation. For macOS, launch a temporary copy of the unsigned app.

The disposable HTTPS servers and PostgreSQL cluster were stopped and temporary database and TLS fixtures removed. No package binaries, screenshots, database fixtures or credentials are tracked.
