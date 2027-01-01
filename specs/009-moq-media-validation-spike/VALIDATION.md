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

## S2 — Gate 1, bidirectional synthetic browser voice (2026-12-31)

**Gate 1 PASS on the tested standalone browser setup.** See the
[experiment runbook](../../experiments/moq-media/README.md) and the
[sanitized trial aggregate](../../experiments/moq-media/results/s2-matrix-summary.json).
S2 implements only the standalone browser voice gate. No production or root
workspace changes, no changed MoQ pins, and no custom codec, DSP, wire framing
or upstream fork.

### Environment and measurement

- Branch `roomchord/spec-009-moq-media-spike`, S1 commit `fc90422`. macOS
  27.3.1 (26C91), arm64, Mac18,5, 12 logical cores, 32 GiB RAM. Node 26.15.1,
  npm 11.21.3, Playwright 1.66.1 Chromium 161.0.8219.4 and WebKit 27.2
  (Playwright runtime 2413, downloaded by the previous S2 attempt).
- S1 relay 0.22.6, native `moq-net` 0.22.6; browser `@moq/net` 0.22.3,
  `@moq/hang` 0.22.2, `@moq/publish` 0.22.2, `@moq/watch` 0.22.1.
  All established browser sessions negotiated `moq-lite-07`. One upstream
  Broadcast per peer, one Opus mono 48 kHz rendition, configured target
  32 kb/s, upstream Watch Sync fixed delay 100 ms. No pin retry.
- Two fresh persistent browser profiles, each injecting its own generated
  numbered impulse/noise stream through WebAudio MediaStreamDestination into
  the pinned Publish Capture/Encoder API. Watch Broadcast/Audio Source/Decoder
  subscribes only to the other peer. A downstream worklet records actual
  digital playout onset frames; zero-gain monitoring means no microphone or
  audible output. Consent is a pre-join unlock click, with no physical-device
  permission required. Latency is input schedule to digital playback callback,
  without physical speaker latency.
- Two pulses/s, distinct peer/sequence ID and deterministic noise; per-pulse
  confidence threshold >2 per digit, exact matching by source ID. Steady
  intervals exclude 30 s warmup and retain a 1.5 s tail. Nearest-rank p95
  and max over ten joins; per-run steady p95 and exact late/missing counts.
  Pulse gaps >1 s are a conservative stall proxy, and upstream player stall,
  underrun and skip counters are saved independently.
- The scorer uses all clock ping intervals (each widened by 1 ms for browser
  quantization) to establish the fixed browser/host epoch offset. If the
  intervals have no global intersection, every ten-second window must have
  an intersection and adjacent offset estimates must differ by ≤2 ms.
  Sender/receiver audio-frame clock range half-widths plus maximum host
  alignment interval half-widths bound latency uncertainty. A run with
  uncertainty >10 ms is BLOCKED. This corrects the initial runner's use
  of observed offsets as uncertainty and then its overly conservative
  independent maximum RTT bounds; all raw trials are re-scored with the
  same method. The aggregate preserves original runner status and exit
  codes, including the blocked results.
- Each participant's named browser profile and descendant process tree
  sampled at 1 Hz via `ps` accumulated CPU time and summed RSS (shared
  pages may be counted multiple times). Mean cores are delta CPU seconds
  divided by elapsed seconds; subtract the same profile's 10-second idle
  mean and idle peak RSS from steady mean and peak. Relay process tree
  separately sampled. WebKit XPC helpers outside the matched process tree
  may be omitted; its resource totals are diagnostic. Encoder byte deltas
  give application payload kb/s, with decoder received byte deltas and
  network counters separately retained.
- Docker Desktop 29.10.2, arm64 Linux router, 12 VM vCPU and ~7.75 GiB VM
  memory. Router image ID
  `sha256:04356db57f2add463e40a7745a6b289d43a86ed77fc19544fab8da7d41df09bf`.
  Private bridge `moq-s2-private`, image
  `roomchord-moq-s2-router:local`, NET_ADMIN limited to router. Loopback
  TCP/UDP 4444 forwarded via DNAT/MASQUERADE to host S1 loopback relay
  4443. Two egress tc netem queues each configured 20 ms delay and 1% loss,
  matching destination UDP 4443 and return source UDP 4444. TCP health
  control succeeded; both queues show nonzero delivered packet and loss
  counters. UDP drop separately counted forwarded datagrams. No JS
  delay/loss simulation. The shaped settings were active throughout join,
  warmup and steady, including the entire specified impairment interval.

- Fixture SHA-256 `0f4f74c966067dfaa9a2cd34194e15be2b5f436962a642332900e73827bf68d7`
  matched across the initial matrix, clean recheck and CA retry.

### Timeline and deviations (2026-12-31 PST)

Runner started 2026-12-31 21:41:26 PST; completed all matrix rows at
22:35:55 PST. Relay and router stopped and temporary leaf trust was
removed by 22:36:55. The preliminary S2 effort began ~21:13 PST (approximate first-attempt time, overlapping S1). The earlier `g1-*` and `s2-diagnostic`
raw runs are retained as harness-development evidence, not formal repeats.
The repository was renamed on disk from `roomchord` to `squelch` at
22:26 PST during the WebKit run; the same worktree, branch and process
working directories continued, without resetting the session.
The clean recheck ran 22:36:42–22:48:10. Finalization was interrupted
when the prior Codex attempt was killed. Work resumed at 22:53:33 in the
renamed worktree. No completed media rows were repeated beyond the
specified fallback retry.

- The initial Chromium WSS positive control was BLOCKED (exit 1).
  Ten joins attempted both transports with 24 UDP drops each. TCP control
  passed but WSS reported `ERR_CERT_AUTHORITY_INVALID` despite macOS
  verifying the SSL-trusted self-signed leaf. The steady attempt aborted
  before measurement. WebKit accepted the same leaf. The bounded retry
  used a separate seven-day loopback-constrained ECDSA root, trusted for
  SSL in the login keychain, and a signed localhost/127.0.0.1 leaf.
  OpenSSL chain verification and macOS SSL verification passed. Only
  fallback used this retry. Restore evidence comes from the original
  unblock and fresh profiles.
- The original clean steady 1 and 3 are invalid for latency. Simultaneous
  discontinuities in both profiles' audio clocks around 21:44:59 and
  21:57:32–33 produced bounds of 181/215 and 425/345 ms. Diagnostic p95
  was 130/129 and 128/134 ms, with 0/600 missing each then 4/599 and
  4/600 missing. Both intervals remain BLOCKED in the aggregate.
  Original steady 2 passed re-scoring. Two full independent repeats
  replaced only the invalid intervals.
- The three performance rows use ten fresh joins each. The §5.1 WebKit
  compatibility check uses one continuous 15-minute Playwright WebKit
  session. Restore and bad-cert are single functional controls. There is
  no ten-join distribution for these three checks or branded Safari test.
  The >1 s stall check uses pulse gaps. Decoder counters also record
  shorter disruptions, including 40/113 and 237/104 stall events on
  the two clean rechecks despite uninterrupted pulse detection.
  Synthetic callback measurements do not establish perceived quality,
  acoustic latency, device processing or mobile support.

### Gate 1 results

Paired latency and pulse values are B→A / A→B. Resources and encoding
rates are A / B. Each valid clean trial had 300 steady samples per peer,
a 300,000 ms measurement window following 30 s warmup, a drain tail and
600/600 detections per direction with zero late arrivals.

| Clean WT trial | p95 ms | Uncertainty ms | kb/s | Incremental mean cores | Incremental peak MiB |
| --- | --- | --- | --- | --- | --- |
| `s2-matrix` steady-2 | 125.74 / 133.26 | 7.13 / 7.13 | 26.36 / 25.45 | 0.236 / 0.231 | 279.25 / 286.44 |
| `s2-clean-recheck` steady-1 | 88.95 / 87.47 | 7.19 / 7.28 | 27.43 / 28.90 | 0.251 / 0.251 | 276.86 / 273.23 |
| `s2-clean-recheck` steady-2 | 78.45 / 79.99 | 7.21 / 7.22 | 26.81 / 22.88 | 0.238 / 0.236 | 298.52 / 282.16 |

| DESIGN §5.1 row | Final status / runner exit | Evidence |
| --- | --- | --- |
| Clean WT | PASS / 2 then 0, 0 | Ten joins p95/max 617/635 ms. All three valid intervals met ≤200 ms p95, ≤1% late/missing, 20–64 kb/s, ≤0.75 incremental core and ≤300 MiB incremental peak RSS. |
| Shaped WT | PASS / 2 (re-scored) | Ten joins p95/max 690/1,153 ms. Three full intervals PASS at p95 163/177, 175/171 and 180/184 ms; missing 2/11, 1/8, 8/9 of 600, no late, worst 11/600 (1.83%). Clock bounds ≤7.53 ms. Encoder 23.18–27.58 kb/s, incremental CPU 0.228–0.262 core, RSS 277.5–293.53 MiB. Original steady 3 exit was blocked on the initial maximum-RTT method; common intersection verifies the calibrated run. |
| UDP-blocked Chromium WSS | PASS / 0 on CA retry | Ten fresh joins p95/max 608/613 ms (limit 5 s). Three 300 s intervals at 95.23/82.45, 85.96/87.35 and 93.30/91.84 ms p95 (limit 350 ms), clock bounds ≤7.41 ms. Each delivered 600/600 per direction, zero late or missing (limit 3%). Incremental CPU 0.268–0.287 core, peak RSS delta 254.19–293.61 MiB, encoder 26.46–29.85 kb/s. |
| Restore UDP | PASS / 0 | Fresh WT playout both ways at 610/608 ms. |
| Bad certificate | PASS / 0 | Relay switched to independent wrong leaf; both peers attempted WT and WSS, both rejected TLS (`QUIC_TLS_CERTIFICATE_UNKNOWN`, `ERR_CERT_AUTHORITY_INVALID`). Neither negotiated nor detected remote audio. |
| WebKit | PASS / 2 (re-scored) | Playwright WebKit 27.2 chose WSS, both ways join 222 ms and full 900 s steady plus 30 s warmup. p95 168/169 ms, max 172 ms, 1,800/1,800 pulses both ways, no late/missing, no >1 s gap. Player counted 2/1 shorter stalls and 7/5 underruns; no skip, late or decode errors. Windowed clock uncertainty 8.73/8.28 ms. Original fixed-offset clock model blocked due to slow WebKit epoch drift (up to ~7 ms over 15 min); all 95 ten-second windows intersect and max adjacent offset shift ≤1.08 ms. Encoder 24.04–27.92 kb/s, matched process-tree mean incremental 0.0084 core, peak RSS delta −4 MiB (diagnostic, possible XPC helper exclusion). |

The single `s2-ca-retry` ran 22:54:02–23:11:54 (17 min 52 s through
runner exit). The same Docker UDP-only DROP rule counted six packets
per join and twelve per steady trial, 96 total. HTTPS control passed.
Both peers attempted WT and established WSS in all 13 fresh profile pairs.
The relay recorded WebSocket sessions with `moq-lite-07`. Chromium's
initial trust failure cleared with a signed leaf and login-keychain root.
No verifier bypass or upstream change was needed.

Per-run median, p95, max, counts, selected codec, relay
mean/p95 CPU and peak RSS, participant resources and calibration bounds are
in the sanitized aggregate. The relay averaged 0.027–0.049 core across
completed intervals, peak ~35.5 MiB. Shaped queue uplink/downlink packet
counts and drops (delivered packets / dropped packets) for each steady
trial were 60,711/599 and 53,326/545; 61,162/656 and 53,375/542;
60,529/619 and 52,837/530. The corresponding observed loss fraction was
approximately 0.98–1.06% in each direction.

Raw paths (gitignored): `experiments/moq-media/results/raw/s2-matrix-<row>/`
and `results/raw/{s2-clean-recheck-clean,s2-ca-retry-fallback}/` contain
per-peer JSONL, browser errors, environment and incremental summaries.
Logs under `experiments/moq-media/logs/` include `s2-matrix-<row>.log`,
`s2-matrix-exits.log`, `s2-matrix-shaped-{before,probe,after}.log`,
`s2-matrix-blocked-after.log`, `s2-matrix-tcp-control.log`, `s2-ca-retry-*.log`,
`s2-clean-recheck-*.log` and relay logs. No certificate-check bypass was used.

### Final verdict and closeout

**G1 PASS.** All mandatory §5.1 rows passed for synthetic bidirectional
voice on this host, including trusted Chromium WSS under measured UDP
loss and the separate WebKit compatibility session. The existing locked
web WASM release build also passed a separate Chromium co-load smoke
(`voice-wasm-smoke.mjs` instantiated BrowserClient alongside the running
voice worklet without starting chat or another media session). No G1
LiveKit trigger was observed. Selection under decision 022 remains
conditional on the other gates and cross-cutting checks.

S2 closed at approximately 23:13 PST, about two hours elapsed including
the interruption and unattended measurements. Exact active time across
attempts is unavailable. This was fixture, harness and measurement work
with no new production stack glue or outstanding G1 implementation work.
The relay drained and exited. Checks found no router container or private
network, no listeners on 4443, 4444 or 5179, no login-keychain test
root by name or fingerprint and no user trust settings. Generated
certificates and keys were removed. Locked experiment Cargo check, npm
dependency checks, root workspace exclusion and whitespace checks passed.
