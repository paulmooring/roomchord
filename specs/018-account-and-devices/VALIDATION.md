# Account settings and device security validation

## 2027-01-01 · Implementation and verification

Baseline fcf75b1 (Spec 017). The implementation commit contains this record. Validation used macOS 27.3.1 arm64, Node 26.15.1, Rust 1.100.1, Chromium 161, Playwright WebKit, PostgreSQL 15 and trusted HTTPS. Linux used Debian bookworm ARM64.

### Implementation

The workspace account control opens a Graphite account and device dialog with active identity, normalized instance origin, connection state, memory-only storage notice, reconnect, change instance and sign out. Confirmations for account transitions explicitly describe the loss of local drafts. Reconnect closes the dialog and retains conversation memory. Account changes clear the dialog, and synchronization or generation changes dispose the private device list before fetching a new authorized list.

The native controller exposes dedicated list_sessions, revoke_session and reset_password commands. Each binds the request to the configured origin. Revocation accepts a parsed UUID, checks the current authenticated device list and rejects current-session removal through that command. The current device uses the existing logout lifecycle. The controller deserializes and projects only permitted device metadata before sending the IPC reply. The generic native community API allowlist remains restricted. The browser requests the same session routes with same-origin cookies and projects the same fields. The current device indicator comes from current_session_id. The list handles missing labels and dates, refreshes after revocation, reconciles already-unavailable devices, clears on authorization errors and discards stale or aborted replies. The controller emits session loss for a device API 401 even if the initiating view has been disposed.

The reset form is available to signed-out users on the configured instance. It accepts username, operator code and new password, clears secret fields on submission or mode exit, returns to login on success and explains that all devices must authenticate again. The native command forwards only those fields, sends the request without local authentication credentials, and clears cached session state and credentials on success. Invalid, expired and reused codes have the same recovery guidance. Existing throttling and logout/keyring recovery messages remain available.

### Acceptance evidence

| Check | Observation |
| --- | --- |
| Locked frontend | npm ci, WASM release generation, TypeScript and Vite passed. Production JS 157.62 kB (50.89 kB gzip), CSS 17.99 kB (4.44 kB gzip). The frontend has no new dependencies; the standalone desktop crate declares its already-locked UUID dependency. |
| Real cross-device revocation | web/tests/spec018-account-browser.mjs and the ignored desktop controller device_security_live test ran concurrently against real HTTPS with a browser and two independently authenticated native Rust controllers, each with its own ephemeral test store and real realtime transport. The browser listed both native devices and identified its own current session, then confirmed revocation of Desktop A. The controller received session loss and confirmed its credential was cleared. Desktop B listed only its own account's remaining sessions, rejected direct current-session removal, revoked the browser, reconciled a second revoke as 404 and retained its own credential. The browser returned to sign-in. A separate browser account saw only its own session, and both accounts' cross-target DELETE attempts returned 404. |
| Password reset and draft loss | The same real journey exercised expired, invalid and reused operator codes, the identical error for an unknown account, successful reset and a simultaneous old-password login. The stale browser and any session created by the competing login could not obtain a connect ticket. Desktop B received real session loss and discarded its cached credential. The old password failed and the new password worked. Canceling current-device logout preserved an unsent draft, confirming logout cleared it across subsequent login, and the separate account remained authorized. |
| Device and reset UI | web/tests/spec018-account-native.mjs passed using production UI through mocked Tauri IPC. Verified current-session marking by ID, missing label/date fallback, PostgreSQL timestamp formatting, keyboard revoke and cancel, 404 reconciliation and refresh, 403 hiding, delayed result discarded across account change, 401 list refresh causing session loss, keyring cleanup and interrupted logout feedback, cleared code/password fields on submit and mode exit, invalid-code/throttled/successful reset states, and no page errors. |
| Visual review | Inspected the rendered account dialog at 1440 × 900, 1100 × 800 and 800 × 600. The account and device cards share Graphite controls and typography. Small windows retain a scrolling device list with the Back action visible. Keyboard confirmation remained operable with 24px root text. |
| Native validation and redaction | Standalone Tauri library tests passed (25 ordinary tests and one opt-in real device-security test). Added fake-store coverage for origin mismatch, invalid IDs, generic auth endpoint denial, exact reset fields, omitted unknown metadata including token/account fields, interrupted logout with an undeletable stored credential, and session-loss emission when a 401 reply was discarded. All-target standalone Clippy passed. |
| Rust and server | Workspace fmt/check/test, all-target Clippy and WASM-target check passed (62 core tests). The disposable PostgreSQL opt-in listener_revokes_established_connection and wt_missed_notify_sweep tests passed. The latter omits the notification and verifies periodic revalidation closed the live WebTransport session within its 30-second sweep. The actual HTTPS authenticated WSS/cookie test also passed. |
| Prior browser and native regressions | spec006-review-browser, spec007-read-browser, both spec012 Graphite suites, spec013-workspace-native, both spec014 onboarding tests, spec015-timeline-native, spec016-private-native and spec017-administration-native passed. The real slice5-browser journey passed over WebTransport, including community ownership and scoped channel changes. Real spec015-timeline-browser passed with 125 seeded messages, and spec016-private-browser passed with group cap 3 and separate account contexts. |
| Installed Linux application | Built Squelch_0.1.0_aarch64.AppImage (94.77 MiB, SHA-256 185395d46fc7b90572fb6c0668da4171b1e999171db02484342e6623d3e485d0). The isolated Debian graphical/runtime container used Xvfb, temporary configuration, D-Bus and the real HTTPS fixture. The packaged icon matched the reference. The app accepted a genuine operator reset code, set a new password, returned to sign-in, authenticated with that password, opened the account device list, confirmed revoke of a separate browser-class session and returned to conversations. The database verified the exact additional revoked session. An initial accessibility harness attempted to select Reset password as a push button; activating the native toggle control resolved it. The coordinated multi-device test used real native controllers with two independent stores; installed GUI validation separately covered device management and recovery. |
| macOS | The final unsigned debug Squelch.app was rebuilt with the macOS overlay, copied into a temporary installation and launched for eight seconds. The process remained running until deliberately stopped. Full interactive macOS and assistive-technology qualification remains in Specs 019–020. |

### Reproduction

Follow the [shared implementation checks](../011-desktop-alpha-experience/#implementation-checks). Start Vite preview on 127.0.0.1:4173 after the locked frontend build. Run:

```sh
node web/tests/spec018-account-native.mjs
cargo test --manifest-path desktop/src-tauri/Cargo.toml --locked
```

For the live device journey use a fresh disposable PostgreSQL database with an owner, one single-use signup code, an expired reset code and a valid reset code belonging to that owner. Issue reset codes before creating the test device sessions because the operator CLI revokes existing sessions when issuing a code. Simulate the expired code in the isolated fixture by setting its expires_at to a past date and leaving used_at null. Serve the built web/dist over trusted HTTPS.

Supply SQUELCH_TEST_ORIGIN, SQUELCH_TEST_OWNER, SQUELCH_TEST_PASSWORD, SQUELCH_TEST_NEW_PASSWORD, SQUELCH_TEST_SIGNUP_CODE, SQUELCH_TEST_RESET_CODE and SQUELCH_TEST_EXPIRED_CODE. Run the native test first and start the browser journey once both native devices have authenticated:

```sh
cargo test --manifest-path desktop/src-tauri/Cargo.toml --locked device_security_live -- --ignored
node web/tests/spec018-account-browser.mjs
```

Run these in separate terminals against the same disposable instance. The tests coordinate through the actual server device list and realtime revocation. For the isolated server integration tests:

```sh
cargo test -p server --locked listener_revokes_established_connection -- --ignored
cargo test -p server --locked wt_missed_notify_sweep -- --ignored
cargo test -p server --locked https_cookie_and_authenticated_wss -- --ignored
```

Use the earlier Specs 015–017 validation records to recreate their disposable browser regression fixtures. Use [desktop/README.md](../../desktop/README.md) to build native packages. In the installed Linux client, use a new operator code to reset the disposable owner's password, authenticate, create a second browser-class session, revoke it in Account settings and verify its database revocation.

The disposable HTTPS servers and PostgreSQL cluster were stopped and the database, TLS and credential fixtures removed. No package binaries, screenshots, production data, database fixtures or credentials are tracked.
