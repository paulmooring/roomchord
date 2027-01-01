# Accessibility, resilience and desktop integration validation

## 2027-01-01 · Implementation and verification

Baseline 74ef640 (Spec 018). The implementation commit contains this record. Final Linux package Squelch_0.1.0_aarch64.AppImage (94.77 MiB), SHA-256 9c34c7e36b145b18aad27a92445ba0acd5f1f0c2905d50402ce118a27dad6d7a.

### Regression fixes

- Desktop dialogs retain keyboard focus within their active modal, return focus to the invoking control or a logical workspace control, and guard obsolete editor callbacks. An editable message focuses its textarea; cancel and delete return focus to an available message action or tombstone. Thread focus restoration respects a newer focus choice while the view settles.
- Conversation panes and timelines expose named regions. The scrollable timeline is keyboard-focusable and the skip control reaches the active conversation or thread. Community section navigation focuses the target heading before scrolling.
- History is a named list with separate concise status announcements for appended messages and changed delivery states. Prepending older history does not replay the log through a live region. History failure and retry preserve the saved anchor. The unknown-delivery and group-leave actions use Graphite confirmations with guarded submission.
- Native Tauri page-zoom hotkeys are enabled with the specific set-webview-zoom permission. Ctrl/Cmd plus or equals increases zoom, minus decreases it and zero resets it. The production CSP remains identical to the baseline.
- Long account identities are ellipsized in the account button with the full identity available in Account settings. Long content wraps where needed. Checkbox accents, stronger contrast preference tokens, forced-color system colors, contained focus outlines and reduced-motion rules support the existing Graphite system.

### Platform matrix

| Platform | Version / environment | Steps and observed evidence | Open coverage |
| --- | --- | --- | --- |
| Chromium on macOS | Playwright Chromium 161.0.8219.4; actual HTTPS Chromium channel 161.0.8219.4 | Production UI through both mock protocol and native IPC fixtures. Keyboard onboarding, message-history region, skip navigation, edit/cancel, delete dialog focus trap and tombstone, recipient picker, scoped role selection and permission loss, compact thread close, status/alert behavior, resize and zoom-pressure checks. Forced-colors emulation, reduced-motion media query, local asset requests and contrast assertions passed. | Actual OS high-contrast theme and native IME engine remain unverified. |
| WebKit on macOS | Playwright WebKit 27.2 | The same keyboard journey passed using the platform full-keyboard Option+Tab traversal and native-select typeahead. All named regions, confirmation paths, layout and reduced-motion observations passed. Actual WSS routing is exercised separately in native Rust and Chromium. | Browser-engine emulation of layout and IPC; installed WKWebView requires its own interactive checks. |
| Linux X11 installed AppImage | ARM64 Debian bookworm container, WebKitGTK 2.50.6, Xvfb 21.1.7, GNOME Keyring 42.1, Orca 43.1 | Actual installed package, trusted HTTPS, owner login, 1100 × 800 resized to 800 × 600. Native zoom hotkeys increased the account button's measured physical height from 42 to 83 pixels, Account settings remained accessible, Escape closed it and Ctrl+0 restored normal zoom. Keyboard selection and clipboard copy/paste worked and a keyboard send persisted exactly once. AT-SPI exposed the named controls. Orca ran with debug output containing 12 speech-output events and 85 account/device label events in the qualification run. Isolated Secret Service round-trip, application close/reopen with restored session, current-device logout and origin-only configuration all passed. | No audible speech capture or physical x86-64 desktop. Real non-Latin IME and platform-specific high-contrast theme need manual qualification. |
| Linux Wayland installed AppImage | Same Debian ARM64/WebKitGTK runtime, Weston 10.0.1 headless compositor, real Wayland protocol with 1100 × 800 output | GDK_BACKEND=wayland with no DISPLAY. Verified the isolated Secret Service collection, prepared a disposable HTTPS session in the correct OS credential entry, launched the installed app into the workspace, used actual AT-SPI actions to open/close Account settings and select Projects and General, closed/reopened with the saved token and signed out. | The headless compositor lacks a keyboard injection path; interactive Wayland onboarding, keyboard zoom, clipboard, IME and Orca speech require a physical graphical login. Fedora x86-64/KDE physical-Wayland release qualification remains open. |
| macOS installed WKWebView app | macOS 27.3.1 arm64, unsigned local app | Both baseline and candidate native windows appeared. Local Keychain probe set, read, deleted and confirmed removal of a disposable credential. Native Rust established actual WSS on a trusted WSS-only proxy, synchronized and sent a message. An independently untrusted TLS endpoint was rejected as tls_failure. | AXIsProcessTrusted returned false and the computer-use helper failed to start. Interactive WKWebView navigation, physical native zoom, VoiceOver, IME and saved-app-session close/reopen require a permitted local accessibility surface. macOS remains an unsigned local development build. |

The three target window sizes (1440 × 900, 1100 × 800 and 800 × 600) and 400 × 300 CSS layout pressure with 24px root text were rendered in both engines. The 400 × 300 viewport represents approximate 200% reflow under additional enlarged text; the X11 native zoom observation above is the actual 200% desktop measurement. Vertical scrolling keeps small-window inputs and actions accessible. Visual review exposed the extreme account-name wrap, which was corrected using a constrained ellipsis in the account button. The full identity remains in the account dialog.

Author-palette contrast ratios from the rendered tokens were body on surface 13.34:1, muted on surface 6.89:1, accent on selection 8.50:1, primary text on accent 10.40:1, input/control edge on raised surface 3.04:1. Each checked pair reaches its normal text or essential control threshold.

### Resilience and security evidence

| Check | Result |
| --- | --- |
| Forced real WSS fallback | Full expanded slice5-browser.mjs multi-account community, invitation, role and scope journey passed with WebTransport disabled through the test page and an actual WSS handshake observed. An initial run using Chromium QUIC switches still negotiated WebTransport and completed the behavioral assertions. The explicit engine API override reliably exercises the WSS path. The native macOS transport probe separately established WebSocket through a Caddy HTTP/1–2-only trusted HTTPS reverse proxy, synchronized, sent and received a message. |
| Certificate failure | Native onboarding_live_health_classification passed against a real trusted HTTPS endpoint and an untrusted loopback TLS listener; Chromium and WebKit both refused the self-signed certificate. No TLS validation exception was configured. |
| Interruption and restart | web/tests/spec019-resilience-browser.mjs connected three browser sessions over real WSS, withheld the committed message acknowledgment and event, stopped the owned disposable server and restarted against the same database. Exactly one message persisted and the pending delivery reconciled. A second session retained its unsent draft. A third session revoked while the server was offline returned to login without restored private content. |
| Shared state matrix | All earlier mock browser/native IPC regressions (Specs 006, 007 and 012–018) passed. The 015 native timeline test now checks history failure, explicit retry, anchor preservation, quiet prepend, appended-message announcement, independent drafts, synthetic composition event, failed submission, guarded retry and access removal. Real 015 125-message history journey and real 016 four-account private conversation journey passed, including the Graphite leave confirmation. The 014/017/018 tests cover TLS/reachability, memory-only keyring mode, auth/permission loss, direct invitations and device reset/revocation. |
| Security and assets | web/tests/spec019-security.mjs passed against the locked production build. It checks the unchanged CSP, the exact event and zoom permissions, localized asset paths and absence of fixture controls/credential markers. The keyboard tests observed only local asset requests. No development shortcut, raw auth response or credential logging was added. |
| Rust and build | Locked npm ci, production WASM/TypeScript/Vite build, Rust workspace fmt/check/test, all-target Clippy, WASM-target check, standalone desktop fmt/test/Clippy all passed. 62 core and 25 standalone desktop library tests passed. Disposable PostgreSQL tests for request deduplication, cancellation after commit and missed-notification periodic revocation passed. Native Keychain, native fallback and bad-TLS probes passed separately. |

### Matched performance

The production synthetic native IPC bridge fixture uses two channels, 1,000 representative message rows, a 100-message append and 20 alternating channel switches. Both engines ran on the same machine at 1100 × 800 with baseline and candidate production assets. Times include the test harness and browser scheduling. A scroll sample comprises 40 requestAnimationFrame steps. The reported window scroll/resize listener count remained constant after all switches. These measurements include the long-label layout improvement. The final delayed-thread-focus fix was subsequently qualified on both engines and does not run in this benchmark.

| Engine / metric | Spec 018 baseline | Spec 019 candidate |
| --- | ---: | ---: |
| WebKit workspace startup | 68 ms | 55 ms |
| WebKit 1,000 rows | 123 ms | 123 ms |
| WebKit scroll p95 / max | 7 / 11 ms | 7 / 14 ms |
| WebKit 100-message burst | 60 ms | 63 ms |
| WebKit 20 switches | 3,853 ms | 3,981 ms |
| Chromium workspace startup | 34 ms | 31 ms |
| Chromium 1,000 rows | 68 ms | 62 ms |
| Chromium scroll p95 / max | 18 / 19 ms | 18 / 19 ms |
| Chromium 100-message burst | 51 ms | 52 ms |
| Chromium 20 switches | 3,566 ms | 3,430 ms |
| Window scroll/resize listeners, both engines | 2 before and after | 2 before and after |

These samples do not establish a repeatable large-timeline rendering regression or listener growth. A delayed thread-focus restoration was found during repeated viewport changes and fixed; the keyboard and existing workspace/private-thread regressions subsequently passed in both engines. No virtualization adapter was warranted by the observed scrolling or burst measurements.

Native idle samples use fresh signed-out startup, ten seconds after a three-second settling period, and the visible process tree. Startup measures first observed window rather than network authentication. macOS helpers launched through XPC may fall outside the sampled PID tree.

| Native sample | Baseline | Candidate |
| --- | ---: | ---: |
| macOS first window, paired run | 391 ms | 704 ms |
| macOS sampled tree RSS | 106.9 MiB | 108.1 MiB |
| macOS idle CPU as % of one core | 0.5% | 0.3% |
| Linux X11 first window | 104 ms | 106 ms |
| Linux X11 process-tree RSS | 426.0 MiB | 427.1 MiB |
| Linux X11 idle CPU as % of one core | 0.0% | 0.0% |

An earlier macOS pair was 758/809 ms, 102.3/107.5 MiB RSS and 0.5/0.6% CPU. The last package rebuild after the focus race fix measured 808 ms, 103.5 MiB and 0.4% CPU. Launch timing fluctuated between trials and all measured starts remained below the proposed two-second target. The final Linux paired measurement was 108/104 ms, 425.9/427.0 MiB RSS, 244.2/248.4 MiB proportional set size (PSS), and 0.0/0.0% of one core idle CPU across three observed processes. PSS accounts proportionally for shared WebKitGTK pages; even this measurement exceeds the proposed 200 MB idle ambition. The baseline has the same resource gap and the observed change across the paired samples is small. Physical target resource qualification and investigation of WebKitGTK idle memory remain open for the alpha gate.

### Reproduction

Use the shared checks in [Spec 011](../011-desktop-alpha-experience/#implementation-checks). Build the locked frontend, then start a Vite preview on 127.0.0.1:4173. For all tests with engine selection, set SQUELCH_TEST_ENGINE=chromium or webkit. SQUELCH_TEST_SCREENSHOT_DIR optionally writes screenshots of the test fixture to a local temporary directory.

```sh
node web/tests/spec019-security.mjs
SQUELCH_TEST_ENGINE=chromium node web/tests/spec019-accessibility.mjs
SQUELCH_TEST_ENGINE=webkit node web/tests/spec019-accessibility.mjs
node web/tests/spec015-timeline-native.mjs
```

For forced WSS use a disposable owner and three signup codes as in [Spec 017](../017-community-administration/VALIDATION.md), setting SQUELCH_TEST_WSS=1 before running slice5-browser.mjs. The native transport probe uses a trusted HTTPS reverse proxy configured for h1/h2 only (Caddy with explicit TLS and redirects disabled) and a freshly issued native bearer token supplied through SQUELCH_PROBE_TOKEN; run cargo test --manifest-path desktop/src-tauri/Cargo.toml --locked live_transport_probe -- --ignored --nocapture. Use a separate deliberately untrusted loopback TLS listener for onboarding_live_health_classification, setting SQUELCH_TEST_BAD_TLS_ORIGIN. Confirm that Chromium and WebKit also refuse the invalid certificate without ignore-HTTPS-errors settings.

For the restart test, bootstrap a fresh disposable database and owner, configure the server through DATABASE_URL, CHAT_ORIGIN, LISTEN_ADDR, TLS_CERT_PATH, TLS_KEY_PATH and WEB_DIST_DIR, and supply SQUELCH_TEST_ORIGIN, SQUELCH_TEST_OWNER, SQUELCH_TEST_PASSWORD and SQUELCH_TEST_DISPOSABLE=1. The test owns the server process, deliberately interrupts it and temporarily revokes a fixture session offline. If needed, specify the psql binary using SQUELCH_TEST_PSQL.

```sh
node web/tests/spec019-resilience-browser.mjs
```

For performance, preserve the production assets of baseline 74ef640 in a temporary directory and host them on 127.0.0.1:4174. Run spec019-performance.mjs twice per engine with SQUELCH_TEST_ORIGIN set to baseline and candidate preview URLs. For native measurements build both packages with the same toolchain using the [desktop build instructions](../../desktop/README.md), start from a disposable signed-out configuration and use the process-tree script and platform window probe:

```sh
swiftc desktop/scripts/macos-window-probe.swift -o /tmp/squelch-window-probe
python3 desktop/scripts/measure-app-startup.py /path/to/Squelch.app/Contents/MacOS/squelch-desktop --window-probe /tmp/squelch-window-probe
```

On Linux, extract each AppImage and run the same script under Xvfb with a window probe that calls xdotool search --onlyvisible --pid "$1" --name '^Squelch$'. Keep separate temporary home/config directories. To qualify Secret Service, start a D-Bus session with isolated HOME and XDG directories, unlock a disposable GNOME Keyring login collection and set its default alias. Confirm a probe round trip, authenticate the app and reopen it within the same bus/config. On X11 set the physical window to 800 × 600, press Ctrl+= five times and measure the account button, exercise Escape and Ctrl+0, then use Ctrl+A/C/V and Enter in the composer. Start Orca after login and inspect its debug speech-output events for the account navigation. Confirm the message was persisted exactly once. On headless Wayland start Weston with its own runtime socket and GDK_BACKEND=wayland. Use an isolated Secret Service item with service=squelch, username set to the disposable instance origin and target=default, plus origin-only configuration. Launch, verify the authorized workspace via AT-SPI, select channels, open/close Account settings, reopen and sign out. Never print the disposable token when provisioning the isolated service.

The disposable HTTPS processes and PostgreSQL cluster were stopped, database and TLS fixtures removed, and temporary baseline packages discarded. No package binaries, screenshots, production data, credentials or database fixtures are tracked.
