# Onboarding and session recovery validation

## 2027-01-01 · Implementation and verification

Baseline a04f37b (Spec 013). Environment was macOS 27.3.1 arm64, Node 26.15.1, npm 11.21.3, Rust 1.100.1, Chromium 161, Playwright WebKit, disposable PostgreSQL 15 and publicly trusted HTTPS. Linux packages were built for aarch64 inside Debian bookworm. The implementation commit contains this record.

### Scope

The native bootstrap, confirmed destination, account modes and browser cookie bootstrap now have separate Graphite onboarding components. The brand lockup and waveform use the existing local assets. Authentication presents the normalized origin, and the native invitation link requires explicit confirmation before a health check. Raw tokens require a configured origin. Both entry points clear submitted passwords and codes. Native invite acceptance has its own origin-bound IPC command; generic native membership IPC remains available for existing authorized community and incoming invitation actions.

Rust owns credential storage and session lifecycle. Authentication and link acceptance expose narrowly scoped outcomes. Native TLS failures are fatal and retain the HTTPS requirement; reachability failures retain the credential and schedule retries. Logout distinguishes local credential cleanup and server revocation. Ephemeral mode is visible at sign-in and in the account strip. The browser uses its existing same-origin cookie; failed logout provides a retry path. Membership, approval and accessible conversation selection remain authoritative in ViewState. The browser WASM module initializes lazily and retries a transient asset fetch, and both clients provide a retry action when the chat client fails to load.

### Acceptance evidence

| Check | Observation |
| --- | --- |
| Locked frontend installation and production build | npm ci, WASM release build, TypeScript and Vite passed. npm audit reported zero vulnerabilities. No new frontend dependency. Final JavaScript 125.68 kB (41.87 kB gzip), CSS 12.02 kB (3.34 kB gzip). |
| Graphite layout | Inspected the sign-in screen in independent WebKit viewports at 1440 × 900, 1100 × 800 and 800 × 600. Instance origin, account modes, form fields, submit and change-instance actions fit at each size. Automated native-flow checks also cover 390 × 700 without horizontal overflow. |
| Native IPC UI regression | web/tests/spec014-onboarding-native.mjs passed. Verified local URL rejection, no probe before confirmation of a full link, no invitation token visible in confirmation, TLS and reachability messages, memory-only login, cleared password, synchronous duplicate-submit guard, bound login and acceptance, pending membership, reconnect without repeating redemption, revoked-session return, cross-origin token rejection, signup-code path and offline logout. Sign-out during outstanding acceptance prevents obsolete feedback from restoring the workspace. |
| Browser recovery regression | web/tests/spec014-onboarding-browser.mjs passed. Initial WASM request deliberately failed and was retried, authorized cookie bootstrap reached the lobby, failed logout removed the workspace and offered retry, confirmed logout and reload returned to sign-in. |
| Live Chromium HTTPS | web/tests/slice5-browser.mjs passed on a disposable owner plus invited and signup-code accounts. WebTransport was observed. Approval, rejection, reload, chat/history, role changes, invalid, expired and revoked invitations, direct invitation response, a rejected account accepting a fresh invitation, immediate registration, login-resumed and cookie deep links, hierarchy, removal/rejoin, ownership transfer, leave and sign-out passed. Earlier runs exposed intermittent chat-client asset initialization failures; making the loader recoverable resolved them, and the complete suite passed on three independent fresh fixtures, including the new actual expiry and rejection/reinvitation assertions. |
| Existing frontend checks | spec006-review-browser.mjs, spec007-read-browser.mjs, both spec012 Graphite regressions and spec013-workspace-native.mjs passed on the production frontend. Existing review, read-state and navigation behavior was retained. |
| Rust checks | Workspace fmt/check/test and all-target Clippy passed with the disposable database; chat-core WASM check passed. Standalone desktop formatting, all 21 default tests and all-target Clippy passed. Three opt-in tests remained separate; both onboarding-specific opt-in tests were run successfully. The new tests verify raw path normalization, origin binding, invite-token validation, nested TLS errors, generic IPC rejection of link redemption/auth paths, and saved-token retention on a refused connection. The existing keyring-write-failure test verifies memory fallback. |
| Real native transport and HTTPS API | Both opt-in desktop tests passed against the disposable instance. onboarding_live_health_classification proved trusted endpoint health and rejected an actual mismatched certificate. An initial run classified the certificate as unreachable because Hyper nested an InvalidData I/O error inside another I/O error; the final recursive typed check returns tls_failure. onboarding_live_connect_recover_and_revoke performed native login, obtained a real connection, exercised transport loss/recovery with the stored credential, remotely revoked the session, and verified the next connection attempt cleared the token without retrying. The server's opt-in https_cookie_and_authenticated_wss integration test also passed, including expired invitation handling. |
| Linux installed application | Built Squelch_0.1.0_aarch64.AppImage and exercised an extracted package through real Tauri IPC on Xvfb/D-Bus. With Secret Service unavailable, pasted an actual invitation URL, confirmed its origin, registered and observed pending approval. Signed out and signed into a returning owner account with real HTTPS, reached #general, and verified the JSON config held only the instance origin. The final package (94.74 MiB, SHA-256 5d7cad34b87bd1dc235871a7a6a91688fc93d1e8b0af0fef5cf6897f38cf4789) was also exercised with an unlocked GNOME Secret Service collection. An intentionally mismatched hostname showed the certificate-specific failure before credentials. Signed in, quit and restarted to restore #general. Paused the disposable server and restarted the app; the workspace remained disconnected without discarding the credential. Resumed the server and reconnected to #general. Revoked the test account’s saved session while the app was closed; reopening returned to sign-in. Signed in again, signed out, restarted and verified the saved credential was removed. Initial accessibility harness attempts needed to account for WebKit status text and the final pressed mode buttons; the complete final sequence exited zero. The final package was also run in a separate session without Secret Service. It displayed the memory-only sign-in control, connected over HTTPS, and returned to sign-in after quitting and restarting with the configured origin retained. |
| macOS | Built and copied the unsigned debug Squelch.app using the macOS overlay; the copied application remained running for eight seconds before being deliberately stopped. Full interactive macOS accessibility and Keychain lifecycle checks remain subject to the host authorization limitation recorded in Spec 012. |

### Reproduction

From the repository root run:

```sh
npm ci --prefix web
npm --prefix web run build
cargo fmt --all -- --check
cargo check --workspace --locked
DATABASE_URL=<disposable-postgresql-url> cargo test --workspace --locked
cargo check -p chat-core --target wasm32-unknown-unknown --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo fmt --manifest-path desktop/src-tauri/Cargo.toml -- --check
cargo test --manifest-path desktop/src-tauri/Cargo.toml --locked --lib
cargo clippy --manifest-path desktop/src-tauri/Cargo.toml --locked --all-targets -- -D warnings
```

Start Vite preview in web/ on 127.0.0.1:4173 and run the seven UI scripts listed above using node from the repository root. For the live browser journey use a newly bootstrapped disposable HTTPS server with a fresh owner and three single-use signup codes, supply SQUELCH_TEST_ORIGIN, SQUELCH_TEST_OWNER, SQUELCH_TEST_PASSWORD and SQUELCH_TEST_SIGNUP_CODES, then run `node web/tests/slice5-browser.mjs`. Normal transport negotiation is the default.

Run the opt-in native controller checks against the same kind of disposable HTTPS instance. Set SQUELCH_TEST_ORIGIN and SQUELCH_TEST_BAD_TLS_ORIGIN (an invalid certificate fixture such as the instance's direct IP with a DNS-only certificate), then run:

```sh
cargo test --manifest-path desktop/src-tauri/Cargo.toml --locked onboarding_live_health_classification -- --ignored
```

With disposable owner credentials in SQUELCH_TEST_OWNER and SQUELCH_TEST_PASSWORD, run:

```sh
cargo test --manifest-path desktop/src-tauri/Cargo.toml --locked onboarding_live_connect_recover_and_revoke -- --ignored
DATABASE_URL=<disposable-postgresql-url> cargo test -p server --locked https_cookie_and_authenticated_wss -- --ignored
```

Package and run using [desktop/README.md](../../desktop/README.md). In an isolated Linux graphical session without Secret Service, paste a valid invitation link, confirm the shown origin, complete registration, observe pending approval, sign out and sign into a different disposable account. Inspect config.json for the origin only. In a separate session with an unlocked Secret Service collection, sign in, quit and reopen to check credential restoration.

The desktop and browser recovery tests use only test fixture credentials. The disposable HTTPS servers and PostgreSQL cluster were stopped. The temporary database, private key, certificate, signup codes, invitation links and disposable account fixture were removed. No package artifacts or fixture secrets are tracked. Browser errors can obscure the distinction between TLS and reachability because browsers limit fetch error details; native typed certificate failures have separate evidence. Full platform qualification remains in Specs 019 and 020.
