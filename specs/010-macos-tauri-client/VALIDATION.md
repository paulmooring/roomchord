# Spec 010 validation

## S2 — local installed app and credential qualification (2026-12-31)

Host: macOS 27.3.1 (26C91), arm64; Rust 1.100.1, Tauri CLI 2.13.1, Node 26.15.1 and npm 11.21.3. Baseline commit `85aed71` (S1), with S2 changes in the worktree. Release-profile local unsigned bundle, version 0.1.0, installed at `/Applications/roomchord.app`. Public S3/S4 remain deferred.

### Config and automated checks

The pure resolver uses `BaseDirs::config_dir()` on macOS and preserves the Linux absolute-XDG, relative-XDG-ignore and home fallback rules. Both platform branches are covered by four new host-independent tests. JSON shape, URL validation and atomic same-directory tempfile persistence are unchanged. The first macOS release does not read or migrate the old development profile; re-enter the URL.

| Command (from repository root) | Result |
| --- | --- |
| `cargo test --manifest-path desktop/src-tauri/Cargo.toml --locked` | Passed, 17 tests; 3 ignored probes, 0 failures |
| `cargo clippy --manifest-path desktop/src-tauri/Cargo.toml --all-targets --locked -- -D warnings` | Passed |
| `cargo fmt --manifest-path desktop/src-tauri/Cargo.toml --check` | Passed |
| `cargo fmt --all --check` | Passed (root workspace) |
| `npm --prefix web run build` | Passed |
| `git diff --check` | Passed |

Real config probe passed using the compiled library test executable with `--ignored --nocapture config_path_probe`, a 30 s Python subprocess timeout and `XDG_CONFIG_HOME=/tmp/roomchord-s2-unused-xdg`. The equivalent Cargo filter is `cargo test --manifest-path desktop/src-tauri/Cargo.toml --locked config_path_probe -- --ignored --nocapture`.

- Resolved `/Users/pmooring/Library/Application Support/gg.pwm.roomchord/config.json` despite the XDG override.
- No existing config or app directory was present before the probe. The harness supports moving an existing file aside and restoring its original directory permissions after the probe.
- Saved `https://example.com`, verified file mode 0600 and directory mode 0700, loaded the exact URL, cleared it and loaded an empty URL. All passed.
- Probe config, newly created app directory and temporary backup directory were removed. The old development profile was not accessed.

### Login Keychain

Passed the real `SecretServiceStore` lifecycle using service `roomchord`, disposable account `https://keychain-probe.invalid`. The compiled integration test executable was run with `--ignored --nocapture keychain_probe` under a 30 s Python subprocess timeout (equivalent to `cargo test --manifest-path desktop/src-tauri/Cargo.toml --locked --test macos_probes keychain_probe -- --ignored --nocapture`).

| Step | Result |
| --- | --- |
| Set disposable token | PASS |
| Get and compare with written token | PASS |
| Delete item | PASS |
| Get after delete | PASS (None) |

Test finished in 0.03 s; no prompt blocked it. A separate metadata-only `security find-generic-password -s roomchord -a https://keychain-probe.invalid` returned 44 (item not found) before and after. No real token was used or logged. Denial/lock, cross-launch remember, real logout/revocation and Keychain ACL behavior across installed replacements have yet to be exercised.

### Live HTTPS and native transport

Passed HTTPS health, native login and WebSocket message round-trip against a disposable local server. Used the existing PostgreSQL service at `postgres://chat@127.0.0.1:5432/chat` to create isolated probe databases, preserving existing data. Built the server with `CARGO_TARGET_DIR="$(cd ../.. && pwd)/target" cargo build --locked -p server` (reused the main checkout's build cache from the worktree).

Procedure for each attempt:

1. Created a one-day RSA-2048 test root CA and leaf with OpenSSL (`req -x509 -newkey rsa:2048`, `req -new -newkey rsa:2048`, `x509 -req -CA ... -CAkey ... -extfile ...`), with CA basic constraints and certificate-signing usage, leaf SAN `DNS:localhost`, serverAuth extended key usage. Kept private keys in a temporary directory.
2. Used `createdb --maintenance-db=postgres://chat@127.0.0.1:5432/chat <probe-db>`, then `server admin create-owner s2probe --password-stdin` with a randomly generated password. Set `DATABASE_URL=postgres://chat@127.0.0.1:5432/<probe-db>`, `CHAT_ORIGIN=https://localhost:<port>`, `LISTEN_ADDR=127.0.0.1:<port>`, `TLS_CERT_PATH` and `TLS_KEY_PATH` to the generated files and launched the server.
3. `curl -fsS --cacert <ca.pem> https://localhost:<port>/health` passed. POSTed JSON username/password/device_label to `/api/v1/auth/login` with `X-Roomchord-Client: native` and the same explicit CA. Extracted the token in memory without printing it.
4. Temporarily trusted the CA with `security add-trusted-cert -r trustRoot -k ~/Library/Keychains/login.keychain-db <ca.pem>`. Ran the compiled integration test with `--ignored --nocapture live_transport_probe` and `ROOMCHORD_PROBE_URL` / `ROOMCHORD_PROBE_TOKEN` set only for the child process. It calls `FallbackTransport::establish` with a 15 s deadline, feeds the cached welcome and subsequent snapshot frames to `BrowserClient` (establish already sends hello), sends a message using the core hand-off API and checks that the received message appears in its view. The round-trip deadline is 15 s; close has a 3 s deadline.
5. Stopped the server, removed trust with `security remove-trusted-cert <ca.pem>`, removed the certificate with `security delete-certificate -Z <SHA1> ~/Library/Keychains/login.keychain-db`, checked absence with `security find-certificate -a -Z`, dropped the dedicated database with `dropdb --maintenance-db=postgres://chat@127.0.0.1:5432/chat <probe-db>`, and deleted the temporary cert/key directory.

| Attempt | Origin | Result | Cleanup |
| --- | --- | --- | --- |
| 1 | `https://localhost:51355` | WebSocket established; snapshot synchronized; round-trip timed out (18.13 s) due to probe reserializing outbound JSON before the core's exact string hand-off check. | Server stopped; trust and certificate removed; DB `roomchord_s2_e717155316` dropped; temp keys removed. |
| 2 | `https://localhost:51389` | PASS WebSocket establish, snapshot sync and sent message received by BrowserClient (3.14 s). Probe corrected to retain raw JSON, mirroring the controller. | Server stopped; trust and certificate removed; DB `roomchord_s2_a2738a458b` dropped; temp keys removed. |

Both trust add and remove operations returned success. Verified neither CA SHA-1 (`BB63C53F819EA340F6E25CF28FB5F1A77198CFF9`, `C7C4C08633104D5F9E1BE0DB26B693019CF69660`) remained in the login Keychain, neither probe DB remained, and neither TCP port was listening. No production account/session was created or changed. The successful connection was WSS fallback; the reason for WebTransport not connecting was not isolated. Native WebTransport success, restoration after UDP loss and TLS rejection without fallback remain unproven. Subsequent manual GUI authentication and chat workspace entry are recorded below. Curl used the explicit CA for health/login; this does not establish that the desktop controller's separate reqwest trust path accepts a private CA (see DESIGN §8).

### Local rebuild, install and smoke

Ran the S1 commands:

```sh
npm --prefix web run build
(cd desktop && CI=true cargo tauri build --config src-tauri/tauri.macos.conf.json --bundles app,dmg --no-sign -- --locked)
hdiutil verify desktop/src-tauri/target/release/bundle/dmg/roomchord_0.1.0_aarch64.dmg
```

Both builds passed. DMG checksum verification reported VALID (CRC32 2EF42F04). Replaced the local distribution and installed bundles via staged `ditto` copies and copied the DMG into gitignored `desktop/dist/macos/`. The installed executable is Mach-O 64-bit arm64. The executable SHA-256 matches the distribution copy (`b0141d7ef476c02d53e2eceb28cceca7acc0b6a4639994297ebc6e251c046429`).

DMG SHA-256 (`shasum -a 256 desktop/dist/macos/roomchord_0.1.0_aarch64.dmg`):

`e7038355132aaf1219d960608da5ebc15666ac8c4efa7be333a1ab59ffec4880`

### Resource baseline — onboarding/idle scenario

Installed release-profile app, no debugger, no configured instance or connected server, foreground launch in the existing macOS session. The third direct-binary launch survived the 10 s smoke, continued through sampling and was deliberately terminated with SIGTERM at the end (exit -15, zero stdout and stderr bytes). No crash output. The first two launches were also stopped deliberately, with zero output.

Method: Python `time.perf_counter()` immediately before `subprocess.Popen(["/Applications/roomchord.app/Contents/MacOS/roomchord-desktop"])`, poll `ps -p <pid> -o stat=` until a non-zombie process is observed, and verify it is still alive. Two seconds idle before stopping each of the first two runs, two seconds between runs; third run settled 15 s from launch. Process-cold repeats on this boot, no cache flush. Startup figures measure process existence and include the subprocess/ps overhead; interactive onboarding readiness was not measured.

For RSS and CPU, ran `ps -axo pid=,ppid=,rss=,%cpu=,comm=` before each launch and at 11 approximately one-second intervals from 15.12 to 25.97 s on run 3. Counted the main process and its descendants plus new WebKit helper PIDs absent before launch. All three observed helpers were launchd-parented XPC processes (PPID 1), appeared with the app and were gone after exit. This attribution is inferred from PID appearance/disappearance during the isolated app launch. Summed RSS may double-count shared pages. CPU is the mean of sampled summed PS %CPU values in units of one core.

| Metric | Result |
| --- | ---: |
| Launch-to-process-alive run 1 | 0.005145 s |
| Launch-to-process-alive run 2 | 0.006425 s |
| Launch-to-process-alive run 3 | 0.005678 s |
| Median launch-to-process-alive | 0.005678 s |
| Main RSS at 15.12 s (PID 56841) | 102,976 KiB |
| WebKit GPU (PID 56844) | 23,296 KiB |
| WebKit WebContent (PID 56845) | 45,040 KiB |
| WebKit Networking (PID 56846) | 8,288 KiB |
| Total RSS at 15.12 s | 179,600 KiB (175.39 MiB / 183.91 MB) |
| Median total RSS across samples | 175.23 MiB |
| Mean summed idle CPU across 11 samples | 0.073% |
| Idle CPU range | 0.0–0.1% |

Raw process-tree totals:

| Elapsed (s) | RSS (KiB) | CPU (%) |
| ---: | ---: | ---: |
| 15.12 | 179600 | 0.1 |
| 16.21 | 179600 | 0.0 |
| 17.28 | 179568 | 0.1 |
| 18.34 | 179488 | 0.1 |
| 19.41 | 179392 | 0.1 |
| 20.48 | 179376 | 0.1 |
| 21.61 | 179440 | 0.1 |
| 22.69 | 179440 | 0.0 |
| 23.76 | 179440 | 0.1 |
| 24.90 | 179440 | 0.1 |
| 25.97 | 179424 | 0.0 |

These preliminary onboarding/idle memory and CPU observations are below the proposed 200 MB and 1% targets in the architecture document. The proposed 2 s interactive startup target still needs a comparable readiness measurement. Authenticated, minimized, reboot-cold and longer-duration scenarios were not measured.

### 2026-12-31 manual GUI test

After S2 (`518f25a`, following S1 `85aed71`), the orchestrator launched a disposable debug server on Tailscale IP `100.110.24.68:18443`, using database `roomchord_gui_test`, a Let's Encrypt certificate obtained via `tailscale cert` for `pauls-mac-mini.tail39ea00.ts.net`, and throwaway owner account `smoketest`.

On macOS 27.3.1 arm64, Paul opened `/Applications/roomchord.app`, entered `https://pauls-mac-mini.tail39ea00.ts.net:18443`, passed the instance health check, and logged in with username and password through the GUI. The controller stored the session token in the macOS Keychain, and Paul reached the chat workspace. He confirmed in chat, “Login worked, I'm in chat now”. The orchestrator verified the completed GUI instance connection, health check, login, Keychain storage and chat workspace entry.

GUI message sending, the GUI reconnect button, Keychain denial and persistence across relaunch, and the macOS 15.0 minimum remain untested. The GUI transport was not instrumented. WSS fallback is likely, and WebTransport success remains unproven.

Teardown immediately followed the test. The server process was killed, the app quit, `roomchord_gui_test` was dropped and verified absent, the certificate/key directory was deleted, and port 18443 was verified closed. The test did not exercise session restoration across relaunch.

### Remaining acceptance limits

- Installed direct launch, config, Keychain lifecycle and native WSS chat frame passed. Paul also completed GUI instance connection (including URL entry), health check, login, Keychain storage and chat workspace entry. Finder/Dock launch, editing/clipboard, traffic lights, window resize, close/reopen and interactive quit remain unverified.
- Real Keychain denial/lock and fallback, remembered session after relaunch/replacement, GUI logout/revocation, GUI message sending and the GUI reconnect button remain untested.
- WebTransport success and the transport transition/TLS failure gates remain unproven. WSS fallback succeeded in the native probe, and the GUI transport was not instrumented. No connected GUI resource scenario was measured.
- Minimum macOS 15.0 remains untested on this newer host. Linux packaging and GUI qualification remain separate, with Linux config parity established by unit tests on this host.
- No Developer Program enrollment, distribution signing, notarization or publication. No roadmap changes.

