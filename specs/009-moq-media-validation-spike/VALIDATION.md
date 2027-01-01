# Spec 009 validation

## S1 — Standalone relay baseline (2026-12-31)

**PASS — transport baseline.** Native WT and explicit WSS and Chromium WT established sessions with `moq-lite-07`. The native wrong-anchor controls rejected TLS on both paths. This is a connection smoke, preceding all media gate measurements.

### Environment and pins

- Branch `roomchord/spec-009-moq-media-spike`, base `547912e`. macOS 27.3.1 (26C91), arm64, Rust 1.100.1 (20ddd0171), Node 26.15.1, npm 11.21.3, Chromium 161.0.8219.4 (Playwright cached headless shell), OpenSSL 3.5.10.
- Rust smoke `Cargo.lock`: `moq-net` 0.22.6, `moq-tokio` 0.22.6, `moq-crypto` 0.22.2, `kuic` 0.1.6, `qmux` 0.8.6, `tokio` 1.55.1, `url` 2.5.9, `anyhow` 1.0.106. Full transitive pins in the experiment lockfile.
- Standalone binary installed from crates.io with `cargo install moq-relay --version 0.22.6 --locked --root "$PWD/bin"` from the experiment directory, using the published crate's lockfile. `bin/bin/moq-relay --version` returned `moq-relay 0.22.6`. Source repository `https://github.com/moq-dev/moq`, crate VCS SHA `0a6b1efde518d8002852e0c7b4ca5f48f4b61d2f`. Relay lock includes `moq-net` and `moq-tokio` 0.22.6, `kuic` 0.1.6, `qmux` 0.8.6, `moq-crypto` 0.22.2 and Tokio 1.54.2.
- `npm --prefix experiments/moq-media ls` printed `@moq/net@0.22.3`, `@moq/hang@0.22.2`, `@moq/publish@0.22.2`, `@moq/watch@0.22.1`, `playwright@1.66.1`, `vite@8.4.1`. Playwright and Vite match the existing web project lock. All four design snapshot MoQ JS/Rust transport pins were available; no compatible pin retry required.
- Effort started 2026-12-31 21:24:36 PST; final smoke and cleanup completed 21:28:17 PST (~4 minutes wall time through cleanup, plus documentation). No custom stack glue beyond the smoke harness.

### Topology and reproduction

Host-only standalone relay (`relay.toml`): UDP 127.0.0.1:4443 (QUIC/WT), TCP 127.0.0.1:4443 (HTTPS/WSS), and a temporary Vite server on 127.0.0.1:5179. Anonymous grant scoped to `spike`. The self-signed seven-day ECDSA leaf is generated at runtime, with both localhost and IPv4 loopback SANs. Rust trusts only the supplied PEM; Chromium uses the pinned upstream API's SHA-256 leaf hash. The negative control uses a distinct self-signed identity with the same subject. System trust remained unchanged.

Run these commands from `experiments/moq-media/` (see [runbook](../../experiments/moq-media/README.md)):

```sh
cargo install moq-relay --version 0.22.6 --locked --root "$PWD/bin"
bin/bin/moq-relay --version
OPENSSL=/opt/homebrew/opt/openssl@3/bin/openssl ./generate-certs.sh
cargo check --locked
cargo clippy --locked -- -D warnings
cargo build --locked
npm ci --ignore-scripts
mkdir -p logs
bin/bin/moq-relay relay.toml >logs/relay.log 2>&1 &
relay_pid=$!
lsof -nP -a -p "$relay_pid" -i
curl -fsS --max-time 5 --cacert certs/localhost.pem https://127.0.0.1:4443/certificate.sha256
node browser-smoke.mjs
target/debug/moq-media-smoke wt certs/localhost.pem
target/debug/moq-media-smoke wss certs/localhost.pem
target/debug/moq-media-smoke wt certs/wrong.pem
target/debug/moq-media-smoke wss certs/wrong.pem
kill -TERM "$relay_pid"
wait "$relay_pid"
```

### Results, run S1-20261231-212730-PST

| Check | Evidence |
| --- | --- |
| Standalone health | PASS. `lsof` showed PID 61766 with `UDP 127.0.0.1:4443` and `TCP 127.0.0.1:4443 (LISTEN)`. Trusted HTTPS fingerprint endpoint returned a SHA-256 hash. Relay logs showed `listening ... kind="https"` and `kind="quic"`. SIGTERM yielded `drain ended with every session gone; exiting`, exit 0. |
| Native WebTransport | PASS. `PASS native transport=WebTransport protocol=moq-lite-07`. Relay independently logged `negotiated version=moq-lite-07 transport=webtransport` with implementation `moq-net-rs/0.22.6`. |
| Native WSS | PASS. `PASS native transport=WebSocket protocol=moq-lite-07`. Relay independently logged `negotiated version=moq-lite-07 transport=websocket`. Explicit secure WebSocket URL, no forced UDP loss. |
| Browser WT | PASS at connection-smoke level. Chromium logged `https://127.0.0.1:4443 connected via WebTransport`, `negotiated ALPN: moq-lite-07`, and `PASS browser transport=webtransport protocol=moq-lite-07`. The short-lived browser connection did not appear in the relay's session acceptance log. Browser admission, publish/subscribe and actual playout remain S2 evidence. |
| Native WT wrong anchor | PASS negative control. Exit 1, `Error: the cryptographic handshake failed: error 51: invalid peer certificate: BadSignature`. No session established and WS fallback disabled. |
| Native WSS wrong anchor | PASS negative control. Exit 1, `Error: failed to connect WebSocket: IO error: invalid peer certificate: BadSignature: invalid peer certificate: BadSignature`. |

Setup findings: stock macOS LibreSSL 3.3.6 produced an EC key the relay rejected even after PKCS#8 conversion (`unsupported PKCS#8 key: a key was rejected: an ASN.1 decoding error: unexpected tag`). OpenSSL 3.5.10 generated working keys. Chromium using the name `localhost` against the IPv4-only listener reported `net::ERR_CONNECTION_REFUSED` and `no transport connected: Opening handshake failed.` The native WT negative control with that name reached its outer deadline. Switching both clients to the IPv4 loopback literal and setting the native library timeout to 6s produced the explicit TLS rejection and successful positive handshakes above. These were configuration corrections using the same package pins, not protocol retries. No UDP loss was injected or inferred from certificate errors.

### Repository verification and cleanup

- Root `cargo metadata --locked --format-version 1` succeeded. Extracted `workspace_members` contained exactly `chat-core`, `client-transport`, and `server`. `grep -q moq-media /tmp/spec009-root-members` returned 1 (no match).
- Experiment `cargo check --locked`, `cargo clippy --locked -- -D warnings`, `cargo build --locked`, `npm ci --ignore-scripts` and `npm --prefix experiments/moq-media ls` passed.
- After relay and browser shutdown, `lsof -nP -iUDP:4443 -iTCP:4443 -iTCP:5179` returned no entries. `git check-ignore` confirmed all four generated key/cert files were ignored, and they were removed with their generated config. `git ls-files experiments/ | grep -iE 'key|pem|crt'` returned no matches.
- Root `git diff --exit-code -- Cargo.toml Cargo.lock docs` passed. `git status --short` showed only the experiment directory and Spec 009 README, DESIGN and VALIDATION. No changes committed.

### Remaining scope

No S1 pin blockers. Browser relay-side admission and media remain unverified; S2 should establish sustained sessions and measure actual bidirectional voice. G2/G3/G4 real-device and Wayland proofs are deferred to the Fedora phase after code-complete per Paul's approval. Any host synthetic results are partials. G5 is desk research only. No subsequent slices were executed.
