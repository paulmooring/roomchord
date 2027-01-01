# Direct messages and threads validation

## 2027-01-01 · Implementation and verification

Baseline ee59055 (Spec 015). macOS 27.3.1 arm64, Node 26.15.1, npm 11.21.3, Rust 1.100.1, Chromium 161, Playwright WebKit, disposable PostgreSQL 15 and publicly trusted HTTPS. Linux packaging used Debian bookworm ARM64. The implementation commit contains this record.

### Implementation

The Graphite recipient picker filters the already-authorized ViewState.users in memory. It supports known account IDs and locally entered exact usernames, excludes the acting account and existing group participants from selection, identifies invalid and duplicate typed names, and leaves cross-target identity resolution to the server. No account directory endpoint was added. The server advertises its configured group participant cap in the version-2 Welcome limits; the additive field defaults to 16 when missing. The picker counts the acting account, shows the applicable capacity, rejects over-cap submissions locally, and uses server outcomes for resolution and membership changes. Add member is a single-target patch and rename changes only the name. Leave uses explicit confirmation.

Both client bridges share Rust outcome and navigation state. A successful DM or group creation resolves its conversation ID only after authorization in a snapshot or event. Existing pairs open the same conversation. A newer explicit navigation cancels an obsolete pending destination. Thread creation resolves the unique authorized thread for the parent message when its event or conflict response arrives, including events before replies. A definitive rate-limited recipient operation returns actionable retry timing and releases its form. Reconnect/status handling retains the existing uncertainty rules for previously handed-off requests.

Thread creation replaces the browser prompt with a Graphite form attached to the eligible parent message. Existing thread chips show the authoritative reply and unread counts. A deleted parent renders a tombstone and an unavailable parent is named accordingly. Thread composers and histories reuse Spec 015 memory, including purge on loss of authorized access. At the compact breakpoint the main timeline is hidden/inert and Back closes the thread, restoring focus to the source chip when available and to the parent heading otherwise. Archive controls follow the Rust permission and parent-archive flags. No last-reply timestamp is fabricated.

### Acceptance evidence

| Check | Observation |
| --- | --- |
| Locked frontend build | npm ci, WASM release, TypeScript and Vite passed. No new frontend dependency. Final JS 138.71 kB (45.73 kB gzip), CSS 14.81 kB (3.90 kB gzip). |
| Recipient and responsive thread regression | web/tests/spec016-private-native.mjs passed production UI through mock Tauri IPC. Checked self and unknown target errors, exact target_account_id/username payload, named group and cap+1 prevention, exclusion of existing participants, live participant cap, confirmed group leave, two threads with independent drafts, parent history prepend with a thread draft open, exact archive command, and focus restore in compact navigation. All three target viewport modal bounds and primary-action visibility passed. No page errors. |
| Actual HTTPS four-account browser journey | web/tests/spec016-private-browser.mjs passed on a fresh server with GROUP_DM_MAX_PARTICIPANTS=3. A disposable owner plus three code-signup accounts verified self, unknown, duplicate and over-cap handling, opening the same pair from either account, private live messages, simultaneous creation of the same parent thread (both clients resolve one thread), independent thread drafts, reconnect, reply arrival, deleted parent in both clients, archive/unarchive convergence, compact Back/focus, concurrent additions competing for the last group slot, named and unnamed groups, rename, group reply, leave and re-add with the prior draft purged, and channel parent archive/unarchive disabling replies. An earlier expanded run reached successful parent archive but the test's exact navigation-button name no longer matched the added Archived badge; used the stable title for the final passing run. |
| Existing client regressions | spec006-review-browser, spec007-read-browser, both spec012 Graphite tests, spec013-workspace-native, both spec014 onboarding tests, spec015-timeline-native and spec016-private-native passed. Covered timeline, short and tall compact replies, independent read markers, modal occlusion, permission loss and existing workspace behavior retained. An intermittent compact-thread geometry assertion ran before focus/layout settled. The test now waits for the same visible-bottom condition without weakening it; three diagnostic repeats and the final nine-suite run passed. |
| Existing real HTTPS membership journey | The unmodified slice5-browser.mjs passed approval, reload, messaging, history, invitation expiry/revocation, rejoin, roles, ownership transfer, leave and sign-out, negotiating WebTransport. |
| Rust shared projection | Locked workspace fmt/check/test, WASM-target check and all-target Clippy passed against disposable PostgreSQL. 62 core tests passed, including authorized navigation waiting for participant state, explicit navigation preventing stale reply selection, event-before-conflict thread creation, old Welcome fallback to 16, and definite rate-limit resolution. Standalone desktop 21 library tests and all-target Clippy passed. |
| Server private conversation and threads | All 5 opt-in dms::tests passed, covering pair/access, group lifecycle, validation/lowered cap, shared lookup rate limits and uncertain completion. All 4 threads_messages::tests passed, covering channel, DM and group threads with uniqueness/edit/delete/archive/access and fresh history. All 10 Spec 007 opt-in WSS/WebTransport read-state tests passed, including thread rollup, cross-device marks, revocation and monotonicity. |
| Visual review | Inspected the picker at 1440 × 900, 1100 × 800 and 800 × 600. The initial review exposed the action below the fold in a compact dialog. The final form scrolls its fields, retains legible known-recipient rows and keeps capacity, error feedback and primary action visible in the footer. |
| Installed Linux and browser convergence | Built the final Squelch_0.1.0_aarch64.AppImage (94.76 MiB, SHA-256 24662e2d1b5642cc35675535cde3e924a70c909077dab988c23e461f28adc45a) and ran it in an isolated bookworm graphical/runtime container with Xvfb and temporary D-Bus/config, verifying the packaged icon. Through actual native IPC, logged into the original four-account HTTPS fixture and opened the existing browser-created 1:1 DM using the exact username. Loaded its existing private history, sent a unique parent message, created a thread and sent its reply from the thread composer using Enter. Verified exactly one persisted parent, thread and reply. A separate real browser session opened the same pair and native-created thread and observed its reply count of one and reply content. First accessibility harness attempts failed to focus the exact-username field and selected the parent Send button instead of the thread composer; using focused keyboard events and Enter in the correct composer resolved both, and the final package sequence exited zero. |
| macOS | Built the unsigned debug app using the macOS overlay and copied it to a temporary installation. The process remained running for eight seconds and was deliberately stopped. Full interactive macOS and native assistive-technology qualification remains in Specs 019–020. |

### Reproduction

Use the [shared checks](../011-desktop-alpha-experience/#implementation-checks). Start a production frontend preview in web/ on 127.0.0.1:4173. Run the nine UI regression scripts listed above with node from the repository root.

Create a fresh disposable PostgreSQL database and bootstrap one owner and three single-use signup codes. Configure the HTTPS server with `GROUP_DM_MAX_PARTICIPANTS=3`, trusted TLS and the built web/dist directory. Supply SQUELCH_TEST_ORIGIN, SQUELCH_TEST_OWNER, SQUELCH_TEST_PASSWORD and comma-separated SQUELCH_TEST_SIGNUP_CODES, then run:

```sh
node web/tests/spec016-private-browser.mjs
```

The suite creates its own disposable usernames and uses separate browser contexts. For the prior membership regression, use another fresh owner and three signup codes and run `node web/tests/slice5-browser.mjs`.

Run the isolated server integration coverage using the disposable PostgreSQL URL:

```sh
cargo test -p server --locked chat::request::dms::tests -- --ignored
cargo test -p server --locked chat::request::threads_messages::tests -- --ignored
cargo test -p server --locked spec007_e2e_tests -- --ignored
```

Use [desktop/README.md](../../desktop/README.md) to build native packages. Verify the installed native client against the same disposable HTTPS account and a recipient whose private conversation was previously created in the browser. Open the pair by exact username, inspect the existing private history, create a thread on a new sent message, send a reply and verify the browser sees that thread and message.

The temporary HTTPS servers and PostgreSQL cluster were stopped and the disposable database, certificate/key, signup codes and account fixture removed. No package binaries, screenshots, database fixture or credentials are tracked.
