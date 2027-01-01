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

## Gate 2 · S3 native voice host control (2026-12-31 PST)

**Scope and verdict.** Native transport and the digital fixture are exercised
on Mac. The tested pinned processing path misses the digital AGC sanity bar.
**G2 FAIL**, with Fedora GUI/device/acoustic checks still **BLOCKED**. Decision 022 remains conditional. No production changes
or fallback evaluation are part of S3.

### Environment and procedure

Apple M6 arm64, macOS 27.3.1 (26C91), Rust 1.100.1, Node 26.15.1,
Playwright Chromium 161.0.8219.4. Baseline S2 commit `f2ec4eb`, S1 relay
0.22.6 from the existing standalone install, loopback TCP/UDP 4443 and
browser 5179. The S1 self-signed ECDSA leaf is passed as a scoped Rust trust
root and Chromium WT certificate hash, with system roots and WSS disabled
on the native connection. Both measured topologies negotiated WebTransport
and `moq-lite-07` for both peers. No global trust installation.

The locked native stack is moq-audio 0.22.11, moq-mux 0.22.11, Hang 0.22.7,
moq-net/moq-tokio 0.22.6, kodecs-opus 0.2.1 and Sonora 0.3.0. The audio
crate's `encode::Producer::new` / `write(&Frame)` directly accept synthetic
PCM; its `decode::Consumer::new` / `read` emit decoded PCM. No device
injection adapter is needed. `encode/backend/libopus.rs` identifies
kodecs-opus as the safe Rust port of libopus 1.6.1, requiring no system
libopus. With default Opus tuning the continuous synthetic source uses
20 ms frames, mono 48 kHz and a 32 kb/s configured bitrate, matching S2's
`audio/voice` Hang rendition (legacy container, OpusHead description).
The two exact paths are `spike/<run>/A.hang` and `spike/<run>/B.hang`;
the native subscriber selects only the opposite peer. moq-video 0.22.11
was inspected as the native video candidate and is unnecessary for S3.

The first diagnostic used only the publisher role, so browser-to-native
subscription was unauthorized. Enabling the native subscriber role fixed
that diagnostic; the final continuous fixture uses the codec's default
tuning (the optional native Voice tuning enables Opus DTX). Both final
rows use the same upstream producer/consumer, the S2 12-bit numbered tone
impulses every 500 ms, and the measurement-only S2 detector port in Rust.
The native timestamp is the actual callback time of the decoded frame
containing the impulse onset; the browser timestamp is its S2 digital
playout callback mapped from audio frames. Generated native input is
timestamped at the PCM write schedule (20 ms synthesized buffers).
Native decode callback timing does not include hardware playout buffering.
Browser-host calibration uses the best of three epoch round trips per
sample; include half the observed browser audio clock range, the maximum
round-trip bound and the host epoch offset bound. Native processes share
the OS clock, and the runner's Date/performance offset is sampled at 1 Hz.
Conservative uncertainty bounds are 7.98 ms for the mixed row and 5.97 ms
for the native row, below the 10 ms instrumentation limit.

Run IDs `s3-final-browser` and `s3-final-native`: ten fresh joins per row,
one 30 s warmup, one full 300 s steady run with drain tail, then one
36 s source/gate run. Each steady run contains 300 one-second process
samples per native participant and 600 expected pulses per direction.
One steady repeat per row is the requested host minimum, a deviation from
the three-repetition DESIGN §4 target to keep the host slice bounded and
reserve effort for the shell/processing proof. The remaining independent
steady repetitions are unexecuted. Resource accounting is cumulative
macOS `ps` CPU seconds divided by elapsed wall time (one core = 1.0),
and peak summed process-tree RSS, with no idle subtraction. Each native
CLI tree consisted of one process. Payload kb/s uses the receiving
upstream decoder's byte counter difference over the steady interval.
The browser source and sink are the S2 worklets; there is no physical
speaker/mic or loopback audio device.

### Mac synthetic measurements

Join p95 is nearest-rank over ten joins, so p95 equals max for each
direction. The PASS labels below apply to the host synthetic methods.

| Direction | Join p95 / max ≤2 s | Input→detect p95 ≤200 ms | Late/missing ≤1% | Payload kb/s (20–64 reference) | Status |
| --- | ---: | ---: | ---: | ---: | --- |
| Chromium B → native A (decode) | 604 / 604 ms | 44.56 ms | 0/600, 0% | 25.73 | PASS |
| Native A → Chromium B (digital playout) | 855 / 855 ms | 44.15 ms | 0/600, 0% | 30.36 | PASS |
| Native B → native A (decode) | 107 / 107 ms | 2.88 ms | 0/600, 0% | 32.37 | PASS |
| Native A → native B (decode) | 109 / 109 ms | 2.91 ms | 0/600, 0% | 30.36 | PASS |

| Native resource, steady release CLI | Mean cores ≤1 | p95 cores | Peak RSS ≤450 MiB | Status |
| --- | ---: | ---: | ---: | --- |
| Mixed row A | 0.0612 | 0.0800 | 29.28 MiB | PASS |
| Native row A | 0.0529 | 0.0699 | 28.89 MiB | PASS |
| Native row B | 0.0458 | 0.0599 | 28.95 MiB | PASS |

| §5.2 control | Measured value | Threshold | Mac status |
| --- | --- | --- | --- |
| Generated source switch A→Chromium | 501 ms to first new-source detection | ≤2 s | PASS |
| Generated source switch A→native | 453 ms | ≤2 s | PASS |
| Ten publication gate off/on cycles A→Chromium | 0 correlated impulses after 200 ms in all ten closed periods, worst reopen detection 489 ms | No correlated voice >200 ms after close | PASS |
| Ten publication gate off/on cycles A→native | 0 correlated impulses after 200 ms in all ten closed periods, worst reopen detection 463 ms | No correlated voice >200 ms after close | PASS |
| CLI metadata-only IPC | Mixed steady 652 status messages, native steady 651 per peer; mixed/native cycles 21 publisher commands before final stop and 71 status messages per participant; minimum observed status spacing 506.86 ms, average 1.961 Hz; typed schema allowlist checked every message | Metadata only, status ≤2 Hz | PASS |
| Mac Tauri release binary and IPC | 12.001 s alive, 1 start + 1 select + 1 stop + 23 status invokes, 1.990 Hz (minimum interval 501.44 ms), paired native receiver detected 16 impulses; metadata schema inspection passed | 10 s alive, metadata only, status ≤2 Hz | PASS |
| Device-independent NS | 14.32 dB noise-floor reduction, −39.71 to −54.03 dBFS; min near-pulse peak 0.577, output peak 0.591 | ≥6 dB and near-end present, no clipping | PASS |
| Device-independent AEC | 75.12 dB correlated-return reduction, reference projection 0.6000→0.000105; min near-pulse peak 0.114, output peak 0.349 | ≥6 dB and near-end present, no clipping | PASS |
| Device-independent AGC | 12.00 dB off → 12.00 dB on, 0.00 dB spread reduction; low/high pulse peaks 0.144/0.574 | ≥6 dB reduction, no clipping/muting | FAIL |

The source switch changes to a second generated amplitude/noise seed
within the same Rust process and publication. The gate calls the upstream
`Producer::discontinuity` on closure, then stops passing PCM to the
producer; the source timeline continues and records suppressed IDs.
The subscriber counts confident correlated IDs during the closed period
after the 200 ms allowance, including IDs scheduled while gated.
Recovery is measured from command application at the publisher. This is
PTT/activation control simulation on actual publication. Real device
hotplug and real voice activation remain blocked.

### Processing probe and FAIL-condition evidence

`processing-probe` uses `moq_audio::aec::Processor` on device-independent
mono 48 kHz PCM in 10 ms blocks. Each deterministic 12 s fixture excludes
the first 5 s from level statistics. NS compares the same impulse plus
generated noise with NS disabled/enabled; AEC compares bypass against
render-reference processing with a 30 ms delayed far-end mix. Correlated
return is the maximum reference projection over 0–40 ms processing
lag in far-end-only windows. AGC compares the identical impulse fixture
at two input levels 12 dB apart, with NS disabled and AGC disabled/enabled.
All processing uses upstream APIs. The generated fixture and numerical
measurement instrumentation do not process media for delivery.

Source evidence for AGC: moq-audio 0.22.11 `src/aec.rs`,
`Config::build`, sets `gain_controller2: self.auto_gain.then(GainController2::default)`.
Sonora 0.3.0 `src/config.rs`, `GainController2`, derives Default:
`adaptive_digital: Option<AdaptiveDigital>` defaults to None,
`input_volume_controller` to false and fixed digital gain to 0 dB.
The enabled wrapper flag therefore yielded identical output levels.
A bounded additional diagnostic configured Sonora's existing
`AdaptiveDigital::default()` explicitly on the same fixture. It also
retained 12.00 dB spread (approximately 0 dB improvement) and reached
full scale (peak 1.0) during the run. This establishes the required
digital AGC sanity-bar miss for the pinned path/fixture; the existence of
Sonora's processing API alone does not establish functional AGC.
No custom DSP or codec was introduced.

### Fedora sub-results (deferred to Paul's Fedora system)

| DESIGN §5.2 item | Status | Required evidence |
| --- | --- | --- |
| Real USB/headset mic and speaker | BLOCKED | Native capture/playback with real devices, both directions |
| Real device switch/hotplug ≤2 s | BLOCKED | Switch or reconnect actual input/output without restarting |
| Real mic PTT/voice activation | BLOCKED | Ten cycles with no correlated acoustic voice beyond 200 ms |
| Acoustic AEC/NS/AGC ≥6 dB each | BLOCKED | Controlled near/far/noise fixture, on/off and near-end integrity |
| Linux Tauri GUI render and actual audio playout | BLOCKED | Native GUI capture/playback and real join/latency/pulse thresholds |
| Release-profile Linux resources ≤1 core / ≤450 MiB | BLOCKED | 1 Hz process-tree samples on Fedora during actual playout |

### Evidence and reproducibility

- [S3 native matrix aggregate](../../experiments/moq-media/results/s3-native-summary.json)
- [S3 digital processing aggregate](../../experiments/moq-media/results/s3-processing.json)
- [S3 Tauri release smoke aggregate](../../experiments/moq-media/results/s3-tauri-smoke.json)
- [Native runner and reproduction runbook](../../experiments/moq-media/README.md)

Raw evidence remains gitignored at `experiments/moq-media/results/raw/s3-final-{browser,native}/`
(per-peer JSONL and process samples, environment, join/steady/cycle summary)
and `results/raw/s3-probe{,2}-{browser,native}/` (initial diagnostic and
fixed diagnostic). Relay and runner output are under `experiments/moq-media/logs/s3-*.log`.
The native matrix aggregate retains per-trial, per-direction median/p95/max,
counts, resource/clock bounds and protocol, plus the generated source
switch and closed/open timings. The CLI checks status/event field
allowlists and Rust's typed command payloads. No media data is carried
through the JSON command/status interface.

Effort began 23:14 PST (source/API review). Release runner build completed
around 23:19, final mixed row ran 23:20:08–23:26:32, native row
23:26:33–23:32:49. Processing fixture and locked checks completed around
23:26. These are elapsed timestamps including unattended builds and
measurement intervals.

### Mac Tauri release smoke and closeout

The opt-in standalone Tauri 2.13.1 crate embeds the same Rust runner.
Its webview start/stop/source-select controls and 500 ms-after-response
status polling invoke the Rust command handlers directly. The status
reply contains only running/error, IPC call count, transport/protocol,
source, gate and received-byte counter. The Rust log observes the
actual invoke handlers and replies; neither event traffic nor media
payloads cross IPC. The smoke driver launches the direct release binary
and a separate CLI peer B, starts A through the webview, selects the
second source, stops the runner, and verifies the binary stays alive.

The first build completed at 23:34 PST, with a successful 12 s smoke.
A release Clippy type-complexity finding on the metadata tuple was
resolved with explicit type aliases, then release Clippy and rebuild
passed. The fresh `s3-tauri-recheck` direct binary smoke completed at
23:36 PST, alive at 12.001 s. All 26 observed invokes were metadata-only
(23 status, one start, one select, one stop); the minimum status spacing
was 501.44 ms and average rate 1.990 Hz. The counterpart received
29,745 Opus payload bytes and detected 16 numbered impulses. Native
Tauri received 30,631 payload bytes, observed source 1, and reported
the runner stopped with no error. Raw traces are at
`results/raw/s3-tauri/` and `results/raw/s3-tauri-recheck/`.
The Mac shell smoke exercises the synthetic path only. Fedora GUI
rendering and acoustic capture/playout remain BLOCKED.

Final verification at approximately 23:36 PST: locked experiment Cargo
check and all-target Clippy with warnings denied passed, Cargo formatting
and JavaScript syntax checks passed, standalone Tauri locked release
build and release Clippy passed. Root Cargo metadata still lists only
chat-core, client-transport and server; the root manifests/lockfile are
untouched. Both test relays drained and exited, both sets of generated
certificate/key files were removed, ports 4443 TCP/UDP, 4444 TCP/UDP and
5179 TCP are clear, and the prior S2 login-keychain CA is absent with no
matching trust setting. S3 required no CA installation. No router was
started. No commit was made.

## Gate 3 · S4 generated screen/camera video (Mac host control)

**Gate 3 remains BLOCKED on the Mac.** The deferred reference is a graphical
Fedora Wayland session with portal consent, PipeWire capture, Linux hardware
codec attribution and actual native rendering. These measurements are
synthetic host sub-results of DESIGN §5.3. No ScreenCaptureKit substitute,
physical camera, production capture path or new renderer was used.

### Environment and implementation

S4 started 2026-12-31 at approximately 23:37 PST on the Spec 009 master
worktree, base S3 commit `3c86ecb`. The independent experiment workspace
adds `moq-video = 0.22.11` with OpenH264 software fallback enabled and
uses the existing Hang 0.22.7, moq-mux 0.22.11, moq-net/moq-tokio 0.22.6
and locked browser packages. The loopback topology uses the S1 relay and
scoped leaf trust, WebTransport only. No credentials, network shaping or
external relay. The native path uses upstream VideoToolbox on Apple
when it opens, and upstream Hang-aware Publisher/Consumer for framing
and timing. The browser uses upstream Publish and Watch APIs around
the generated chart and Canvas2D renderer. Each frame contains its
source sequence and timestamp as 56 binary luma cells on top of a
moving tiled chart with a moving square. No pre-encoded input.

The experiment uses one 30 s warmup and one 300 s steady trial per required
direction and 1080p30 control, and five independent watcher joins per
row. This is the user's permitted Mac sub-matrix repetition count, reduced
from DESIGN §4's three steady and ten join repetitions. Joins start at
the watcher's connect/start operation following publisher startup. Native
observations are decoded luma readback timestamps, never physical render
timestamps. Browser measurements are rAF samples of the real upstream
Canvas2D output; repeated counters are not distinct rendered frames.
Frame matching verifies both the ID and the low 32 bits of the generation
epoch. Source pacing skips overdue nominal ticks, which count against
the requested rate. Measured latency is generation to decoded callback
or observed canvas, excluding physical scanout. Browser clock round
trips bound the browser epoch against the Node runner; host wall clock
offset is checked separately. The scorer uses a common intersection of
the clock intervals when available and records its uncertainty.
Design §4 blocks latency when alignment uncertainty exceeds one frame.

1 Hz cumulative CPU time and RSS are summed for each native or browser
process tree via macOS `ps`. CPU is logical cores; browser helpers and
shared pages are included, and no idle baseline is subtracted. System
VideoToolbox service activity outside of those trees is unaccounted for.
Payload uses native encoder access-unit totals or browser encoder stats;
browser receiver bytes are independently recorded where available.

### Bounded upstream probes

The initial browser-to-native attempt had no live relay and failed the WT
handshake. After starting the scoped relay, H.264 interop decoded via
VideoToolbox. Initial native publish failed because the manually opened
track lacked the catalog's timestamp track info; using
`catalog.track_info(PRIORITY.video)` and the shared catalog clock fixed the
adapter. The fresh browser watcher rendered real frames from the native
VideoToolbox encoder. These early diagnostics, including failed runs, remain
in the ignored `results/raw/s4-probe*` directories.

The pinned Publish encoder's geometry resolver in the installed
`@moq/publish` source rounds both dimensions down to multiples of 16
(`16 * Math.floor(n.height * scale / 16)`). The generated 1920×1080 source
therefore resolves to 1920×1072 even with no requested downscale. This is
a measured candidate limitation of the browser publisher and must not be
reported as 1080p interop. Native H.264 publishes 1920×1080. The browser
encoder's actual CDP Media property `kVideoEncoderName` reported
`OpenH264RsVideoEncoder` and `kIsPlatformVideoEncoder=false` in the probe.
Native upstream log messages reported `hardware=Some(true)` for actual
opened H.264 encode and decode VideoToolbox sessions. Hardware API hints
alone are not evidence.

### Fedora proof cells and remaining cross-cutting checks

| DESIGN §5.3 / §6 item | Status | Required evidence |
| --- | --- | --- |
| Wayland portal picker consent and successful restart | BLOCKED | Fedora graphical login, portal grant and explicit re-consent |
| Portal cancel and deny | BLOCKED | Both picker cancellations and denials terminate acquisition |
| Portal revoke / publishing stops ≤1 s | BLOCKED | Revoke notification timestamp to last published frame, no automatic re-capture |
| PipeWire capture | BLOCKED | Actual consented display and window frames |
| Display vs window modes at 1920×1080 60 Hz | BLOCKED | Each mode independently meets Gate 3 limits |
| Linux VAAPI/NVIDIA/V4L2 encode/decode | BLOCKED | Actual supported hardware backend and independent utilization attribution |
| Fedora native/Tauri render path | BLOCKED | Upstream renderer on native surface, measured frame delivery and display timing |
| Physical camera | BLOCKED | Actual camera capture and device path |
| §6 quality / network | BLOCKED (later cross-check) | 1440p/4K allowances, enforcement, selective subscriptions, real shaped uplink/downlink automatic adaptation and outage recovery |

The Mac single fixed rendition does not establish any of those network
adaptation or policy checks. The video payload cap/configuration is only
a fixed control here. No decision amendment or LiveKit comparison in S4.

### Mac host steady measurements

Environment of the measured row was macOS 27.3.1 (26C91), arm64,
Apple M6, Node 26.15.1 and Playwright 1.66.1's Chromium headless shell
(build 1260). The Chromium executable recorded by Playwright's
`executablePath()` points to its full browser install, while the raw
launch log establishes actual headless-shell execution.

The initial complete browser → native row ran 23:43:37–23:49:24 PST,
including its joins and a full 300 s interval. It decoded 41.81 distinct
fps, 0% of 1 s windows above the 55 fps bar, 30.32% missing/late against
18,000 expected frames. Only 14,703 source frames were generated in the
steady interval; the remainder of the loss was in the downstream path.
The 5 join observations had median 112.09 ms and p95/max 743.80 ms.
Calibrated generation → decoded callback p95 14.38 ms (median 10.22,
max 169.63 ms; fixed clock alignment bound 4.35 ms). This is a decode-only
latency diagnostic. The source delivered 7.00 Mb/s with its 8 Mb/s cap.
Publisher process-tree mean 0.716 cores, p95 0.758 cores, peak 594.86 MiB;
native watcher mean 0.023 cores, p95 0.030 cores, peak 113.17 MiB. These
pass the Mac resource and payload sub-bars, while resolution, distinct fps,
window compliance and missing/late fail.

The native → browser row ran 23:49:24–23:55:06 PST. Native VideoToolbox
encoded 1920×1080 H.264 High L4.2 (`avc3.64002a`), reporting hardware use;
Chromium used `FFmpegVideoDecoder`, platform decoder false. The native
encoder supplied approximately 60 access units/s, and browser decoder byte
and frame totals followed them without reported late frames, stalls or
decode errors. Actual native payload was 0.718 Mb/s (browser receive
0.719 Mb/s), despite the configured 8 Mb/s cap. The native low-latency
preset reports QP 25–51 under a five-frame and one-second bitrate limit;
the simple synthetic chart and this rate control yielded low bitrate, so
this is a measured target miss without proving maximum available encoder
throughput. The initial independent rAF observer measured only 18.86
distinct counter fps on the output canvas, 0% windows ≥55, and 68.57%
missing/late versus nominal. Five join observations had median 74.31 ms,
p95/max 117.52 ms. Calibrated generation → observed canvas p95 124.33 ms,
median 115.50, max 137.03, alignment bound 4.35 ms. Publisher mean/p95
0.082/0.090 cores, peak 85.84 MiB; watcher mean/p95 0.411/0.449 cores,
peak 1003.30 MiB. These observations include the canvas pixel-readback
instrumentation. The original independent rAF sampler can undercount:
the inspected pinned Watch Renderer configures the underlying renderer
with `timing: "media"`, i.e. canvas paints may occur between rAF
observations. The measurement therefore distinguishes the original rAF
visible-sample diagnostic from a direct upstream painted-timestamp
observer in the bounded retry.

The initial 1080p30 native camera-shaped control ran 23:55:06–00:00:50
PST (crossing into 2027-01-01), also at a fixed 4 Mb/s cap. It produced
H.264 High L4.0 (`avc3.640028`) from hardware VideoToolbox and decoded
with Chromium FFmpeg software. The rAF-only output observer found 10.93
distinct fps with 64.60% missing/late, 0% of windows ≥29 fps. The five
joins had median 78.14 and p95/max 162.76 ms. Generation → rAF-observed
canvas p95 210.65 ms (median 130.25, max 1574.94, clock bound 5.06 ms);
payload 0.372 Mb/s. Publisher mean/p95 0.054/0.070 cores, peak 82.44 MiB;
watcher 0.282/0.378 cores, peak 1043.50 MiB. Decoder counters recorded
178 late frames and one stall across the complete trial including warmup.
This is also an independent-rAF observation diagnostic, followed by the
direct-paint repeat.

A 30 s browser → browser VP8 1280×720@30 control, after 30 s warmup, ran
00:01:08–00:02:17 PST. This was a short portability probe, absent the
five-minute and fresh-join repetitions. Actual Chromium CDP Media named
`VpxVideoEncoder` and `VpxVideoDecoder`, both platform false, profile
reported as VP8 with no additional explicit profile in its catalog codec
string. The direct painted-counter observer measured 14.87 fps,
0% of windows ≥29, 50.78% missing/late, p95 latency 163.68 ms (clock
bound 4.84 ms), payload 0.489 Mb/s at the 2 Mb/s cap. Publisher mean
0.182 cores, peak 417.45 MiB; watcher mean 0.109 cores, peak 874.22 MiB.
These are diagnostic values; there is no VP8 candidate pass. The native
crate supports VP8 decode through opt-in libvpx, absent on this Mac, and
its native encoder supports H.264/H.265, not VP8. No alternate codec stack
was introduced.

### Direct painted-timestamp retry

The retry uses the same generated chart and upstream Canvas2D renderer,
with its context explicitly optimized for readback (`willReadFrequently`).
It subscribes to the renderer's timestamp signal, which is published after
the upstream renderer paints a frame, and reads the actual counter strip
in that callback. An independent rAF observer logs the most recent
counter to quantify the headless animation cadence without a second
pixel readback. The earlier rAF-only rows are retained as diagnostic
observations and cannot establish actual canvas paint rate. The retry
reports digital canvas paints and independent rAF counts separately;
physical display remains unmeasured. Chromium CDP `Browser.getVersion`
reports HeadlessChrome/161.0.8219.4.

The 1080p60 retry ran 00:02:18–00:08:01 PST. Actual native encode
and browser decode identities were the same as the first row.
The direct paint observer found 59.63 distinct fps, 97% of 1 s windows
at ≥55, and 0.62% missing/late. Independent rAF observations were
16.89 distinct fps; the upstream media-timed canvas paints are the
reference for the digital path. Five joins had median 37.00 ms and
p95/max 40.54 ms. Calibrated generation → observed canvas paint p95
115.82 ms (median 108.47, max 191.55, alignment bound 4.04 ms). The
native encoder delivered 0.718 Mb/s and browser received 0.719 Mb/s.
Native publisher mean/p95 0.072/0.090 cores, peak 88.84 MiB; browser
watcher mean/p95 0.382/0.431 cores, peak 1019.13 MiB. Relay mean/p95
0.018/0.021 cores, peak 36.63 MiB. This meets Mac frame cadence,
missing/late, join and digital paint latency limits, and misses
payload and watcher RSS. The original low rAF counts do not establish
a decoder throughput limit. The retry confirms that the same decoder
can feed nearly 60 distinct paints/s while headless animation samples
remain substantially lower.

The 1080p30 direct-paint retry ran 00:08:01–00:13:56 PST. Actual
encoder/decoder identities were hardware VideoToolbox H.264 High L4.0
and software FFmpeg. It painted 28.89 distinct fps at 1920×1080,
87.67% of 1 s windows ≥29, with 4.88% missing/late. The independent
rAF observer recorded 17.98 distinct fps. Five fresh joins had
median 302.30 ms and p95/max 351.80 ms. Generation → canvas paint
p95 129.64 ms (median 110.33, max 967.48, clock bound 4.19 ms). The
actual payload was 0.386 Mb/s (receive 0.387 Mb/s), 4 Mb/s configured.
Native publisher mean/p95 0.052/0.070 cores, peak 81.36 MiB; watcher
mean/p95 0.292/0.366 cores, peak 982.47 MiB. Relay mean/p95
0.016/0.020 cores, peak 32.59 MiB. Source produced 8682 frames of
9000 nominal; the decoder's full-run stats reported 263 late frames
and one stall (including warmup). The camera cadence narrowly misses
the ≥29 fps target. Sample scheduling was nominally 1 Hz, with 316
process samples in the steady interval as catch-up samples followed
delays; time-weighted cumulative CPU differences are reported in the
aggregate to avoid overweighting such bursts. The checked-in runner
now skips overdue sampling ticks.

### Mac sub-result table vs DESIGN §5.3 adapted thresholds

The reference results below use decode-only for native receive and the
direct painted-timestamp observer for browser receive. The earlier
rAF-only measurements and both complete repeats remain in the aggregate.
The 30 fps camera check applies ≥29 fps and ≤3 s p95 join;
its 1 s window, missing/late, latency, resource and actual payload values
are retained as additional diagnostic checks. Native receive does not
qualify the Fedora display or native-renderer timing cells.

| Mac host check | 1080p60 browser → native | 1080p60 native → browser (paint retry) | 1080p30 native → browser (paint retry) |
| --- | --- | --- | --- |
| Effective geometry | **FAIL** 1920×1072 | PASS 1920×1080 | PASS 1920×1080 |
| Distinct fps ≥57 / ≥29 | **FAIL** 41.81 decoded | PASS 59.63 painted | **FAIL** 28.89 painted |
| ≥55 fps in ≥95% of 1 s windows (camera diagnostic ≥29) | **FAIL** 0% | PASS 97.00% | 87.67% diagnostic miss |
| Missing/late ≤5% | **FAIL** 30.32% | PASS 0.62% | 4.88% diagnostic |
| Fresh joins median / p95 (n=5), ≤3 s | PASS 112 / 744 ms | PASS 37 / 41 ms | PASS 302 / 352 ms |
| Input → observation p95 ≤300 ms | PASS 14.38 ms decode-only | PASS 115.82 ms canvas paint | 129.64 ms canvas paint |
| Same-host alignment bound ≤ frame | PASS 4.35 ms | PASS 4.04 ms | PASS 4.19 ms |
| Payload 5–10 Mb/s at 8 Mb/s target (camera 4 Mb/s control) | PASS 7.003 | **FAIL** 0.718 | 0.386 diagnostic |
| Publisher ≤2 cores / ≤750 MiB (mean / p95; peak RSS) | PASS 0.716 / 0.758; 594.86 | PASS 0.072 / 0.090; 88.84 | 0.052 / 0.070; 81.36 |
| Watcher ≤2 cores / ≤750 MiB (mean / p95; peak RSS) | PASS 0.023 / 0.030; 113.17 | **FAIL** 0.382 / 0.431; 1019.13 | 0.292 / 0.366; 982.47 diagnostic miss |
| Effective codec / encoder → decoder | `avc3.640028` High L4.0; OpenH264Rs SW → VideoToolbox HW | `avc3.64002a` High L4.2; VideoToolbox HW → FFmpeg SW | `avc3.640028` High L4.0; VideoToolbox HW → FFmpeg SW |
| Digital Mac sub-result | **FAIL** | **FAIL** | **FAIL** |

The payload rates are application payload, not network throughput. Native
consumer does not expose actual byte counts in its API, so the browser →
native row uses encoder output bytes. The initial supervisor did not
export the relay PID to the runner, so relay resource samples are present
for VP8 and the direct-paint retries only. The initial browser → native
scorer reconstructs the interval start from the first resource sample plus
30 s; its original online summary retained the exact interval-scored
frame/window values, and the calibrated latency and missing/late scores
agree to reported precision. All actual transports negotiated WT /
`moq-lite-07`. Wire traffic counters, higher rungs, independent publish and
receive bandwidth adaptation, concurrent publisher selection, and actual
Fedora services are deferred as specified above. No claim of a viable
Linux renderer or portal capture path follows from these controls.

### Evidence and reproduction

- [Sanitized S4 aggregate](../../experiments/moq-media/results/s4-video-summary.json)
- [S4 native CLI](../../experiments/moq-media/src/bin/native-video.rs)
- [S4 experiment runbook](../../experiments/moq-media/README.md)

Raw per-trial JSONL, browser Media domain properties, process samples,
clock pings and native logs remain gitignored under
`experiments/moq-media/results/raw/s4-final-*`,
`results/raw/s4-paint-*`, `results/raw/s4-vp8-vp8` and
`results/raw/s4-probe*`. Each completed run has incremental aggregate
JSON, with the scorer retaining all completed repeats. Reproduce the
sanitized aggregate with `node summarize-video.mjs s4-final s4-vp8 s4-paint`
from the experiment directory. Final input validation guards and
sampling/interrupt cleanup improvements do not change the measured chart
or codec path. The initial supervisor script was edited while running
and ended with a shell parse error after all three rows completed;
its EXIT trap drained the relay and deleted the certificates. The VP8
and direct-paint supervisors exited normally, with the latter completing
its drain at 00:14:06 PST.

Elapsed effort: source/API and adapter review 23:37–23:43 PST
(2026-12-31); primary matrix 23:43–00:00; VP8 and observer adaptation
00:01–00:02; painted retry matrix 00:02–00:14 PST (2027-01-01).
Elapsed times include measurement waits. No prohibited custom media
stack work was required. The actual Fedora capture/permission/renderer
path, Linux hardware evidence and subsequent quality/adaptation checks
remain outstanding and independently blocked.

### Final verification and cleanup

At 00:15 PST, the experiment's locked all-target Cargo check and
all-target Clippy with warnings denied passed. Cargo formatting, browser
and Node JavaScript syntax checks, shell syntax and the locked
`npm ci` passed; npm reported its existing fsevents install-script
allowlist warning and zero vulnerabilities. The release native video
binary rebuilt with the final guards. Final fresh-join smoke
`s4-closeout` (00:15:38–00:15:56) joined browser → native in
115.83 ms and native → browser in 333.14 ms, with expected effective
geometry, no errors and `moq-lite-07` WT in both directions. This
smoke verifies the final harness and is excluded from the performance
matrix.

Root locked Cargo metadata still contains only chat-core,
client-transport and server. The experiment remains outside the root
workspace, and root Cargo manifests/lockfile have no changes. Only
experiment files and this Spec 009 validation record changed. At
00:16 PST all experiment relays and native/browser runners were gone;
ports 4443 TCP/UDP, 4444 TCP/UDP and 5179 TCP were clear and generated
certs/ was absent. No test CA, Docker router, external relay or physical
capture permissions were used. All raw logs are ignored. No commit
was made. Total elapsed S4 time was approximately 39 minutes, including
five 300 s steady intervals, warmups, join trials, the short VP8
control, and checks; Wayland proof remains the later Fedora phase.

## Gate 4 · S5 synthetic game-audio routing (Mac host control)

**Gate 4 is BLOCKED on this Mac.** The host experiment exercises selected
synthetic broadcast transport and decoded A/V timing under DESIGN §5.4.
The required Fedora graph, capture, permission and lifecycle observations
remain outstanding. The host sub-results below apply to this transport
control.

### Environment and procedure

S5 began approximately 00:17 PST on 2027-01-01, on
`roomchord/spec-009-moq-media-spike` at S4 commit `948be71`. Host macOS
27.3.1 (26C91), Apple M6 arm64, Rust 1.100.1, Node 26.15.1. It uses the
existing pinned Hang 0.22.7, moq-audio/moq-video/moq-mux 0.22.11 and
moq-net/moq-tokio 0.22.6. The audio backend is the same default Opus
backend used in S3 (kodecs-opus), with 48 kHz stereo, 128 kb/s requested,
20 ms frames, default codec tuning, legacy Hang container and OpusHead.
The effective catalog advertises two channels and 48 kHz. All media
connections use the S1 standalone relay on loopback 4443, scoped leaf
trust, system roots disabled, WebSocket disabled, no reconnect, and
WebTransport / `moq-lite-07`. There is no physical capture device or
OS audio permission involved.

The publisher generates three distinct numbered synthetic pulse/noise
fixtures, with independently selected `game.hang`, `unrelated.hang`
and `mic.hang` broadcasts and `audio/main` renditions. The game audio
producer runs in the same native process as the S4 video publisher; a
separate native control publisher runs both other sources. The primary
watcher requests only the game broadcast and S4 video broadcast. The
short independent diagnostic subscribes to both other broadcasts.
The actual PCM detector sees both channels, and uses the higher
correlation amplitude at each of the three carrier frequencies. Each
100 ms pulse contains the numbered counter in three frequency-coded
digits. Carrier frequencies are 400, 800 and 1200 Hz. A 0.08 amplitude
threshold plus confident digit classification identifies pulse onset and
ID. For attenuation, measure the maximum three-consecutive-20-ms-window
median correlation for unwanted carriers relative to the selected
sustained pulse median, with quiet-window noise levels calibrated from
the decoded samples and positive subscribed control. Retain maximal
single-window correlation levels separately to show onset/offset codec
spectral transients.

The S4 1920×1080@30 H.264 chart uses the same video generation and
VideoToolbox encode/decode path with its fixed 4 Mb/s target. Chart
generation timestamp and the audio half-second impulse schedule share
the host epoch; scheduled audio ticks use a monotonic interval anchored
to the epoch. Match each expected pulse ID to its actual decoded onset.
Validate video frame ID and low 32-bit burned-in source timestamp, then
pair each pulse with the nearest source video generation timestamp
within 34 ms. Skew is the absolute difference between the decoded video
callback time and the decoded audio onset time for those pairs. This
matches by source time independently of arrival order. Digital audio
decode-detector and video readback timestamps exclude audio-device
buffering and physical display scanout. Native processes share the OS
epoch, and the S3 conservative clock bound (twice the sum of one ms and the
worst reported runner Date/performance offset) is retained.

The S5 Mac minimum is one 300 s video-only steady interval and one
300 s video-plus-game interval, each after at least 30 s warmup, with
five independent game-only watcher joins. This is a reduced repetition
count from DESIGN §4 (three steady repeats and ten joins).
Use S4's cumulative CPU-time and summed process-tree RSS method at 1 Hz,
no idle subtraction. The dedicated unrelated/mic publisher's cost is
separate from the matched publisher comparison. Native VideoToolbox
service activity outside the observed process trees is unaccounted for.
Application payload is measured from the game consumer's encoded byte
counter; separate partial macOS socket-traffic snapshots are logged as
network diagnostics.

### Fedora reference cells

| Required DESIGN §5.4 proof | Status | Missing environment/evidence |
| --- | --- | --- |
| Real game process selected via existing PipeWire per-app capture | BLOCKED | Graphical Fedora Wayland session, real game/test process and anonymized node graph/source labels |
| Unrelated process exclusion on actual OS routing | BLOCKED | Independently routed unrelated audio process |
| Mic accidental-capture exclusion | BLOCKED | Separate microphone signal on the real capture graph |
| Game node stop/restart lifecycle | BLOCKED | Actual PipeWire node removal and new node selection |
| Revoke/stop capture within 1 s of notification | BLOCKED | Real OS revoke event and last capture/publication timestamp |
| Restart reselects only intended source | BLOCKED | Explicit intended-node selection after Fedora process restart |
| Distinguish a global-monitor diagnostic from per-app capture | BLOCKED | Actual graph and source identification on Fedora |

No custom audio graph engine or alternate capture stack is involved.
The synthetic publisher route disable/recreation only establishes the
host transport selection behavior. Decision 022 remains conditional.

### Probe and effort record

Initial source/API and implementation review 00:17–00:20 PST. The first
short probe attempted subscription before the scheduled game route was
announced and returned `unroutable`; the runner then waits until the
route is published before watcher start. A second short probe ran
00:20–00:21 PST with eight seconds steady, two fresh joins and a short
diagnostic. It decoded 16/16 game impulses, detected both unwanted
sources on their explicit control subscriptions and verified no game
frames after disable. The probe exposed 20 ms tick phase jitter from
rounding wall time, addressed by anchoring the monotonic source interval
to the scheduled start epoch. Probe raw data remains ignored, including
the failed first attempt. Neither probe is included in the final
performance matrix.

### Mac sub-results vs DESIGN §5.4 bars

Final run `s5-final` started 00:21:45 PST. Video-only steady
00:22:19–00:27:19; combined steady 00:27:54.5–00:32:54.5.
Both provided 300 process-tree samples at 1 Hz. The game source and both
control publishers each wrote 600 scheduled numbered impulses in the
combined interval. There were 15,000 decoded 960-sample stereo frames,
14,400,000 samples per channel and zero decoder errors. The 48 kHz
stereo effective payload rate is derived from 4,814,603 bytes over
14,999 inter-frame intervals. Native hardware VideoToolbox H.264 High
L4.0 (`avc3.640028`) encode and decode both logged
`hardware=Some(true)` on the actual sessions.

| Mac synthetic sub-result | DESIGN adapted bar | Measured | Status |
| --- | --- | --- | --- |
| Game audio effective stereo Opus | 48 kHz, two channels | 48 kHz, stereo, 128 kb/s configured, 20 ms packets | PASS |
| Game audio payload | 48–160 kb/s | 128.40 kb/s received application payload | PASS |
| Game-only fresh joins | p95 ≤2 s, n≥5 | median 20.46 ms, p95/max 301.42 ms (n=5) | PASS |
| Scheduled input → decoded audio onset | p95 ≤250 ms | median 4.48 ms, p95 5.56 ms, max 6.48 ms; clock bound 6.89 ms | PASS |
| Late/missing numbered impulses | ≤1% | 0/600 (0%), no duplicate or unexpected IDs | PASS |
| Unrelated-app sustained signature | ≥40 dB below game or undetectable | 50.09 dB below game (0.001091 versus 0.348874 selected) | PASS |
| Mic sustained signature | ≥40 dB below game or undetectable | 60.71 dB below game (0.000321 versus 0.348874 selected) | PASS |
| Positive diagnostic control | Both other signatures detectable | Unrelated and mic IDs 1–4 each; pulse medians 0.346745 and 0.350524 | PASS |
| Absolute A/V decode-callback skew | p95 ≤80 ms | median 5.11 ms, p95 6.60 ms, max 27.03 ms (600/600 matched) | PASS |
| Added publisher CPU | ≤0.5 logical core | +0.02763 core (0.06806 → 0.09569) | PASS |
| Added publisher peak RSS | ≤100 MiB | +4.66 MiB (82.28 → 86.94) | PASS |
| Synthetic disable | No payload after 1 s | 0 frames, 0 impulses, bytes unchanged at 5,353,960 through pre-restart window | PASS |
| Fresh subscription after synthetic restart | Only intended game source | Game IDs 678–683 consecutive and matched restarted publisher; unrelated/mic 62.12/68.08 dB below game | PASS |

The five fresh join times were 25.42, 17.99, 16.27, 301.42 and
20.46 ms. The onset and confident digit timestamps coincided for these
600 steady impulses. Scheduled generation lag p95 was 3.07 ms
(max 4.01 ms); actual-write-to-detector p95 2.78 ms. The conservative
native clock bounds were 4.27 ms for video-only and 6.89 ms combined.
The audio and video observations are digital callbacks within these
bounds. The video frame paired to an impulse had a median source
timestamp offset of −15.69 ms (nearest source frame, within one 30 Hz
frame); skew uses the two observed callback times. All 600 matched
pairs contribute to the skew percentile.

Isolation uses the sustained marker rather than a single FFT-like
window. With the selected pulse median 0.348874, the effective 40 dB
correlation threshold is 0.003489, and neither unwanted sustained
signature reached it. In quiet windows of the game subscription,
unrelated/mic p95 sustained amplitude was 0.00002925/0.00002818.
The short diagnostic's corresponding quiet p95 was
0.00002965/0.00026489, with fully detectable numbered pulses above
0.34 amplitude. Maximal single-window unwanted amplitudes were
0.010600 (30.35 dB below selected) and 0.005926 (35.40 dB below
selected), including codec spectral transients at pulse boundaries.
No single window reached the pulse detection threshold 0.08 for
either unwanted source. The sustained signature test, positive control
and full game sequence support Mac synthetic subscription isolation.

### Matched resource and disable observations

| Steady process tree | Video-only mean/p95 cores | Video-only peak MiB | Combined mean/p95 cores | Combined peak MiB |
| --- | ---: | ---: | ---: | ---: |
| Native video/game publisher | 0.06806 / 0.07008 | 82.28 | 0.09569 / 0.10012 | 86.94 |
| Native watcher | 0.03104 / 0.04003 | 36.53 | 0.04652 / 0.05024 | 40.94 |
| Separate unrelated/mic publisher | — | — | 0.04850 / 0.05044 | 30.80 |
| Standalone relay | 0.01605 / 0.02007 | 30.72 | 0.02666 / 0.03013 | 39.80 |

The baseline video decoded 30.000 fps and the combined run 29.997 fps.
Video application payload 0.37210 and 0.37192 Mb/s respectively, fixed
4 Mb/s configuration. These match S4's low-complexity chart control;
this is no additional G3 payload-capability validation. Partial
`nettop -n -P -x -L 1 -J bytes_in,bytes_out -p <pid>` counters
sampled two times in each steady interval independently from media
payload: baseline measured 4,823,316 publisher outbound bytes in
98.94 s and combined 6,825,765 in 101.87 s. Watcher inbound bytes
4,820,364 and 6,824,391 respectively. These are partial socket traffic
diagnostics, not full-interval link rates. The control publisher
continued generating both tracks during the steady run, with no
steady control subscription demand.

The game route was withdrawn at 00:32:56.503, 19.52 ms after the last
decoded payload callback. The old game consumer reported upstream
`moq: unroutable` 10.29 ms after withdrawal. From one second after
withdrawal until restart at 00:33:00.503 it received no game payload
or impulses; counter stayed at 5,353,960 bytes. A fresh game-only
subscription after recreation detected IDs 678–683, verified against
the restarted publisher's records, with the other signature levels
62.12 and 68.08 dB below the selected amplitude. The observer records
the upstream terminal route error explicitly. This demonstrates the
synthetic publication/selection lifecycle and leaves the real OS
revoke/restart cells blocked.

### Evidence, verification and cleanup

- [Sanitized S5 aggregate](../../experiments/moq-media/results/s5-game-summary.json)
- [Synthetic fixture and detector](../../experiments/moq-media/src/game_audio.rs)
- [Native S4/S5 CLI](../../experiments/moq-media/src/bin/native-video.rs)
- [Matched runner](../../experiments/moq-media/game-matrix.mjs)
- [Runbook](../../experiments/moq-media/README.md)

Reproduce the aggregate with `node summarize-game.mjs s5-final` from
the experiment directory. Raw per-peer JSONL events, stderr, CPU/RSS
samples and partial socket counters remain ignored in
`results/raw/s5-final-game/`. The default replay command runs the
same local S1 relay setup with a fresh `VIDEO_ID` and
`VIDEO_ROWS=game`. Final combined trial including disable/rejoin
finished 00:33:04; supervisor exited successfully at approximately
00:33:17 after relay drain and certificate removal. Review, adaptation,
probes and complete measurement runs took approximately 17 minutes
including the two full five-minute intervals and warmups. No custom
codec or graph engine was needed.

The locked experiment all-target Cargo check, all-target Clippy
(`-D warnings`), formatting check, Node syntax checks and shell syntax
check passed. Root locked Cargo metadata contains only chat-core,
client-transport and server, excluding this experiment. Root manifests,
lockfile and production files are untouched. Ports 4443 TCP/UDP, 4444
TCP/UDP, 5179 TCP were clear and generated `certs/` absent. No native
runners, measurement runner or relay remained. The experiment used no
global trust installation or external network path. No commit was made.

**G4 remains BLOCKED pending Fedora reference proof**, with all listed Mac
synthetic transport sub-results meeting their adapted thresholds.

## Gate 5 · S6 mobile desk research

**Gate 5: BLOCKED overall.** Foreground browser voice on both platforms and
mobile shell packaging have documented starting points. The native iOS voice
adapter is credible on paper. Android has a published native SDK and codec
backend, but the native receive surface and full-duplex audio integration
still need confirmation on a phone. No essential mobile impossibility was
established. Decision 022 remains conditional; no LiveKit comparison is
triggered by this research alone.

### Scope, evidence and baseline

Research requested for the 2026-12-31 PST snapshot. Actual direct source
retrieval took place just after midnight, **2027-01-01 PST** (see effort
record). All cited release dates below precede the requested cutoff; mutable
documentation reflects the retrieved state, and its exact state at midnight
is UNKNOWN. Dates in release metadata are UTC unless specified. Source IDs
M01–M49 below carry the same actual access date. This supersedes treating
the DESIGN §2 snapshot as proof of a working mobile SDK. The relevant risk
is in the actual DESIGN §2, §5.5 and §8 (the current §7 is Fedora handoff).

- **DOCUMENTED** means a source describes an API, supported target, known
  issue or proposed integration. **PROVEN** in this section applies only
  to directly observed registry/repository metadata, package contents or
  local tool availability. Existing desktop runs remain their own evidence.
  **UNKNOWN** means mobile behavior, performance or integration needs
  testing. All device execution is **NOT executed in S6**.
- Voice-first test scope is bidirectional speaker/microphone, Bluetooth
  hands-free/SCO-class duplex and wired headset. Video and screen are
  receive-only from a desktop publisher. Camera and screen publication
  adapters are recorded for longer-term §5.5 feasibility, outside this
  first mobile trial. No mobile release floor has been accepted.
- Candidate pins are the tested S1/S2 relay and Rust transport 0.22.6,
  JS net 0.22.3, hang/publish 0.22.2, watch 0.22.1, Rust hang 0.22.7 and
  moq-audio/moq-video 0.22.11. S1/S2 negotiated moq-lite-07 on desktop.
  SDK wrapper and binding release numbering is independent; mobile
  interoperability with those exact pins is UNKNOWN.

**DESIGN §5.5 evidence bar (verbatim):**

> **PASS (feasibility only).** Both platform rows cite a released or pinned upstream starting point for transport + media and a documented native adapter path for audio capture/playback and camera/decoder/rendering, plus a conditional path for OS interruptions/fallback and a runnable future device test for each. Explicitly distinguish untested lifecycle and OS policy from documented limitations. **FAIL:** authoritative evidence rules out an essential mobile path, or all viable routes require prohibited custom subsystems/exceed the glue cap. **BLOCKED:** critical question cannot be answered from available sources and needs device/vendor confirmation; name the device/OS, missing proof and next procedure. There is no desk-research latency or CPU result.

The five rows operationalize this bar. A PASS is a row-level feasibility
finding under the stated candidate scope, while physical device acceptance
remains UNKNOWN for every row.

### Sourced mobile feasibility matrix

| Candidate | API availability and limits | Upstream transport/media artifact | Permission, lifecycle and routing | Fallback | §5.5 verdict and remaining proof |
| --- | --- | --- | --- | --- | --- |
| iOS Safari Hang client | DOCUMENTED: Safari/iOS and WKWebView WT 26.4+ (BCD mirror); current BCD iOS 27.3. JS package floor WebKit 17.4 via WS; audio WebCodecs 26+, video decoder 16.4+. WT stalls remain open; pinned net blocks WebKit and iOS. WSS supported. [M01–M09] | PROVEN: npm net 0.22.3, hang/publish 0.22.2, watch 0.22.1; monorepo MIT OR Apache-2.0, net published 2026-12-24. Publish/watch package support and libav code inspected; DOCUMENTED Opus fallback with separate LGPL-2.1+ libav. [M05–M09] | DOCUMENTED: HTTPS mic consent and gesture/unlock; Safari user/OS routing, mute/unmute; WKWebView requires app capture permission. Native AVAudioSession is an app API, so browser-controlled speaker/mic, HFP or wired behavior and locked/background duplex are UNKNOWN. Receive video via supported WebCodecs. [M10–M12,M33–M35] | DOCUMENTED: upstream WSS/QMux via auto on WebKit; TCP HOL delay, no QUIC migration. UNKNOWN actual 10+ minute playout, reconnection, Opus on older floor. [M05–M07,M13] | **PASS (feasibility documented)** foreground WSS path with native iOS adapter below as lifecycle alternative. UNKNOWN real iPhone iOS 17.4 (fallback compatibility), 26.4 and latest 27.3 routes, codec and long session; use procedure I. Forced WT is a diagnostic only. |
| Android Chrome Hang client | DOCUMENTED: BCD mirrors Chrome WT 97, audio encoder/decoder and video decoder 94 to Android and Android WebView. Upstream JS floor Chrome 119; latest BCD Chrome Android 159. WSS supported. No Android-specific stall established in reviewed sources; sustained transport and OEM WebView parity UNKNOWN. [M01–M09] | PROVEN: same npm packages/version/license as iOS, source UA gate permits Chromium on Android with API available. [M05–M09] | DOCUMENTED: browser HTTPS mic permission, autoplay policy and hidden/frozen/discarded page lifecycle; WebView must grant capture only after host runtime permission. Browser uses OS routes and cannot guarantee native app foreground service ownership. Native focus/SCO controls below; actual speaker, Bluetooth duplex, wired and lock behavior UNKNOWN. [M10,M11,M36,M37] | DOCUMENTED: auto WT/QUIC then WSS/QMux candidate for UDP loss; WSS may incur HOL. UNKNOWN mobile fallback latency and Wi-Fi/cellular continuity. [M05–M07,M13] | **PASS (feasibility documented)** released media/transport and documented native adapter candidate below. UNKNOWN physical Android Chrome 119/current 159 and corresponding System WebView; procedure A. |
| iOS native XCFramework voice | DOCUMENTED: native Rust transport WT/QUIC and WSS (desktop S1), independent of WebKit API floor. Swift FFI binds transport/Hang frames and codecs, VideoToolbox; iOS 16+ device and simulator. Native AVFoundation/AVAudioEngine or Rust CPAL for audio; direct Rust moq-video capture on iOS documented; receive CVPixelBuffer via native surface. [M14–M22,M32–M35] UNKNOWN actual native transport selection and device DSP/routing. | PROVEN: moq-swift tag 0.22.1 (2026-12-20), moq-swift-ffi tag 0.22.11 (2026-12-26), exact moq-ffi-v0.22.11 XCFramework release asset and SwiftPM checksum (see below). Repository license Apache-2.0, Rust FFI/audio/video crates MIT OR Apache-2.0. DOCUMENTED Swift wrapper maintenance-only and codec-only FFI; device I/O outside binding. [M14–M22] | DOCUMENTED: mic usage string and consent, AVAudioSession playAndRecord + voiceChat, defaultToSpeaker, HFP and wired routing, background audio mode, interruptions/deactivation and resume recommendation; AVAudioEngine I/O with native voice processing candidate. Receive video through VideoToolbox/native view; no camera permission needed for receive-only. UNKNOWN physical duplex, lock, route and acoustic processing. [M32–M35] | DOCUMENTED: native moq-tokio WSS candidate, use explicitly trusted WSS or verify automatic fallback, independent of chat. UNKNOWN XCFramework-specific WSS behavior and restoration after interruptions. [M14,M22,M13] | **PASS (feasibility documented)** released starting point plus existing OS and Rust adapter APIs; device and packaging proof BLOCKED on iPhone iOS 16 and current 27.3; procedure I. Prefer Rust-owned audio/transport and native session management over relying on new features in frozen Swift wrapper. |
| Android native moq-video voice | DOCUMENTED: Rust moq-tokio transport, moq-audio Opus and CPAL AAudio (or Kotlin AudioRecord/AudioTrack), moq-video MediaCodec feature requires API 26; H.264 software/hardware decoder candidate and HardwareBuffer output. CameraX/Camera2 available but upstream Android camera/screen capture and Surface integration unfinished. [M19–M22,M24–M29,M38–M43] WSS native candidate; UNKNOWN actual hardware render/duplex. | PROVEN: moq-video/moq-audio 0.22.11 crates (2026-12-26), monorepo tag and no standalone moq-video release at queried tag; moq-ffi-android 0.22.11 AAR is published (HTTP 200, 43,446,708 bytes) and POM MIT OR Apache-2.0; Kotlin wrapper 0.22.1 Maven metadata 2026-12-20. DOCUMENTED API 26 targets arm64-v8a, armeabi-v7a, x86_64; maintenance-only Kotlin wrapper. [M19–M28] | DOCUMENTED: RECORD_AUDIO runtime permission, AudioRecord/AudioTrack or AAudio with communication attributes; foreground microphone service from visible activity, audio focus, Bluetooth permissions and setCommunicationDevice/API 31 or legacy SCO. Native video surface path and AEC FFI exposure parked. UNKNOWN OEM focus/route/lock behavior, actual codec hardware and render glue cost. [M25–M29,M38–M43] | DOCUMENTED: direct Rust WSS/QMux candidate (S1); mobile FFI/JNI connection fallback and switching UNKNOWN. [M13,M22,M24] | **BLOCKED**: need physical arm64 Android API 26+ (also API 31+ routes and API 34/35+ lifecycle) to establish native audio + decoder-to-surface integration without custom media subsystems. Emulator/build smoke would remain BLOCKED for native acceptance. Procedure A; no authoritative impossibility found. |
| Tauri mobile packaging (iOS + Android) | DOCUMENTED: Tauri 2 uses native WKWebView/Android WebView (transport support per browser rows); Rust commands and Swift/Kotlin mobile plugins; platform codec/device APIs usable from native side. UNKNOWN native media build and linkage on either platform. [M01,M30,M31,M44] | DOCUMENTED: Tauri mobile prerequisites/plugin and distribution docs, existing desktop spike Tauri 2.13.1 / tauri-build 2.8.1 (experiment tauri-harness/Cargo.toml); iOS SwiftPM and Android Maven coordinates above are released. PROVEN no mobile toolchain/target here (availability probe below). UNKNOWN exact compatible mobile Tauri version/build. [M14–M28,M30,M31,M44] | DOCUMENTED: Xcode signing, Info.plist microphone and background audio, Android SDK/NDK, manifests, runtime mic/BT and foreground service permissions; embed OS-native audio and video view. UNKNOWN webview capture delegation, lifecycle and route integration. [M30–M44] | DOCUMENTED conditional architecture: Rust transport owns WT/WSS, webview UI sends control/status; browser fallback available if using JS media path for a browser test. UNKNOWN installed app fallback performance. [M05,M13,M30,M31] | **PASS (feasibility documented)** packaging/plugin mechanism only; iOS signed build and Android APK/native plugin on real devices BLOCKED. Run procedures I/A including Tauri-specific steps. |

### Upstream artifact and risk findings

1. **Safari WT remains a known upstream risk.** BCD and WebKit's shipping
   announcement establish 26.4 as the API floor; BCD mirrors that floor
   for iOS and WKWebView. BCD currently lists Safari iOS 27.3 (released
   2026-12-14, WebKit 626.1.17). MoQ issue #2388 remains open (updated
   2026-12-25 UTC); upstream Safari 26.5/macOS measurements froze after
   approximately 6,500–7,200 incoming unidirectional streams (~1.5–2.5
   minutes), even foreground, with the session and probe still live.
   WebKit #319818 is NEW/open, last changed 2026-11-17. WebKit #317084
   was moved to Apple tracking, with a separate connection MAX_DATA
   stall report. No shipped fix confirmed in the retrieved sources;
   exact cause and actual iPhone behavior UNKNOWN. MoQ PR #3655 merged
   2026-09-13 as a workaround, and the released net 0.22.3
   `package/connection/browser.js` explicitly rejects WebKit non-Chromium
   and iOS UA (including iPad desktop UA) before checking the transport
   path. The default expected transport is WSS/QMux even on newer iOS.
   WebKit's documentation of HTTP/2 WT is distinct from the relay's
   WSS/QMux fallback; no HTTP/2 media fallback assumed. [M01–M07,M45,M46]
2. **Chrome rollout and codec floors differ from library floors.** Chrome
   Android WT 97 is documented shipping support (not an origin trial);
   the library requires 119+ for other JS APIs. BCD reports current
   Android Chrome 159 (2026-12-08). Android WebView mirror represents
   engine capability, with installed component version and host
   permission delegation to verify. WebCodecs APIs are not a guarantee
   of a particular codec configuration or hardware path. Safari 17.4
   library floor lacks the AudioEncoder/Decoder interface per BCD;
   inspect fallback and actual Opus support. The published publish
   support module marks unavailable native Opus encode as partial and
   the capture bundle references libav; watch support has similar
   decoder probing. The libav dependency's LGPL terms need later
   redistribution review. Start Opus mono 48 kHz/20 ms and H.264 receive
   chart; log codec profile, exact audio sample rate, software vs
   hardware and effective decoder on each phone. [M01–M09,M37]
3. **Actual iOS artifact is MoqFFI, not a standalone Hang XCFramework.**
   The org repo listing and direct endpoints for moq-dev/hang and
   moq-dev/moq-video returned no standalone repos (404); hang and
   moq-video live in the moq monorepo. The `hang.live` repo is archived.
   Swift mirror repos have tags but their GitHub releases/latest
   endpoints returned 404. Tags API gives wrapper 0.22.1 at
   `f533a24437e19d94c0f7732fedde2f12a22a73a1` and raw FFI 0.22.11
   at `776289276cb2e5eb71d71f5c12497ad143feb602`. Wrapper's tagged
   Package.swift accepts FFI from 0.22.5 up to next minor. FFI manifest
   links the actual monorepo release asset
   `MoqFFI.xcframework.zip` (52,834,395 bytes, published 2026-12-26
   07:36:27 UTC; SHA-256
   `2463f2c96bbf98c796a923d933292239801cdcfb0b9957d25b528b829b711f6d`
   matches release metadata). iOS 16 is the package floor, even though
   browser WT requires 26.4. Swift wrapper maintenance-only per upstream
   docs. FFI Cargo manifest includes codecs and transport, no capture or
   playback features: the application must provide the audio device
   adapter; upstream Swift example accepts encoded audio packets and raw
   video. A separate Rust moq-audio capture/playback path uses CPAL,
   which documents iOS CoreAudio and Android AAudio. Direct Rust
   moq-video documents AVFoundation camera and ReplayKit own-app screen
   capture, and has an iOS SwiftUI capture probe in source; on current
   mobile scope receive-only uses decoder + native rendering. These
   findings qualify DESIGN §2's Swift XCFramework assumption. No app
   SDK end-to-end smoke was run. [M14–M23,M47]
4. **Android artifact is real but is a codec/transport binding, not a
   released standalone moq-video Android app.** The monorepo
   `moq-video-v0.22.11` tag exists; the GitHub release endpoint for
   that tag returned 404. The crate registry publishes Rust source
   0.22.11 (both audio/video 2026-12-26 UTC). Actual release
   `moq-ffi-v0.22.11` includes no direct Android GitHub asset, but
   the upstream Maven AAR endpoint returned HTTP 200 on HEAD with
   43,446,708 bytes and upload timestamp 2026-12-26 UTC. Its POM
   confirms version, packaging aar and dual license; binary contents,
   ABI slices and linkage are documented by Kotlin docs, UNKNOWN
   locally. The tagged FFI manifest enables MediaCodec, no device
   capture/playout. Upstream Android instrumented codec example
   exercises H.264 software emulator round trip and HardwareBuffer
   readback; this is source evidence only. The current upstream
   Android capture work item says the earlier draft #10868 was closed
   2026-12-23 without real phone proof and with a flush deadlock;
   camera/screen integration and native render Surface/JNI lifecycle
   outstanding. A separate parked work item records FFI Android
   HardwareBuffer maps to Unknown and AEC/mixer APIs are not exposed.
   Kotlin wrapper is maintenance-only. Android's native Rust decoder
   path avoids depending on wrapper feature development, but actual
   surface presentation and audio processing integration cost are
   UNKNOWN. This corrects any reading of DESIGN §2 as a published
   standalone Android media SDK or complete mobile capture path.
   [M19–M29,M48,M49]
5. **JS maintenance confirmed.** The registry net latest is 0.22.3,
   published 2026-12-24 17:27:03 UTC, repository directory js/net in
   moq-dev/moq. Upstream documents net for transport, hang for catalog,
   publish/watch for capture/codec/playout, QMux as WS fallback. The
   current packages and repo activity establish a maintained starting
   point. The native wrappers' maintenance-only status is a material
   qualification to the mobile artifact risk. [M05–M09,M14,M24]
6. **Background and interruptions.** Browser permission, autoplay and
   background page lifecycle are documented; continuous foreground
   voice is the browser feasibility scope. Chrome may freeze/discard
   hidden pages; WebKit mic capture can mute and requires permission.
   Actual locked-screen web voice continuity is UNKNOWN, not inferred
   from native capability. Native iOS defaults silence on lock;
   playAndRecord/voiceChat and background audio declaration are the
   candidate changes. Subscribe to route change and interruption
   notifications (on iOS 27+ use documented lifecycle notifications
   where available); pause/mute capture on interruption, resume only
   when app intent/OS permit, reacquire audio format after route switch.
   For Android use MODE_IN_COMMUNICATION, communication audio attributes,
   AudioFocusRequest, handle focus loss/gain, request RECORD_AUDIO
   before starting a microphone foreground service while visible, and
   maintain visible ongoing service notification; Android 14+ while-
   in-use permission restrictions and Android 15+ focus restriction
   apply. API 31+ select/clear communication device, including HFP/SCO
   headset where supported; legacy SCO for older OS, wired/USB and
   built-in routes via OS. Request BLUETOOTH_CONNECT for applicable
   paired device operations on Android 12+. No claim that service or
   background audio mode guarantees uninterrupted network/media.
   [M10–M12,M32–M43]
7. **Resources and ownership.** Thermal throttling, battery drain,
   real audio hardware AEC/NS/AGC, hardware decode under load, route
   switching, OS policy on lock and cellular/Wi-Fi handoff are UNKNOWN.
   Keep Rust core, media session and codecs in the native process
   (or upstream library inside the browser for web clients), audio
   callbacks and video surfaces within native code; Tauri UI commands
   only join/leave/mute/select and metadata ≤2 Hz. Native Rust/Swift or
   JNI/Kotlin may exchange bounded native buffers/handles; no media
   crossing webview IPC. The glue estimate is UNKNOWN until the
   decoder-to-surface and duplex audio adapter are confirmed. Stop if
   a custom renderer, DSP, jitter buffer or maintained fork is needed
   or the remaining DESIGN §8 eight-hour glue cap would be exceeded.
   No decision change on speculative effort.

### Future physical device procedure — NOT executed in S6

These are operator-run acceptance steps for when phones are available.
Use the [existing experiment runbook](../../experiments/moq-media/README.md)
as the pinned desktop peer, fixtures, relay and measurement baseline.
The existing harness is loopback and synthetic-only; a later authorized
mobile adapter and test-LAN configuration are prerequisites, not existing
runnable mobile targets. Keep any work in the experiment boundary.

**Shared setup and scoring (both procedures)**

1. Record handset model, SoC, OS build, browser/WebView version, SDK/NDK
   or Xcode, app/relay lockfiles, audio hardware, headset models, battery
   %/charging state, ambient temperature and network. Test minimum
   candidate OS/browser plus latest supported versions; no implied
   launch floor. Record exact SDK tags, feature flags, cert mode and
   actual negotiated media protocol.
2. On the test host install the existing locked packages:
   `cd experiments/moq-media`, `npm ci`, and
   `cargo install moq-relay --version 0.22.6 --locked --root "$PWD/bin"`.
   Build the locked native peer with `cargo build --release --locked`.
   Use a disposable private LAN DNS name and trusted TLS for both TCP/UDP
   4443 and HTTPS harness; configure a private-LAN equivalent of
   `relay.toml`, never expose the anonymous spike route publicly.
   Start `bin/bin/moq-relay relay.toml` with sanitized logs. Verify
   TCP and UDP reachability from device, distinct peer broadcast paths
   and authorization, and compare desktop controls.
3. Future browser page must expose source=mic and remote playback with
   the pinned Publish/Watch libraries, support probes and counters
   (existing synthetic S2 harness needs this device input/HTTPS adaptation).
   Native adapter must expose same run/peer IDs, effective transport,
   codec, timestamps, route and real device callbacks. Use one
   desktop peer and one device, distinct known non-musical numbered
   impulse sources via physical/acoustic fixture, prevent feedback;
   check audible A→B and B→A. Calibrate clocks/external capture and
   report uncertainty; >10 ms audio or one video frame blocks latency.
4. For each candidate transport, do ten fresh joins after permission/
   gesture, then 30 s warmup and **10 min uninterrupted bidirectional
   voice** with one pulse sequence each direction. Extend Safari to
   15 min (G1), record periodic delivered groups/streams and stalls.
   Repeat at least three independent steady intervals of ≥5 min each
   per scenario under DESIGN §4; the 10/15 min soak complements those.
   Log first actual playout (not merely connect/decode), sequence IDs,
   missing/late pulses, payload kb/s, longest silence/stall, actual
   transport from client and relay, reconnection reason, audio route,
   sample rate and codec. Sample process-tree CPU at 1 Hz (100%=1
   logical core), mean/p95 and peak RSS against own idle; record
   temperature/state, battery delta and hardware codec attribution
   using platform profiler, with shared process caveats.
5. Repeat clean, shaped (20 ms delay each direction, 1% random loss)
   and UDP-only blocked with trusted TCP control. Record measured
   shaping counters in both directions. Identify WT/QUIC vs WSS/QMux
   from actual client/relay logs rather than JS API presence; explicitly
   select WSS for diagnostic and verify automatic path independently.
   Restore UDP and fresh join; switch Wi-Fi to cellular and back using
   a reachable private test endpoint, log path change/disconnect and
   recovery. Reject deliberately untrusted cert on both transports,
   log attempted fallback separately. Do not disable validation.
6. **Gate 1 bars, both directions**: clean join p95 ≤2 s, input-to-
   playout p95 ≤200 ms, ≤1% late/missing, 20–64 kb/s payload per
   voice track; shaped ≤300 ms p95 and ≤3% late/missing; browser
   incremental mean CPU ≤75% of one core and incremental peak RSS
   ≤300 MiB. UDP blocked must report WSS and play both ways within
   5 s from join, steady p95 ≤350 ms and ≤3% late/missing, fresh WT
   after restore on WT-capable path. Safari supported WSS mode must
   meet same steady fallback bars and have no stall >1 s. Safari WT
   diagnostic is separately scored and never used to relabel WSS.
   Native comparative G2 guard: clean same timing, ≤1 core mean CPU,
   ≤450 MiB peak RSS; route switch ≤2 s without app restart. These
   are proposed spike bars, not mobile release SLOs. Record
   interruption/foreground resume separately; proposed diagnostic
   target ≤5 s after OS permits resume (G1 fallback join budget),
   intentional OS-imposed pause explicitly timed, no unconsented
   capture after mute/revoke. No thermal/battery numeric bar in DESIGN;
   record actual sustained changes and OS warnings.
7. From desktop publish H.264 1080p30 moving camera-shaped chart
   then 1080p60 screen chart while voice continues. On phone receive
   only, confirm distinct rendered frame IDs and decoder backend, no
   media in Tauri IPC, measure drops/render latency and thermal
   impact; compare G3 camera ≥29 fps/join ≤3 s and screen ≥57 fps,
   ≥55 in 95% of windows, ≤5% late/missing, join ≤3 s, p95 latency
   ≤300 ms as diagnostic reference. Record hardware limits and
   unavailable render timing explicitly. Stop video and verify voice
   continues. Teardown relay, temporary test credentials, shaping,
   captures, permissions and service/session.

**I. iOS Safari, native and Tauri (physical iPhone)**

1. Obtain iPhone on candidate 16 (native floor), 17.4 (browser
   fallback floor), 26.4 (WT API floor) and current 27.3 where
   available. Open the private HTTPS page in Safari; tap Join,
   grant mic, unlock audio, log support and actual WSS. Deny/regrant
   consent in a separate trial, verify capture stops on revoke.
2. Follow shared steps 3–6 with default automatic WSS, explicit WSS,
   and optional bounded WT diagnostic on 26.4+ if upstream offers
   a supported bypass of its UA gate. Otherwise mark forced WT
   BLOCKED and use upstream issue reproducer only in a future
   authorized run. Require 15 min continuous supported mode, note
   time and incoming stream count if stalling. Repeat in WKWebView
   with host app's Info.plist permission and capture delegate.
3. Native install path (future Xcode project): on a Mac with full
   Xcode, add SwiftPM package moq-dev/moq-swift exact 0.22.1 and
   resolve moq-swift-ffi 0.22.11, check checksum and arm64 device
   slice. Select signed physical device target, set iOS 16 minimum,
   NSMicrophoneUsageDescription and audio background mode only for
   active voice, Build & Run in Xcode. Use upstream Swift connect,
   publish and subscribe example as codec/transport control; connect
   actual PCM via AVAudioEngine/voice-processing I/O or direct Rust
   moq-audio CPAL, and use native VideoToolbox surface view. Log
   real audio I/O and actual codec; if Swift FFI lacks the needed
   device/DSP interface, use direct Rust rather than inventing one.
4. For Tauri, install prerequisites from M30/M31, use the future
   mobile spike shell with `cargo tauri ios init`, configure signing
   and permissions in generated Xcode project, then
   `cargo tauri ios dev --open` and select physical device in Xcode.
   Test release with `cargo tauri ios build` using authorized signing.
   Keep native adapter in Rust/Swift plugin, raw media outside
   webview IPC; inspect metadata events and command schema.
5. Set AVAudioSession playAndRecord + voiceChat, allow HFP (legacy
   allowBluetooth where required), defaultToSpeaker; activate on
   explicit join. Perform shared 10-min/15-min runs; then at 2 min
   on a separate lifecycle run press Home/switch apps for 60 s,
   return for 60 s, lock for 60 s then unlock. Record both outgoing
   and incoming pulses during hidden/lock and first resumed playout.
   Test both Safari and native, record permission prompts, actual
   session/lifecycle state and reconnect vs uninterrupted operation.
6. During another active run switch speaker/mic → paired BT HFP →
   wired headset → speaker, wait 30 s each; disconnect headset
   mid-pulse, record route notifications/currentRoute, sample
   format, capture and playout recovery. Obtain an incoming call
   from a consenting test peer, answer for 30 s, hang up; repeat
   with an alarm. Record interruption/deactivation and resumption,
   user mute intent, mic publication cessation, and whether explicit
   foreground action is necessary. Use Instruments energy/CPU
   and process stats, record ProcessInfo thermal state and battery
   before/after, repeat shared receive-only video test.

**A. Android Chrome, native and Tauri (physical Android phone)**

1. Obtain physical arm64 phone at candidate Android 8/API 26,
   Android 12/API 31+ and API 34/35+ plus latest available OS.
   Record current Chrome/WebView packages; run Chrome 119 and
   current 159 where available without downgrading a daily-use
   browser. Open private HTTPS page, tap Join, grant mic, unlock
   output, log support, actual WT and codec. Deny/regrant and
   revoke in separate runs. Repeat with Android System WebView
   after granting app and origin resource permissions.
2. Run shared WT clean/shaped/UDP-blocked/WSS/restore sequence and
   Wi-Fi/cellular handoff. Use DevTools remote debugging and
   relay logs to identify transport and device lifecycle rather
   than browser brand. Record freeze/discard, permission, audio
   worklet and actual Opus encode/decode availability.
3. Native install path (future small Android test app): install
   Android Studio SDK/NDK according to M30, Rust
   `aarch64-linux-android` target, use Gradle Maven repository
   `https://maven.moq.dev`, pin `dev.moq:moq:0.22.1` plus
   resolved raw `dev.moq:moq-ffi:0.22.11` (Android variant AAR).
   Start with upstream Kotlin sample and Android instrumented
   codec runner; alternatively direct Rust moq-tokio/moq-audio/
   moq-video with JNI and Android TLS initialization, API 26
   target and MediaCodec feature. Add AudioRecord/AudioTrack
   (VOICE_COMMUNICATION source/usage) or CPAL AAudio, no custom
   DSP. Use existing decoder and native render surface; document
   whether direct Rust HardwareBuffer integration is possible
   before claiming receive support. Build via `./gradlew assembleDebug`;
   connect approved device with USB debugging, verify `adb devices`,
   then `adb install -r app/build/outputs/apk/debug/app-debug.apk`
   (adjust only to actual module output). Collect `adb logcat` and
   native logs. Emulator codec test is build/codec smoke only.
4. Tauri future shell: `cargo tauri android init`, use generated
   Android project, declare INTERNET, RECORD_AUDIO, appropriate
   BLUETOOTH_CONNECT and microphone/media playback FGS types and
   permissions, visible notification. Install via
   `cargo tauri android dev` selecting USB phone; build an APK
   with `cargo tauri android build --apk` and install actual
   generated signed test APK using adb. Keep native process/service
   and adapter ownership, inspect only control/status IPC.
5. Request mic permission while visible, start microphone foreground
   service before leaving activity, request focus and communication
   mode. Perform shared 10-min session and another lifecycle run:
   Home for 60 s, return 60 s, lock 60 s, unlock; capture both
   directions and log activity/service state, focus, notification,
   capture silence and reconnect/resume. Test browser and native
   separately. Stop service/revoke permission during call; verify
   publication stops and requires fresh consent. Attempt background
   start only as a negative platform-policy test.
6. Switch built-in speaker/mic → paired BT SCO/HFP → wired → built-in
   at 30 s intervals using setCommunicationDevice where available,
   older SCO controls otherwise; verify actual input and output
   IDs, sample-rate changes, focus events, route recovery. Interrupt
   with incoming call (30 s) and alarm, log focus loss/gain and
   explicit resume behavior, respect prior mute. Use Android Studio
   Profiler/Perfetto or `adb shell dumpsys cpuinfo`, meminfo,
   battery/thermalservice when supported, record CPU units,
   OS thermal status, battery delta, selected codec name and
   hardware acceleration. Run shared receive-video check.

### Local availability, effort and sources

PROVEN local availability only: at 00:35–00:37 PST,
`xcode-select -p` = /Library/Developer/CommandLineTools;
`xcodebuild -version` requires full Xcode. No Xcode or Android Studio
entry in /Applications, no adb/sdkmanager on PATH, no
~/Library/Android/sdk, no ANDROID/JAVA env names, and installed Rust
targets only aarch64-apple-darwin and wasm32-unknown-unknown. Thus
no iOS/Android device or emulator invocation, no SDK installation,
cross-compile or XCFramework/AAR linkage attempt. Artifact checks
were direct GitHub/registry/Maven metadata and npm tarball inspection
in /tmp only. No artifact binary install; published native artifacts
are documented-not-proven on target. No implementation or stack glue
spent. The optional ≤60 min smoke was unnecessary given missing
toolchains; real hardware remains the prerequisite.

Effort (PST, 2027-01-01): 00:35–00:36 design/project review,
repository and artifact queries; 00:36–00:38 browser/platform source
review and local availability check; 00:38–00:41 matrix, device
procedure and verification. Approximately six minutes elapsed, all
desk research/documentation, zero implementation or smoke-build time.

Source list (all retrieved **2027-01-01 PST**, for the requested
2026-12-31 PST cutoff; see actual-date qualification above).
Each ID groups closely related primary sources; dates/versions are
from their metadata, not inferred from search dates.

- M01 — [BCD WebTransport](https://raw.githubusercontent.com/mdn/browser-compat-data/main/api/WebTransport.json), [WebKit Safari 26.4 shipping announcement](https://webkit.org/blog/17862/webkit-features-for-safari-26-4/).
- M02 — [BCD iOS browser releases](https://raw.githubusercontent.com/mdn/browser-compat-data/main/browsers/safari_ios.json), [Chrome Android releases](https://raw.githubusercontent.com/mdn/browser-compat-data/main/browsers/chrome_android.json).
- M03 — [BCD WebSocket](https://raw.githubusercontent.com/mdn/browser-compat-data/main/api/WebSocket.json).
- M04 — [BCD AudioEncoder](https://raw.githubusercontent.com/mdn/browser-compat-data/main/api/AudioEncoder.json), [AudioDecoder](https://raw.githubusercontent.com/mdn/browser-compat-data/main/api/AudioDecoder.json), [VideoDecoder](https://raw.githubusercontent.com/mdn/browser-compat-data/main/api/VideoDecoder.json).
- M05 — [Upstream JS docs source](https://raw.githubusercontent.com/moq-dev/moq/main/doc/lib/js/index.md).
- M06 — [npm net registry](https://registry.npmjs.org/@moq%2fnet), [latest metadata](https://registry.npmjs.org/@moq%2fnet/latest), [0.22.3 tarball](https://registry.npmjs.org/@moq/net/-/net-0.22.3.tgz).
- M07 — [MoQ WebKit UA workaround #3655](https://github.com/moq-dev/moq/pull/3655), [open stall #2388](https://github.com/moq-dev/moq/issues/2388).
- M08 — [npm hang](https://registry.npmjs.org/@moq%2fhang/latest), [publish](https://registry.npmjs.org/@moq%2fpublish/latest), [watch](https://registry.npmjs.org/@moq%2fwatch/latest).
- M09 — [publish 0.22.2 tarball](https://registry.npmjs.org/@moq/publish/-/publish-0.22.2.tgz), [watch 0.22.1 tarball](https://registry.npmjs.org/@moq/watch/-/watch-0.22.1.tgz).
- M10 — [MDN getUserMedia](https://developer.mozilla.org/en-US/docs/Web/API/MediaDevices/getUserMedia).
- M11 — [MDN autoplay](https://developer.mozilla.org/en-US/docs/Web/Media/Guides/Autoplay).
- M12 — [WebKit WKWebView getUserMedia](https://webkit.org/blog/11353/mediarecorder-api/), [WebKit capture permissions/mute](https://webkit.org/blog/7763/a-closer-look-into-webrtc/).
- M13 — [Existing S1/S2 transport evidence](#s2--gate-1-bidirectional-synthetic-browser-voice-2026-12-31); see above and experiment runbook, DESIGN §2.
- M14 — [Swift docs](https://raw.githubusercontent.com/moq-dev/moq/main/doc/lib/swift/index.md), [Swift packaging/readme](https://raw.githubusercontent.com/moq-dev/moq/main/swift/README.md).
- M15 — [Swift mirror tags](https://api.github.com/repos/moq-dev/moq-swift/tags?per_page=5), [tag commit date](https://api.github.com/repos/moq-dev/moq-swift/commits/0.22.1), [tagged manifest](https://raw.githubusercontent.com/moq-dev/moq-swift/0.22.1/Package.swift).
- M16 — [Swift FFI tags](https://api.github.com/repos/moq-dev/moq-swift-ffi/tags?per_page=5), [tag commit date](https://api.github.com/repos/moq-dev/moq-swift-ffi/commits/0.22.11), [FFI manifest](https://raw.githubusercontent.com/moq-dev/moq-swift-ffi/main/Package.swift).
- M17 — [Actual FFI release and asset metadata](https://api.github.com/repos/moq-dev/moq/releases/tags/moq-ffi-v0.22.11).
- M18 — [Organization repository list/license/archive state](https://api.github.com/orgs/moq-dev/repos?per_page=100), [hang repo query](https://api.github.com/repos/moq-dev/hang) (404), [moq-video repo query](https://api.github.com/repos/moq-dev/moq-video) (404).
- M19 — [moq-video crate registry](https://crates.io/api/v1/crates/moq-video), [moq-audio crate registry](https://crates.io/api/v1/crates/moq-audio).
- M20 — [moq-video 0.22.11 tagged manifest](https://raw.githubusercontent.com/moq-dev/moq/moq-video-v0.22.11/rs/moq-video/Cargo.toml), [moq-audio tagged manifest](https://raw.githubusercontent.com/moq-dev/moq/moq-audio-v0.22.11/rs/moq-audio/Cargo.toml).
- M21 — [Native video README](https://raw.githubusercontent.com/moq-dev/moq/main/rs/moq-video/README.md), [Native audio README](https://raw.githubusercontent.com/moq-dev/moq/main/rs/moq-audio/README.md), [CPAL 0.18.0 platform support](https://raw.githubusercontent.com/RustAudio/cpal/v0.18.0/README.md).
- M22 — [FFI tagged manifest](https://raw.githubusercontent.com/moq-dev/moq/moq-ffi-v0.22.11/rs/moq-ffi/Cargo.toml).
- M23 — [iOS capture probe shell](https://raw.githubusercontent.com/moq-dev/moq/main/rs/moq-video/examples/ios-capture/App.swift).
- M24 — [Kotlin docs source](https://raw.githubusercontent.com/moq-dev/moq/main/doc/lib/kt/index.md), [Maven wrapper metadata](https://maven.moq.dev/dev/moq/moq/maven-metadata.xml).
- M25 — [Android FFI AAR 0.22.11](https://maven.moq.dev/dev/moq/moq-ffi-android/0.22.11/moq-ffi-android-0.22.11.aar) (HEAD), [POM](https://maven.moq.dev/dev/moq/moq-ffi-android/0.22.11/moq-ffi-android-0.22.11.pom).
- M26 — [Kotlin FFI packaging source](https://raw.githubusercontent.com/moq-dev/moq/main/kt/moq-ffi/build.gradle.kts).
- M27 — [Android codec test source](https://raw.githubusercontent.com/moq-dev/moq/main/rs/moq-android-test/src/video.rs), [Android CI](https://raw.githubusercontent.com/moq-dev/moq/main/.github/workflows/android.yml).
- M28 — [Android upstream capture work item](https://raw.githubusercontent.com/moq-dev/moq/main/quest/0.24/mobile-capture-android.md).
- M29 — [Parked FFI surfaces/AEC work item](https://raw.githubusercontent.com/moq-dev/moq/main/quest/parked/ffi-surfaces-and-aec.md).
- M30 — [Tauri prerequisites](https://v2.tauri.app/start/prerequisites/).
- M31 — [Tauri mobile plugins](https://v2.tauri.app/develop/plugins/develop-mobile/).
- M32 — [Apple playAndRecord](https://developer.apple.com/documentation/avfaudio/avaudiosession/category-swift.struct/playandrecord), [voiceChat](https://developer.apple.com/documentation/avfaudio/avaudiosession/mode-swift.struct/voicechat), [AVAudioEngine](https://developer.apple.com/documentation/avfaudio/avaudioengine).
- M33 — [Apple audio interruption handling](https://developer.apple.com/documentation/avfaudio/handling-audio-interruptions).
- M34 — [Apple responding to route changes](https://developer.apple.com/documentation/avfaudio/responding-to-audio-route-changes), [category options](https://developer.apple.com/documentation/avfaudio/avaudiosession/categoryoptions-swift.struct/mixwithothers).
- M35 — [Apple VideoToolbox](https://developer.apple.com/documentation/videotoolbox), [default audio session behavior](https://developer.apple.com/documentation/avfaudio/avaudiosession).
- M36 — [Chrome page lifecycle](https://developer.chrome.com/docs/web-platform/page-lifecycle-api).
- M37 — [Android WebView PermissionRequest](https://developer.android.com/reference/android/webkit/PermissionRequest).
- M38 — [Android audio focus](https://developer.android.com/media/optimize/audio-focus).
- M39 — [Android foreground service types](https://developer.android.com/develop/background-work/services/fgs/service-types), [background start restrictions](https://developer.android.com/develop/background-work/services/fgs/restrictions-bg-start).
- M40 — [AudioRecord](https://developer.android.com/reference/android/media/AudioRecord), [AudioTrack](https://developer.android.com/reference/android/media/AudioTrack).
- M41 — [AudioManager](https://developer.android.com/reference/android/media/AudioManager), [Bluetooth permissions](https://developer.android.com/develop/connectivity/bluetooth/bt-permissions).
- M42 — [Android CameraX](https://developer.android.com/media/camera/camerax).
- M43 — [Android MediaCodec](https://developer.android.com/reference/android/media/MediaCodec).
- M44 — [Tauri distribution](https://v2.tauri.app/distribute/), [webview versions](https://v2.tauri.app/reference/webview-versions/).
- M45 — [WebKit stall REST record #319818](https://bugs.webkit.org/rest/bug/319818).
- M46 — [WebKit #317084 moved bug](https://bugs.webkit.org/show_bug.cgi?format=multiple&id=317084).
- M47 — [Swift mirror latest-release query](https://api.github.com/repos/moq-dev/moq-swift/releases/latest) (404), [FFI mirror latest-release query](https://api.github.com/repos/moq-dev/moq-swift-ffi/releases/latest) (404).
- M48 — [Monorepo moq-video tag query](https://api.github.com/repos/moq-dev/moq/git/matching-refs/tags/moq-video-v0.22.11), [standalone release tag query](https://api.github.com/repos/moq-dev/moq/releases/tags/moq-video-v0.22.11) (404).
- M49 — [Monorepo release inventory](https://api.github.com/repos/moq-dev/moq/releases?per_page=30), [source tree inventory](https://api.github.com/repos/moq-dev/moq/git/trees/main?recursive=1).

## S7 — quality, relay policy, isolation and load (2027-01-01 PST)

Host controls only, prior gate verdicts unchanged. Baseline S6 `80de32d`,
branch `roomchord/spec-009-moq-media-spike`. Apple M6, 12 logical
cores, 32 GiB RAM, macOS 27.3.1 (26C91), arm64, Rust 1.100.1,
Node 26.15.1. Docker Desktop 29.10.2 arm64 (12 VM logical CPUs,
7.75 GiB VM memory). Source is the existing S3 synthetic 48 kHz mono
PCM/Opus voice fixture, with distinct broadcast paths. No device capture,
real network or production integration. See the
[S7 experiment runbook](../../experiments/moq-media/README.md#s7--host-relay-policy-isolation-and-load-diagnostics)
and [host aggregates](../../experiments/moq-media/results/s7-host-summary.json);
raw per-process JSONL, generated TOML and relay ops scrapes are gitignored.
The TLS trust is the S1 short-lived, loopback-scoped generated leaf, no
system trust changes. Both native variants negotiated WebTransport /
moq-lite-07.

### 1. Standalone versus embed (DESIGN §3)

Same upstream version `moq-relay = 0.22.6`. The S1 standalone binary
was installed with its published lockfile; the embed binary uses the
experiment lockfile and existing transport/media pins. Transitive
versions differ (for example Tokio 1.54.2 standalone vs 1.55.1 embed);
these are one-launch host observations, not an isolated estimate of
library-linkage overhead. Both release executables loaded the same
configuration with distinct media ports and the same certificate.

| Observation | Standalone | Embedded |
| --- | ---: | ---: |
| Loopback HTTPS readiness from process spawn | 196.0 ms | 519.8 ms |
| Idle mean / peak CPU (11 cumulative-time samples) | 0.000 / 0.000 core | 0.000 / 0.000 core |
| Idle peak RSS | 17.89 MiB | 18.09 MiB |
| Media port TCP + UDP | 4443 | 4445 |
| Independent same-process application health | N/A | 4451, HTTP 200 / `ok` |
| Config surface | TOML, CLI, `MOQ_*` env | Same via `Config::load`; typed `Config` / `Config::parse`, `Relay::load` |
| Logging / ops | Upstream tracing, loopback `/metrics`, `/health`, `/sessions`, `/sessions/revalidate` | Same; cloned `stats()`, `sessions()`, `shutdown_trigger()`, `auth()`, `admissions()`, route-extension hooks |
| Graceful media drain (upstream default 10 s) | 10.005 s, exit 0 | ~10 s media drain; exit 0 after 12.009 s including deliberate 2 s canary retention |

**PASS (embed API, same-process scheduling and separate media socket
feasibility).** The independent Axum canary responded after the offender
was rejected, during drain and after the embedded relay task returned
on the lease run. The latter was an explicit SIGUSR1 media-task stop.
The full-process 12.009 s includes an intentional two-second diagnostic
canary hold and is 9 ms over the proposed 12 s process-exit bar; media
drain itself was within the bar. Process shutdown under active workload
and the new-admission cutoff are measured in the supplementary control below. The
relay's published API allows its own listeners alongside chat on a
different port/TLS setup. DESIGN §3 expressly requires this separate
listener topology, so no change to the chat listener is necessary for
embedding. Crash containment remains a process boundary: an embedded
process crash also loses its canary. The 0.20 MiB idle RSS difference
and 324 ms single-launch startup difference are small host diagnostics;
the differing dependency graph and first-load/cache effects limit
attribution. S8 can consider embedding feasible at the API level,
subject to policy, load and all prior gate findings.

### 2. Relay admission, quotas and cache (DESIGN §6)

The actual pinned binary CLI and published crate source expose
`--limits-client-announces` / `MOQ_LIMITS_CLIENT_ANNOUNCES` /
`[limits.client] announces = 2` (default 1000), tracks, announcement
path bytes, live edges, distinct peer limits, transport stream and
receive/send-window controls. There is no exposed aggregate active
client-session or total publisher-count ceiling in the CLI/config
registry. Admission must count such leases elsewhere. The published
`moq_auth::Grant` supports per-grant publish/subscribe path and rate caps
in bps (object form); no global bandwidth quota was found in the relay
config. Those caps were inspected, not exercised as a rate enforcement
test. Pixel-level limits need trusted source settings or application
metadata/admission policy because the relay forwards media payload
without decoding pixels.

Set `[limits.client] announces = 2` and connected healthy A and B
publishers plus a watcher, then a separate offending session announcing
three broadcasts. **PASS (announcement quota)** on both topologies.
Client reached WT setup then closed with
`Err(MoqNet(Session(ProtocolViolation)))`; relay logged
`too many requests` on the offending session. Healthy watcher bytes
continued after rejection: shared A/B 15,029/15,029 -> 26,666/26,806
standalone and 18,618/18,811 -> 30,716/30,784 embedded. Subsequent
scale rows admitted up to 52 concurrent sessions, each publisher with
one announcement, illustrating the per-client scope of the quota.

The upstream internal metrics endpoint exposes actual cache gauges
`moq_relay_cache_used_bytes`, `moq_relay_cache_pinned_bytes`,
`moq_relay_cache_capacity_bytes`. Both relay variants configured
capacity 32 MiB and idle window 1 s (upstream documentation says idle
sweeps can retain up to twice this window; track max age is independent).
Under the small quota control, standalone cache used/pinned
101,629/67,907 bytes and embedded 92,184/70,636 against 33,554,432
capacity. These are gauge observations below pressure, not a byte-bound
eviction proof. The source also documents target capacity, live-edge
and pin exceptions and a five-second retention floor under pressure.
No RSS substitution for cache bytes.

**PASS (scoped admission and active revocation host diagnostic)** on
both variants via the actual loopback HTTP auth decider, with one
second upstream revalidation and 30 s expiry. The
[lease aggregates](../../experiments/moq-media/results/s7-revoke-summary.json)
record pre-revoke decoded bytes in both directions, explicitly forbidden
B path, revalidation and end events. Static disposable test principal
grants restrict publish to a named path and subscribe to `spike/A/**`.
The revocable principal's revalidate was refused at 954.6 ms standalone /
953.5 ms embedded after the trigger; the auth end event with reason
`forbidden` was received at 955.7 / 954.8 ms. Both directions ended
with unauthorized; retry ~4.1 s after revocation was denied at admission
(nonzero client exit). Receiver callbacks are sampled at roughly one
second, so precise last-frame drain is not established. New session
admission and live revocation were tested against the upstream lease
mechanism without a relay fork or custom media proxy.

### 3. Audience isolation (DESIGN §6)

**FAIL (unscoped shared anonymous configuration)** for application
community isolation, as expected. A explicitly requested B's actual
broadcast path and received B's bytes on the shared relay; B was also
an active distinct publisher. A's valid A subscription was a positive
control. This is the S1 grant of anonymous access to all of `spike`.

**PASS (compensating spike-level deployment control).** Two disjoint
standalone instances on 4443 and 4445 use static public prefixes
`spike/A` and `spike/B` respectively. A's request for
`spike/B/voice` on A's relay returned unauthorized and delivered zero
B payload, while A received 26,504 bytes from its local path and B's
own watcher received 26,806 bytes from B. Separate instances do not
share origin or routes. This demonstrates the configured deployment
boundary and relay grant hook; a peer with access to B's endpoint and
anonymous grant could still access B. A real service must issue
authenticated session grants from application authorization, bind
admission to the principal/audience, and revoke on policy change.
Endpoint separation alone is not a production authorization system.
The live scoped grant control above shows a viable upstream lease path
for S8 review; neither topology supplies Roomchord community RBAC
without that policy layer.

### 4. Host participant scale (DESIGN §6 / decision 012)

**PASS (bounded host voice-only load diagnostic); BLOCKED (full
reference mix and sizing).** The native publish-only S3 fixture runs
one process/session per publisher, plus two multi-subscription watcher
processes, both watching every publisher. Voice target 32 kb/s, actual
decoded payload ~30 kb/s. The row used 10 s startup/warmup then 61
resource samples (60 nominal one-second intervals, actual cadence
1.08–1.15 s due to sampling overhead). One independent run per count.

| Native publishers | Successful joins / live sessions | Join median / p95 / max (handshake ms) | Watcher tracks each | Egress payload Mb/s | Relay mean / p95 / peak cores | Relay peak RSS MiB |
| ---: | --- | --- | ---: | ---: | --- | ---: |
| 10 | 10/10; 12 | 8.93 / 11.84 / 11.84 | 10 | 0.599 | 0.184 / 0.199 / 0.207 | 34.97 |
| 25 | 25/25; 27 | 5.08 / 11.32 / 11.81 | 25 | 1.517 | 0.339 / 0.400 / 0.444 | 46.63 |
| 50 | 50/50; 52 | 5.33 / 18.50 / 20.01 | 50 | 3.003 | 0.399 / 0.494 / 0.509 | 64.61 |

The N=50 interval lasted 66.0 s. All 100 directed tracks delivered
decoded audio; relay stale-byte counters remained zero at every
checkpoint. The relay's cumulative role payload counters at N=50
were 52,477,049 publisher and 26,263,959 subscriber bytes (include
earlier rows and protocol/catalog payload). Join timing here stops
at negotiated session, not first playout. No calibrated pulse-missing/
late proof or complete 5 min RSS-growth/delivery-coverage proof at
this scale. Cache used 2,751,117 bytes at N=50. CPU uses logical cores,
RSS is host process resident memory; no Docker CPU/memory limits were
applied to this host relay. The measured mean/peak and peak RSS fit
the proposed <=3 core / <=512 MiB numerical guards, but the workload
and runtime differ from the reference.

**Extrapolation, not reference measurement:** subtract 17.92 MiB
standalone idle peak RSS and negligible measured idle CPU from N=50.
The resulting 46.69 MiB / 50 = 0.934 MiB incremental RSS and
0.399 / 50 = 0.00797 core per publisher including its contribution to
two watchers. The measured N=50 relay uses 3.32% of the 12 logical
cores and 0.197% of 32 GiB memory, peak CPU 4.24% of the host.
Using the observed 30.03 kb/s per directed voice subscription, 80
directed voice subscriptions would be approximately 2.40 Mb/s
application payload in the DESIGN §6 grouped voice mix, excluding
transport overhead. The separate 180 Mb/s video egress reference
is 60x this measured 3 Mb/s voice egress and does not justify linear
CPU/RSS extrapolation across codecs, track counts or network paths.
Production Fedora/Linux sizing remains TBD. Full Linux/arm64 Docker
<=4 vCPU/4 GiB, both five-minute grouped voice and mixed voice/video
rows with 50 total fixture peers, 20 msg/s chat, delivery and growth
bars remain BLOCKED as unexecuted reference workload.

### 5. Mid-run adaptation under synthetic impairment

**PASS (single-rendition browser voice impairment and recovery).**
One five-minute S2-style Chromium WT session, two distinct profiles,
with the independent scratch chat activity co-running. The existing
Docker S2 tc router forwarded both directions of UDP and the HTTPS
certificate control on loopback 4444. The step applied at
60 s and removed at 180 s (actual interval 120.06 s). Configured
20 ms delay and 1% random loss per direction; measured netem
counter deltas before removal: outbound 29,981 packets, 302 drops;
return 15,657 packets, 150 drops. Both WT sessions remained on
moq-lite-07. No hardware device output involved.

| S2 digital callback metric | Before | During | After |
| --- | ---: | ---: | ---: |
| B -> A p95 latency | 125.45 ms | 159.79 ms | 127.02 ms |
| A -> B p95 latency | 125.25 ms | 173.45 ms | 127.56 ms |
| Late/missing numbered pulses each direction | 0/105 (0%) | 2/236 (0.85%) | 0/239 (0%) |
| Stalls >1 s (pulse-gap proxy), both | 0 | 0 | 0 |
| A/B sender payload | 25.72 / 26.21 kb/s | 25.94 / 23.95 kb/s | 26.13 / 26.08 kb/s |
| A/B received payload | 26.21 / 25.72 kb/s | 23.95 / 25.95 kb/s | 26.08 / 26.13 kb/s |
| Max clock uncertainty across directions | 6.88 ms | 7.20 ms | 7.30 ms |

The first five seconds after removal already met the clean baseline
criterion, confirmed at 6 s by a second overlapping five-second
window (both directions <= baseline p95 + 25 ms and <=200 ms,
<=1% late/missing). The before/during/after phase measurements
passed the S2 clean/shaped callback bars of <=200/300 ms p95,
<=1/3% late/missing and 20–64 kb/s voice. The measurement excluded
one second at each step boundary for the steady phase summaries.
Raw events, transition completion timestamps and queue counters
are retained under `results/raw/s7-step-probe`; the
[sanitized step aggregate](../../experiments/moq-media/results/s7-step-summary.json)
includes the phase metrics and recovery windows. This is fixed
single-rendition voice continuity, with no automatic simulcast
downswitch or bitrate adaptation inference.

**BLOCKED (DESIGN §6 automatic video adaptation and broader quality
matrix):** 360p/720p/1080p ladder with two simultaneous publisher/rung
selections, unselected-video drain, watcher-only 3 Mb/s/1%/80 ms RTT
downswitch within 5 s and restoration within 15 s, independent 3 Mb/s
encoder uplink adaptation or audio-preserving suspend/resume, and two
second egress outage/recovery within 5 s were outside this bounded
voice-step control. Actual cellular handoff, WAN congestion, Fedora
portal/device/capture and physical output remain blocked; real network
and production sizing are not claimed. Higher-rung host controls are
reported separately below.

### Chat coexistence and process isolation (DESIGN §3 / §6)

Unmodified Spec 007 debug server binary from existing worktree at
`78ecea7`, SHA-256
`901310065f81bf5b5afba5bb8525beec24d1e30e0b885d8d0d4bfd9fe080a1a0`.
Scratch PostgreSQL 19.0 container `moq-s7-chat-db` mapped to
127.0.0.1:55439, database `s7_chat`; chat on its own loopback
4452 TCP HTTPS/WSS and UDP WebTransport sockets. Existing HTTP auth,
invite/registration/approval and v2 WSS protocol used for two distinct
disposable users in the same `#general` conversation. Each sample
alternates the sender and waits for the committed acknowledgement and
the matching recipient event. One health request and roughly one
message/s during baseline and co-run, rather than the full 20/s
reference. Chat ran alone for 30 samples with media relay idle; then
the 300 s browser voice run above; then the standalone relay was
SIGKILLed with both chat sockets still open and sending messages.

| Measure | Chat baseline | Browser voice (300 s) | Relay killed (10 samples) |
| --- | ---: | ---: | ---: |
| Health HTTP 204 | 30/30 | 279/279 | 10/10 |
| Health p95 (curl TLS+HTTP) | 5.882 ms | 4.984 ms | 5.916 ms |
| Message ack / recipient event count | 30/30 | 279/279 | 10/10 |
| Message send -> ack p95 | 17.28 ms | 15.62 ms | 13.77 ms |
| Recipient event p95 | 17.61 ms | 15.81 ms | 13.93 ms |
| Relay CPU mean / peak RSS | 0.0003 core / 15.34 MiB | 0.0336 core / 32.98 MiB | exited |
| Chat CPU mean / peak RSS | 0.0059 core / 43.42 MiB | 0.0044 core / 43.38 MiB | 0.0049 core / 24.41 MiB |

Health p95 delta -0.898 ms; ack p95 delta -1.67 ms (-9.6%).
All 335 attempted messages across baseline, voice, transition and
post-kill phases were acknowledged, received and present in the
database before the scratch database was explicitly dropped. The
ack p95 satisfied <=250 ms and <=max(1.25x baseline, baseline + 25 ms)
numerically. The chat health and existing WSS message path survived
standalone relay process termination. **PASS (light host chat
latency, delivery and standalone process isolation).** One
`resync_required` indication was counted over the complete chat
session; the original counter did not retain its phase. The strict
zero-resync criterion cannot be declared passed, and attribution to
voice load is blocked. This is separate from the successful delivery
and latency result. **BLOCKED (DESIGN full 20/s reference and 5 min
chat-only baseline; full mixed-media reference).** See
[chat aggregate](../../experiments/moq-media/results/s7-chat-summary.json).

A separate three-message scratch setup replay without browser voice
reproduced exactly one `resync_required`, consumed while waiting for
the first message after the membership approval. The next two messages
had no resync indication. All three committed and the scratch database
was dropped. This establishes a plausible setup-related cause of the
original single indication, with the original phase still unrecorded.
[Setup replay](../../experiments/moq-media/results/s7-chat-setup-summary.json).

### Supplementary cache, shutdown and high-resolution controls

**PASS (bounded cache pressure and expiration) on both relay
topologies.** Published 12 distinct 4 MiB groups using the upstream
timed-group API: 48 MiB total fixture payload, one track with 2 s
advertised max age, capacity 32 MiB and 1 s idle window. The initial
standalone attempt requested ordinal group numbers, which is invalid
for this millisecond-timescale track; it fetched group zero but returned
404 for the other ordinal requests. The corrected retry requested the
actual group starts (0, 250, ..., 2750 ms). All twelve fetches returned
HTTP 200 and exactly 4,194,304 payload bytes, including a successful
immediate refetch of group zero. Peak measured charged cache bytes
33,575,456 (32.02 MiB) on each build, below the proposed 36 MiB
target-plus-one-group bar. After 2.1 s grace, used bytes fell to
3,148,128 standalone / 3,147,824 embedded (~3 MiB), with 1,744 bytes
pinned and 33,554,432 bytes of capacity on both. Explicit group zero
fetch yielded HTTP 404 with zero bytes; latest group 2750 yielded
HTTP 200 and 4 MiB. This measures actual cache gauge and fetch behavior
under one bounded track/configuration. It does not establish aggregate
live-edge bounds for arbitrary publishers or all cache/pin/floor
exceptions.
[Initial diagnostic](../../experiments/moq-media/results/s7-cache-summary.json),
[standalone retry](../../experiments/moq-media/results/s7-cache-retry-summary.json),
[embedded cache](../../experiments/moq-media/results/s7-cache-embedded-summary.json).

**FAIL (strict new-admission cutoff during graceful shutdown); PASS
(bounded drain and canary availability).** In the first shutdown
diagnostic the client returned a connection handle with no negotiated
transport/protocol after GOAWAY. The relay log nevertheless showed new
session acceptance immediately followed by drain. The embedded watcher
also raced publication and returned unroutable, so the first attempt
was retained as diagnostic. Retry waited for a live source before
starting the watcher (positive received-byte controls 11,584 standalone /
11,789 embedded), required negotiated transport/version for client
join, and attempted new sessions at about 0.4 s and 1.3 s after shutdown
signal. The relay still logged admission and negotiated MoQ at 399 /
1,379 ms standalone and 425 / 1,311 ms embedded, followed immediately
by draining the session. All four newcomer clients failed to obtain a
usable negotiated connection and exited 1. Thus no new usable media
session was observed, but the strict upstream acceptance cutoff
<=1 s is missed on both. Standalone process exited cleanly in 3.61 s;
embedded media task returned at 3.57 s, independent canary still
responded, and process exited 0 at 5.61 s including its intentional
two-second canary observation. Upstream TLS echo also returned
`ok`. S8 needs an admission gate on the application's auth lease
source during shutdown if this strict cutoff is retained. The
standalone relay's process kill did not affect chat in the separate
co-run. Repeated slow-subscriber failure cases and precise revocation
receiver-drain timestamps remain unexecuted/BLOCKED.
[Initial shutdown](../../experiments/moq-media/results/s7-shutdown-summary.json),
[shutdown retry](../../experiments/moq-media/results/s7-shutdown-retry-summary.json).

**PASS (explicit high-resolution host configuration and short playback
controls), BLOCKED (full high-bitrate quality/adaptation matrix).**
The existing S4 publisher/paint-observer harness ran one 30 s warmup
and one 30 s measured native-to-browser interval per requested
configuration. Chromium used FFmpegVideoDecoder with
`kIsPlatformVideoDecoder=false`; native VideoToolbox logged
`hardware=Some(true)` at both geometries. The simple moving chart
does not saturate the configured bitrate target.

| Configured rung | Observed canvas | Distinct fps | Missing/late | One join | Callback paint p95 | Actual sent / received Mb/s |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| 1440p30 / 10 Mb/s | 2560x1440 | 30.0 | 0.22% | 56.26 ms | 127.02 ms | 0.585 / 0.593 |
| 4K30 / 18 Mb/s | 3840x2160 | 30.0 | 0.22% | 44.66 ms | 141.83 ms | 1.148 / 1.153 |

Both observed ≥29 fps and ≤5% late/missing with qualified paint-clock
alignment for this short control. Native publisher peak RSS
107.09 / 178.14 MiB and mean CPU 0.063 / 0.083 core; browser watcher
peak process-tree RSS 1,035.31 / 1,200.63 MiB and mean CPU 0.459 /
1.030 cores respectively (shared mappings included). A single join
per row cannot establish the ten-join p95 bar. The configured
10/18 Mb/s rates are operator/test maximum settings, not measured
high-motion offered load. There is no resolution ceiling imposed by
the relay in these controls. Full multirung selection and policy
enforcement under constrained links, high-motion target payload at
these geometries, target devices and reference-length trials remain
blocked. [Quality aggregate](../../experiments/moq-media/results/s7-quality-summary.json).

### S7 outcome and remaining evidence for S8

| Requested item | Host result | DESIGN reference |
| --- | --- | --- |
| Standalone/embed comparison | PASS API/listeners, both transport/media controls and clean drain | FAIL strict new-session admission cutoff; same-process crash isolation unavailable |
| Relay quotas and cache | PASS two-announcement quota, bounded 4 MiB group pressure and expiration, one-second scoped lease revalidation/rejoin refusal | BLOCKED aggregate principals/bandwidth enforcement and precision receiver drain, slow-subscriber repetition |
| Audience isolation | FAIL broad anonymous shared scope; PASS disjoint prefix-scoped instances and live scoped auth | Application authorization required, deployment isolation alone insufficient |
| Chat coexistence / relay kill | PASS measured light health, messages, latency and process isolation | BLOCKED zero-resync attribution and full 20/s, 5 min chat-only + mixed reference |
| 10/25/50 publisher scale | PASS 52 live sessions and 100 delivered directed voice tracks, short resource control | BLOCKED Linux Docker 4-vCPU/4-GiB five-minute grouped and mixed-video reference, pulse loss and growth bars |
| Fixed voice under tc step | PASS measured clean/shaped/clean bars, recovered within 6 s confirmation | BLOCKED independent uplink/downlink automatic video adaptation, outage and real network handoff |
| High-resolution configuration | PASS 1440p30 and 4K30 short geometry and paint controls | BLOCKED high-motion target-rate, 10 joins, full ladder and selection matrix |

S7 reference outcome **FAIL plus BLOCKED coverage** (strict shutdown
admission cutoff miss on both topologies; broad anonymous control
demonstrates expected isolation gap). The measured compensation,
quota and live-grant enforcement support a feasible policy path.
Embed startup, idle and canary evidence supports the library topology
as an option with separate application-owned listener/TLS; the
decision about same-process failure exposure, production admission
coordination and deployment remains S8 work. Do not treat the short
voice-load numbers as an estimate of mixed high-motion video capacity.
No prior G1–G5 verdict is amended in this slice. No production server,
root manifest or root lockfile changed.

### Effort and teardown

PST, 2027-01-01: 00:42–00:44 design/project and S1/source review,
embedded listener and S3 fixture peer build; 00:44:21–00:50:15
standalone/embedded quota, isolation and 10/25/50 scale runs;
00:50:15–00:50:44 lease revocation controls; 00:50:44–00:56:57
scratch chat and 300 s stepped voice measurement; 00:57–00:59:34
shutdown diagnostics and 1440p/4K short controls; 00:59:43–01:00:49
cache key correction/retry, embedded cache, shutdown cutoff retry
and chat setup replay; final verification/cleanup from 01:01.
Approximately 20 minutes elapsed including automated measurements
and concurrent documentation. Narrow glue consists of the published
relay API listener/canary and the test loopback auth decider;
the remaining harnesses are synthetic fixture and measurement code.

Experiment locked Cargo check and Clippy (`--workspace --all-targets
--locked`, Clippy `-D warnings`) passed after correcting the new
cache fixture API types. `cargo fmt --all --check` passed. Root
locked metadata contains only chat-core, client-transport and server;
the independent experiment metadata contains embedded-relay and
moq-media-smoke. Raw logs are gitignored. Scratch DBs dropped
explicitly on both chat runs; the disposable PostgreSQL container,
S2 router and S2 private Docker network removed. All experiment
processes stopped, generated PEM/key identities removed, TCP/UDP
4443/4444/4445, TCP 4451/4452/4460/4463/4465/5179/55439 and UDP 4452
clear. The pre-existing `roomchord-test-postgres-1` remains on 5433
as before. No system trust-store changes were made.

## S8 — verdict

2027-01-01 PST · S1–S7 evidence at `50eb94a`, Mac host phase complete.
**Recommendation is proposed for Paul's decision.** Decision 022 remains
conditional. The current DESIGN locates the Fedora handoff in §7 and
the risks, budget and stopping rule in §8. Exit criteria are in the
[spec README](./README.md#exit-criteria).

### Final gate matrix

The reference column rolls up the required gate, including the
Fedora reference wherever specified. G1 is deliberately synthetic;
G5 is deliberately desk research. PASS on a host substitute cannot
clear a Fedora cell. G2 retains the attributable processing failure
under DESIGN §4 even while its physical-device cells remain blocked.

| Gate | Required/reference verdict | Mac/host sub-verdict | Headline evidence and reference |
| --- | --- | --- | --- |
| G1 — browser voice (§5.1) | **PASS** (synthetic) | PASS | Clean WT p95 78.45–133.26 ms with zero missing pulses; shaped worst 184 ms and 1.83% missing; UDP-blocked WSS join p95 608 ms; WebKit WSS 900 s, p95 168/169 ms, 1,800/1,800 pulses each way; wrong-cert rejected. [S2](#gate-1-results) |
| G2 — native/Tauri voice and processing (§5.2) | **FAIL** + Fedora coverage BLOCKED | Digital voice, gating, IPC, AEC/NS PASS; AGC FAIL; acoustic/device BLOCKED | Mixed p95 44.56/44.15 ms and zero missing; native mean CPU ≤0.0612 core, peak RSS ≤29.28 MiB; 26 metadata-only Tauri invokes; AEC 75.12 dB, NS 14.32 dB reduction, AGC 0.00 dB spread reduction vs ≥6 dB. [S3](#mac-synthetic-measurements), [processing](#processing-probe-and-fail-condition-evidence), [Fedora](#fedora-sub-results-deferred-to-pauls-fedora-system) |
| G3 — Wayland screen/video (§5.3) | **BLOCKED** | FAIL (all three Mac digital rows) | Browser→native 1920×1072, 41.81 fps, 30.32% missing/late; native→browser paint retry 59.63 fps, 0.62% missing/late, 0.718 Mb/s, 1019.13 MiB watcher; 1080p30 retry 28.89 fps. [S4](#mac-sub-result-table-vs-design-53-adapted-thresholds), [Fedora](#fedora-proof-cells-and-remaining-cross-cutting-checks) |
| G4 — Wayland game audio (§5.4) | **BLOCKED** | PASS (synthetic transport) | Stereo 48 kHz, 128.40 kb/s, zero of 600 pulses missing; unwanted sustained signatures 50.09/60.71 dB below game; A/V decode skew p95 6.60 ms, added CPU 0.02763 core/RSS 4.66 MiB. [S5](#mac-sub-results-vs-design-54-bars), [Fedora](#fedora-reference-cells) |
| G5 — mobile feasibility (§5.5) | **BLOCKED** | Four feasibility-documented rows PASS; native Android BLOCKED | iOS XCFramework and Android AAR 0.22.11 artifacts identified; Android native duplex audio/decoder-to-surface integration unproven; all physical-device and packaging execution deferred. [S6](#sourced-mobile-feasibility-matrix) |

**Priority-gate tally: 1 PASS, 1 FAIL, 3 BLOCKED.** G2 additionally
has blocked Fedora coverage. Cross-cutting checks below are counted
separately from the five priority gates.

| Required cross-check | Required/reference verdict | Mac/host sub-verdict | Headline evidence and reference |
| --- | --- | --- | --- |
| Pins, TLS and transport (§3, §8) | PASS (baseline) | PASS | Relay/net/tokio 0.22.6; WT/WSS negotiated moq-lite-07; negative TLS paths rejected; same pins throughout. [S1](#results-run-s1-20261231-212730-pst), [S2](#final-verdict-and-closeout) |
| Embed / separate listener (§3, §6) | BLOCKED (full isolation/load qualification) | PASS API and canary | Standalone/embedded idle RSS 17.89/18.09 MiB; separate media listeners; canary survived media task stop; same-process crash isolation unavailable. [S7](#1-standalone-versus-embed-design-3) |
| Quality / network (§6, §8) | BLOCKED | PASS short high-resolution controls and stepped voice; broader adaptation BLOCKED | 1440p30 and 4K30 each 30 fps, 0.22% missing/late, configured 10/18 Mb/s but actual 0.585/1.148 Mb/s; voice 20 ms/1% step worst p95 173.45 ms, recovery confirmed at 6 s. Automatic rung selection/uplink adaptation, selective drain and outage recovery unexecuted. [S7 quality](#supplementary-cache-shutdown-and-high-resolution-controls), [step](#5-mid-run-adaptation-under-synthetic-impairment) |
| Relay admission / quotas / cache (§6) | BLOCKED | PASS bounded controls; aggregate limits and drain precision BLOCKED | Third announcement rejected on both builds; 32.02 MiB peak charged cache and ~3 MiB after grace, expired group HTTP 404; auth end ~955 ms, retry denied. Aggregate session/publisher and bandwidth caps, rate enforcement, repeated slow-subscriber/disconnect and receiver drain evidence incomplete. [S7](#2-relay-admission-quotas-and-cache-design-6), [cache](#supplementary-cache-shutdown-and-high-resolution-controls) |
| Community isolation (§6) | FAIL (bare anonymous shared relay) | FAIL bare control; PASS scoped compensation | A received B payload under broad grant; disjoint prefix control denied B with zero bytes; actual scoped auth and live revalidation denied forbidden paths and revoked both directions. [S7](#3-audience-isolation-design-6), [leases](#2-relay-admission-quotas-and-cache-design-6) |
| Graceful shutdown (§6) | FAIL | FAIL strict cutoff; PASS bounded drain | Both topologies accepted newcomers beyond 1 s (1,379/1,311 ms); all four newcomer clients failed; standalone exit 3.61 s, embedded media task 3.57 s with healthy canary. [S7](#supplementary-cache-shutdown-and-high-resolution-controls) |
| 50-participant sizing (§6) | BLOCKED | PASS short voice-only diagnostic | 50/50 publishers and 2 watchers, 100 directed tracks, 66 s, 3.003 Mb/s egress, mean 0.399 core, peak 64.61 MiB; Linux Docker reference mix and five-minute delivery/growth bars unexecuted. [S7](#4-host-participant-scale-design-6--decision-012) |
| Chat coexistence / process isolation (§6) | BLOCKED | PASS light chat delivery/latency and standalone kill; resync attribution BLOCKED | 335/335 messages committed and delivered; ack p95 17.28→15.62 ms under voice; chat survived relay kill; one resync with setup-related replay, original phase unknown. Full 20 msg/s baseline and mixed load unexecuted. [S7](#chat-coexistence-and-process-isolation-design-3--6) |
| Fedora portal, devices and hardware (§7, §8) | BLOCKED | Mac partials only | No Fedora GUI, PipeWire per-app graph, real devices, VAAPI/NVIDIA/V4L2 reference or Linux resources; actual Apple VideoToolbox encode/decode established. [S3](#fedora-sub-results-deferred-to-pauls-fedora-system), [S4](#fedora-proof-cells-and-remaining-cross-cutting-checks), [S5](#fedora-reference-cells) |
| Codec/mobile compatibility and real-network handoff (§8) | BLOCKED | H.264/Opus interoperability PASS; VP8 diagnostic and mobile coverage incomplete | H.264 hardware VideoToolbox and Chromium software paths measured; VP8 control 14.87 fps; licensing, real cellular handoff and mobile device integration remain open. [S4](#mac-host-steady-measurements), [S6](#future-physical-device-procedure--not-executed-in-s6) |
| Effort/stopping rule (§8) | PASS (spent-effort caps); essential failure trigger | Within both caps; remaining essential work uncertain | See [accounting](#effort-and-budget-accounting) and [trigger analysis](#trigger-analysis-and-recommendation-proposed). |

Cross-check tally: 2 PASS, 2 FAIL, 7 BLOCKED (including the spent-effort check).

S7 overall **FAIL plus BLOCKED coverage**, with measured compensating
authorization and bounded voice/load successes. Neither relay topology has
qualified the full reference matrix.

### Effort and budget accounting

Clock basis is local PST (UTC−08:00), crossing midnight on January 1.
The prior slices record elapsed engineering windows, including unattended
builds, automated measurement waits and overlapping documentation. There
is no activity timesheet, so elapsed is a conservative proxy for active
effort; these figures are rounded estimates, including brief closeout
work after the last measurement. S2 began before S1 ended, the repo was
renamed from roomchord to squelch at 22:26 during WebKit execution, and
finalization was interrupted around the end of the 22:36–22:48 recheck
until resumption at 22:53:33. No reset of the ongoing session at rename.
The interruption is included in S2 elapsed; no wait for Fedora or phones
is charged.

| Slice | Recorded window (PST) | Elapsed proxy (min) | Slice cap |
| --- | --- | ---: | ---: |
| S1 | Dec 31 21:24:36–21:28:17, plus documentation | ~4 | 2 h |
| S2 | Dec 31 ~21:13–23:13 (including S1 overlap) | ~120 | 6 h |
| S3 | Dec 31 23:14–23:36 | ~22 | 5 h |
| S4 | Dec 31 23:37–Jan 1 00:16 | ~39 | 8 h |
| S5 | Jan 1 00:17–00:33:17 | ~17 | 4 h |
| S6 | Jan 1 00:35–00:41 | ~6 | 3 h |
| S7 | Jan 1 00:42–~01:02 | ~20 | 6 h |
| S8 | S8 review, writing and cleanup verification ~01:03–01:07 | ~4 | 2 h |
| Total | Gross slice sum (including overlap) | 232 | 36 h |

Gross subtotal S1–S7 = 4 + 120 + 22 + 39 + 17 + 6 + 20 =
228 minutes (3 h 48 min). With S8, gross total is 232 minutes
(3 h 52 min). Subtracting ~4 minutes for the known S1/S2 overlap gives
~228 minutes; exact overlap of active work and unlogged documentation
is unknown. Even treating the entire span from ~21:13 through S8 closeout
as active engineering (including the interruption and inter-slice gaps)
leaves substantial headroom versus 36 h. No recorded slice exceeded its
individual cap. **36 h total cap not exceeded.**

For the 8 h stack-specific glue cap, estimate time attributable to
adapter/API wiring and compatibility corrections, including the relevant
parts of harness/runner/script authorship and retries. Exclude generated
PCM/chart fixtures, detectors, clock calibration, scoring, resource
sampling, network measurement, ordinary test orchestration, reports and
unattended measurement time. These allocations are retrospective
judgment ranges, not recorded active-time subdivisions.

| Slice | Glue estimate (min) | Basis |
| --- | ---: | --- |
| S1 | 1–4 | Upstream smoke API hookup, IPv4/TLS key-format correction (all harness work, counted conservatively) |
| S2 | 5–25 | Publish/Watch wiring, fallback trust/bootstrap script and CA retry setup; exclude clock re-scoring and ~18 min fallback run |
| S3 | 5–12 | Producer/consumer runner, missing subscribe role correction, Tauri metadata control hookup and upstream processing configuration retry |
| S4 | 5–10 | Catalog track-info/clock correction, upstream native encoder/consumer and browser paint observer hookup; exclude chart, readback scoring and five full measurement intervals |
| S5 | 1–4 | Existing native producer/consumer reuse and announcement-before-subscribe correction; exclude marker detector, scheduling and two steady runs |
| S6 | 0 | Desk research only |
| S7 | 2–10 | Relay library listener/canary, loopback auth decider, upstream cache timed-group key/API corrections and admission diagnostics; exclude load, chat and impairment measurement scripts |
| S8 | 0 | Documentation and verification only |

Estimated glue = (1+5+5+5+1+0+2+0) to
(4+25+12+10+4+0+10+0) = **19–65 minutes (~0.32–1.08 h)**.
Remaining glue allowance on this estimate is ~6.92–7.68 h. No
custom DSP, codec, wire framing, congestion controller, maintained
fork or media-through-IPC workaround was introduced. Even the deliberately
overinclusive entire elapsed spike proxy is below 8 h.
**8 h spent-glue cap not exceeded.**

Remaining effort is less certain than sunk effort. For planning only,
allow 0.5–1.5 h glue to try an existing AGC implementation/API,
0.5–1 h to wire admission shutdown and scope/quota controls, and
0.5–1 h for a supported encoder configuration/geometry retry. These
are bounded investigation allocations, not demonstrated fixes.
The Fedora capture, native rendering, real-device and Android
surface/audio adapters have unknown integration effort until the
supported APIs are exercised; no evidence-backed full remaining-work
estimate fits or exceeds the cap yet. Re-estimate at each decisive
retry, stop before the actual remaining allowance is exhausted, and
seek review if essential work would exceed it. The comparison
recommendation below is driven by a measured failure rather than cost.

### Trigger analysis and recommendation (PROPOSED)

**Measured failures and their decision relevance**

1. **G2 AGC — decisive essential processing gap on the tested pinned
   path.** The required device-independent 12 dB level-spread fixture
   remained at 12.00 dB with AGC off or on (0.00 dB improvement vs
   ≥6 dB). The wrapper enables a default Sonora controller without
   adaptive gain, and the bounded explicit adaptive-digital retry also
   gave ~0 dB improvement and reached full scale. The controlled
   fixture is a valid processing check under §5.2. AEC and NS passed;
   their success cannot satisfy the AGC criterion. An external existing
   processing library or supported OS voice-processing API might
   resolve this with narrow wiring, but S3 has no passing AGC candidate.
   Audio processing is mandatory under Decision 021, including for
   voice-first media. Treat this as an essential failure after the
   bounded retry for the purposes of §8 and Decision 022.
   [S3 processing evidence](#processing-probe-and-fail-condition-evidence)
2. **G3 digital direction failures — real bar misses, reference
   viability still unresolved.** Browser source rounded to 1072 lines
   and generated only 14,703 of 18,000 intended frames; native decode
   delivered 41.81 fps with 30.32% missing/late. In the other direction
   the direct paint retry corrected the rAF undercount (59.63 fps),
   but actual payload stayed at 0.718 Mb/s vs 5–10 and browser watcher
   RSS 1019.13 MiB vs 750. The 30 fps retry also fell short at
   28.89 fps. Geometry resolver, source pacing, simple chart/encoder
   bitrate model and browser process accounting are plausible bounded
   investigation targets. A representative high-motion fixture and
   actual Fedora render/capture/hardware results are still needed
   before assigning a Linux essential failure or concluding that a
   custom subsystem is necessary. [S4](#mac-sub-result-table-vs-design-53-adapted-thresholds)
3. **S7 strict shutdown cutoff — measured failure on both relay
   topologies.** Retry still logged admission at 1,379/1,311 ms after
   shutdown; all newcomers failed to obtain a usable session. A
   session-layer auth admission switch that closes before relay drain
   is a plausible narrow fix using the tested auth hook. Re-test the
   strict acceptance deadline and receiver drain; no completed fix
   exists. This is a policy integration gap, with successful bounded
   drain and separate-process chat survival.
   [S7 shutdown](#supplementary-cache-shutdown-and-high-resolution-controls)
4. **S7 bare relay isolation — demonstrated security gap with measured
   compensating control.** Broad anonymous shared grants exposed B's
   actual data to A; disjoint prefixes prevented the cross-request
   and scoped authenticated grants rejected forbidden paths and
   ended revoked sessions in ~955 ms. This establishes a usable
   enforcement hook on both topologies. Application-owned grants,
   principal/session accounting and revocation are still required;
   bare relay deployment is unsuitable for private communities.
   The compensation is sufficient to avoid treating anonymous
   configuration alone as evidence that MoQ cannot enforce isolation.
   [S7 isolation](#3-audience-isolation-design-6)

**Blocked / unproven coverage:** Fedora Wayland portal, PipeWire
per-app capture, real headset/mic/speaker, device switches, acoustic
AEC/NS/AGC, actual Linux native render and resource bounds, VAAPI
or equivalent supported hardware, Android native integration,
all physical mobile lifecycle/performance, automatic video adaptation
and full Linux mixed-video/chat sizing still lack required proof.
These gaps defer those checks under DESIGN §7–§8. Missing hardware,
calibration or reference loads do not independently trigger fallback.

**Strengths:** G1 passed all synthetic browser voice paths, including
15-minute WebKit WSS with no >1 s pulse gap. G2's native and mixed
voice transport passed with zero missing pulses and small CPU/RSS;
G4's synthetic stereo selection/skew and incremental cost passed.
S7's 50-publisher host control delivered 100 directed voice tracks
with mean relay 0.399 core and peak 64.61 MiB. These results warrant
keeping the MoQ candidate and its experiment intact while comparing
the essential processing miss. Voice-first is an appropriate order
of investigation. The current Phase 1 release is text-only and this
spike is non-blocking; the broader phase-one media requirements still
include processing, video, game audio, adaptation and mobile feasibility
(Decisions 019, 021, 022 and 025). Removing AGC or other mandatory
checks would require a separate scope decision.

**Proposed recommendation: trigger a separately authorized ≤1-day
LiveKit comparison for the G2 AGC failure while retaining moq.dev
as a conditional candidate pending the comparison and Fedora proofs.**
The trigger is the required digital AGC bar missed on a valid
controlled fixture after the bounded upstream API retry (evidence 1).
Neither spent-effort cap has been exceeded. Evidence 2–4 identifies
additional risks, with plausible upstream or application-policy
remedies; they do not establish a requirement for a custom subsystem.
The comparison is a recommendation for Paul to authorize, not a
selection of LiveKit. Re-run the decisive mono 48 kHz/10 ms block,
12 dB level-spread fixture with equivalent near-end integrity/no
clipping and ≥6 dB improvement using LiveKit's supported processing
path on the same host; record whether it exposes a supported native
integration. If it clears the failure, propose the selection to Paul
subject to the remaining reference proofs. If both fail, report the
shared constraint for Paul's scope decision. A supported existing
MoQ AGC path passing the same fixture within the remaining glue
allowance would remove this specific trigger on review. No LiveKit
work was performed in Spec 009.

### Reference proof plan and decision boundaries

Paul supplies the graphical Fedora host after code-complete per
DESIGN §7; the follow-up operator/agent runs the locked experiment
and §4 reference repeats with the prerequisites and evidence already
listed in S3–S7. The following obligations apply to either candidate
before a final selection, using equivalent fixtures where comparing:

- **Voice (G2):** Native Linux Tauri release GUI plus independent peer,
  real capture/playout, join p95 ≤2 s, latency ≤200 ms, ≤1% missing,
  ≤1 core/450 MiB; real device switch ≤2 s, ten PTT/activation cycles
  with no correlated voice after 200 ms. Establish ≥6 dB each
  AEC/NS/AGC reduction without clipping or near-end mute. Repeat the
  deterministic AGC fixture against an existing supported processor.
- **Video (G3):** consented Wayland display and window 1080p60,
  portal cancel/deny/revoke ≤1 s and fresh consent, actual supported
  hardware encode/decode and native surface, ≥57 fps, ≥55 fps in
  ≥95% windows, ≤5% missing, join ≤3 s, display p95 ≤300 ms,
  5–10 Mb/s at representative 8 Mb/s target, ≤2 cores/750 MiB
  each endpoint; camera-shaped 1080p30 ≥29 fps and actual camera
  device proof where available. Repeat the Mac direction controls
  with representative motion and the supported upstream settings.
- **Game audio (G4):** actual per-app PipeWire graph with game,
  unrelated app and mic; ≥40 dB exclusion and no detectable
  unintended source, 48 kHz stereo/48–160 kb/s, join ≤2 s,
  playout ≤250 ms, ≤1% missing, A/V skew ≤80 ms, added ≤0.5 core/
  100 MiB, revoke/stop ≤1 s and intended-source restart.
- **S7 policy and quality:** close admission ≤1 s before graceful
  drain ≤12 s; verify scope, revocation and receiver drain ≤2 s,
  repeat slow-subscriber/disconnect controls, enforce aggregate
  principal/publisher, rate and cache policies. Re-run independent
  uplink/downlink automatic rendition adaptation, distinct selection
  and unselected drain ≤1 s, downswitch ≤5 s, restore ≤15 s, outage
  recovery ≤5 s and higher-rung limits with actual offered video load.
  Run both five-minute 50-peer mixes on Linux arm64 Docker with
  ≤4 vCPU/4 GiB relay budget; 20 msg/s authenticated chat baseline
  and co-run, delivery/latency/RSS-growth bars of §6. Qualify embed
  and standalone where applicable; prefer standalone if the embedded
  topology alone fails.
- **Mobile (G5):** follow S6 procedures I/A on physical handsets
  with toolchains, specifically confirm Android native duplex and
  decoder-to-surface integration without media IPC or custom
  subsystem, then supported transport, routing, interruption and
  device/package proof for both platforms. This requires a later
  device phase beyond Fedora.

If a supported existing AGC path meets the fixture and Fedora acoustic
bars, reconsider the decisive MoQ failure. A valid repeated failure of
any mandatory Fedora voice processing, capture/render, game-source
isolation, bounded fan-out/adaptation or policy path after the bounded
retry would independently support a fallback comparison under §8, as
would evidence that remaining glue exceeds the cap or needs a prohibited
subsystem. Missing hardware or instrumentation keeps that cell blocked.
Final proceed-with-moq.dev requires the mandatory checks to pass,
including credible Android feasibility; no host substitute waives them.

### Final cleanup verification

S8 performed repository, process and environment checks only; no
new media measurements.

- Process listing found no spike standalone/embedded relay, native
  runner, browser harness, Tauri harness or S7 measurement process
  (the invoking Codex command itself mentions these names).
- `lsof` showed no TCP/UDP sockets on 4443, 4444 or 5179; also clear
  at the S7 auxiliary endpoints 4445 (TCP/UDP), 4451, 4452 (TCP/UDP),
  4460, 4463, 4465 and 55439 (TCP).
- Login keychain query for `Roomchord S2` found no certificate;
  `security dump-trust-settings` reported no user trust settings.
  No CA removal needed. `ls -la experiments/moq-media/certs` reported
  the directory absent; recursive file check found no PEM, key, CRT,
  CER, P12 or CSR files in the experiment directory.
- Docker lists only the pre-existing `roomchord-test-postgres-1`
  container on 5433; no spike router or scratch PostgreSQL container,
  no spike private network. The S7 scratch container used Docker
  `--rm`. S7 already recorded both scratch DB
  drops; read-only database listing in the remaining PostgreSQL
  container showed only chat, postgres, template0 and template1.
  No disposable S7 database or listener remains.
- Root locked Cargo metadata lists chat-core, client-transport and
  server only. Root Cargo.toml/Cargo.lock diff against `547912e`
  is empty, and the spike stayed under its independent workspace.
- Git ignore checks cover certs, logs, results/raw, build/install
  output and node_modules; no tracked raw logs or generated secrets.
  All 17 sanitized result JSON files remain tracked. No .gitignore
  change needed.

Both README exit criteria are satisfied for the bounded host spike
and the verdict record. Outstanding reference checks remain explicitly
recorded above.

### Appendix — Decision 022 amendment draft (PROPOSED — NOT accepted)

> Retain moq.dev as the conditional media candidate based on Spec 009's
> synthetic browser/native voice and selected game-audio results,
> with final selection deferred pending the essential AGC comparison
> and remaining reference validation. Authorize any LiveKit comparison
> separately; its result and a selection change require Paul's decision.
> Where qualified, embed the upstream relay library with its own TCP/UDP
> listener and application-owned TLS/admission lifecycle alongside chat,
> or deploy it separately for process isolation. Keep media sessions and
> high-bandwidth data independent of application transport and UI IPC.
> Require application authorization to issue principal- and
> audience-scoped publish/subscribe grants with active revalidation,
> revocation and shutdown admission closure. Enforce aggregate session
> and publisher quotas, bandwidth and quality policy, bounded cache and
> subscriber/live-edge behavior; verify these controls under required
> load. Resolve the pinned AGC gap using a supported existing processing
> library or OS API within the remaining glue budget. Establish Fedora
> native device/acoustic, portal/PipeWire, hardware encode/decode,
> rendering, game-audio isolation and resource proofs, full mixed-media
> adaptation/load and credible iOS/Android integration before
> unconditional continuation. Preserve Decision 021's media envelope
> and Decision 025's Rust-owned native state. A reproducible essential
> failure after bounded retry, excessive necessary glue or a prohibited
> custom subsystem triggers the fallback comparison procedure; missing
> target evidence defers selection.

This draft is for review only. The accepted Decision 022 text is retained.

## Fedora phase (2027-01-01)

F1 inventory and connection baseline on `roomchord/spec-009-moq-media-spike`
at `6478226` (PR #23 head), complementing the Mac S1–S8 evidence above.
DESIGN §5.2–5.4 defines the reference acceptance thresholds. F2–F4 are
still pending. No Fedora gate measurements or verdicts are recorded here.

### F1 — Reference host inventory

| Item | Observed evidence |
| --- | --- |
| OS / target | `Fedora Linux 45 (Workstation Edition)`, kernel `7.3.11-300.fc45.x86_64`, Rust host `x86_64-unknown-linux-gnu`. |
| Session | Physical graphical login on seat0/tty2, `XDG_SESSION_TYPE=wayland`, `XDG_CURRENT_DESKTOP=KDE`, `XDG_SESSION_DESKTOP=plasma`, `DESKTOP_SESSION=plasma`, `KDE_SESSION_VERSION=6`, `WAYLAND_DISPLAY=wayland-1`; KWin and Plasma `6.8.4`. `gsettings get org.gnome.desktop.session session-name` returned `'gnome'` (GNOME setting; live session is KDE). |
| Display | `kscreen-doctor -o`: DP-1 and DP-3 enabled, each `2560x1440@59.95`, scale 1; both advertise `1920x1080@60.00`. Reference geometry still needs establishing in F3. |
| Portal | `xdg-desktop-portal` 1.22.2, KDE backend 6.8.4, GTK 1.15.3, GNOME 51.0; matching executables under `/usr/libexec/xdg-desktop-portal*`, `gnome-portals.conf` and `kde-portals.conf` under `/usr/share/xdg-desktop-portal/`. KDE config has `default=kde`; KDE backend advertises `org.freedesktop.impl.portal.ScreenCast`. |
| Portal API | `gdbus` property calls on `org.freedesktop.portal.ScreenCast` returned `version=(<uint32 6>,)` and `AvailableSourceTypes=(<uint32 7>,)` (monitor, window, virtual). Portal grant and capture remain pending. |
| Services | `systemctl --user is-active pipewire pipewire-pulse wireplumber xdg-desktop-portal plasma-xdg-desktop-portal-kde`: all `active`. |
| Audio stack | PipeWire compiled and linked 1.6.12, WirePlumber compiled and linked 0.5.19. `pactl info`: `Server Name: PulseAudio (on PipeWire 1.6.12)`, `Server Version: 15.0.0`, default sample specification `float32le 2ch 48000Hz`. |
| Headset | USB ALSA HyperX Cloud Flight 2 Wireless, default source and sink both present; mic mono 48 kHz, output stereo 48 kHz. See node snapshot below. |
| Other audio devices | ALSA cards `Wireless` (HyperX), `Webcam` (NexiGo N960E FHD Webcam), `PCH` (HDA Intel PCH), `NVidia` (HDA NVidia). WP also lists AD103 High Definition Audio Controller and Built-in Audio; no active local sinks/sources from those cards in this snapshot. Two RAOP sinks/monitors present. |
| Camera | `wpctl status` lists NexiGo N960E FHD Webcam (V4L2) as video source; device listed only. |
| GPU | `nvidia-smi --query-gpu=name,driver_version,pci.bus_id --format=csv`: `NVIDIA GeForce RTX 4080 SUPER, 620.85.02, 00000000:01:00.0`; 16376 MiB VRAM, display on, CUDA UMD 13.5. DRM `card0` and `renderD128` both map to `pci-0000:01:00.0`. |
| FFmpeg | `ffmpeg version 9.0.3`; encoder list includes `h264_nvenc`, `hevc_nvenc`, `av1_nvenc`, `h264_vaapi`, `hevc_vaapi`, `av1_vaapi`, `mjpeg_vaapi`, `mpeg2_vaapi`, `vp8_vaapi`, `vp9_vaapi`. Advertised encoders only; runtime attribution pending. |
| VAAPI | `/usr/bin/vainfo` (`libva-utils` 2.24.0) present; `VA-API version 1.24.0`; driver lookup tried `nvidia_drv_video.so` under `/usr/lib64/dri-nonfree`, `dri-freeworld`, `dri`; `va_openDriver() returns -1`, `vaInitialize failed with error code -1 (unknown libva error),exit`. No encode profile established. NVENC remains a candidate. |
| Development packages | Installed: `webkit2gtk4.1-devel` 2.54.5, `pipewire-devel` 1.6.12, `alsa-lib-devel` 1.2.16.1, `openssl-devel` 4.0.4, `gcc`/`gcc-c++` 16.2.1, `cmake` 4.3.0, `pkgconf-pkg-config` 2.5.1. Missing: `librsvg2-devel`, `opus-devel`. No sudo or package installation attempted. |
| Toolchain | Rust/Cargo 1.100.1 (repo pinned), Node 22.23.4, npm 10.9.9, system OpenSSL 4.0.4; pre-existing GNOME Flatpak runtime OpenSSL 3.5.9 available for S1 certificate script. |

Audio node snapshot (`pw-dump`, `pactl list short sources/sinks`,
`wpctl status`; redact personal endpoint names/addresses and USB serial):

| ID | Node / class | Format and state |
| --- | --- | --- |
| 67 | `alsa_output.usb-HP__Inc_HyperX_Cloud_Flight_2_Wireless_<serial>-00.analog-stereo` / Audio/Sink (default) | `s24le 2ch 48000Hz RUNNING` |
| 67 | same sink with `.monitor` suffix / Pulse monitor source | `s24le 2ch 48000Hz RUNNING` |
| 68 | `alsa_input.usb-HP__Inc_HyperX_Cloud_Flight_2_Wireless_<serial>-00.mono-fallback` / Audio/Source (default) | `s16le 1ch 48000Hz SUSPENDED` |
| 48, 49 | `raop_sink.<redacted>` / Audio/Sink and corresponding `.monitor` sources | `s16le 2ch 44100Hz SUSPENDED` |
| 88 | `Hermes` / Stream/Output/Audio | Existing unrelated desktop stream linked to headset L/R. |

The package inventory's `pkg-config --modversion opus alsa libpipewire-0.3
webkit2gtk-4.1 librsvg-2.0` probe reported:

```text
Package opus was not found in the pkg-config search path.
Perhaps you should add the directory containing `opus.pc'
to the PKG_CONFIG_PATH environment variable
Package 'opus' not found
Package 'librsvg-2.0' not found
```

Corresponding Fedora development packages are `opus-devel` and
`librsvg2-devel`. These are inventory findings; the native baseline build
outcomes below establish whether they are needed by the tested targets.

### F1 — Baseline build and relay smoke

| Command (experiment directory) | Outcome / elapsed wall time |
| --- | --- |
| `cargo check --locked` | Exit 0, 17.60 s. No missing-library build errors. |
| `cargo clippy --workspace --all-targets --locked -- -D warnings` | Exit 0, 21.76 s, including embedded relay. |
| `cargo build --release --locked` | Exit 0, 67.03 s. Verified executable `native-voice`, `native-video`, `moq-media-smoke`, `processing-probe`, `s7-cache`, `s7-peer`. Embedded relay was checked by Clippy; release build used the default package containing the native runners. The separate opt-in Tauri GUI build is deferred to F2. |
| `npm ci` | Exit 0, 0.88 s, 37 packages added, 0 vulnerabilities reported. Node/npm versions differ from the Mac S1 host. |
| `cargo install moq-relay --version 0.22.6 --locked --root "$PWD/bin"` | Exit 0, 62.30 s; `bin/bin/moq-relay --version` returned `moq-relay 0.22.6`. |

S1's unmodified `generate-certs.sh` succeeded using `OPENSSL` pointing to
the executable in the existing GNOME Flatpak platform 51 runtime
(OpenSSL 3.5.9 linked to Fedora's OpenSSL 3 libraries). The default system
OpenSSL 4.0.4 falls outside the script's 3.x version guard.

At 09:45:33 PST, the standalone relay started with the existing
`relay.toml`; `ss` confirmed only TCP and UDP `127.0.0.1:4443`.
HTTPS certificate-hash health check using the generated leaf returned
exit 0. `target/release/moq-media-smoke wt certs/localhost.pem` returned
exit 0 and:

```text
PASS native transport=WebTransport protocol=moq-lite-07
```

Relay logs independently showed `session accepted transport=webtransport`
with the anonymous root `spike`, and
`negotiated version=moq-lite-07 transport=webtransport`.
Both UDP socket buffers warned `wanted=8388608 granted=4194304` at bind.
Keep this in mind for later load runs; no kernel setting was changed.
SIGTERM drained all sessions and relay exited 0. All five generated cert
files and the cert directory were removed. TCP/UDP listeners on 4443,
4444 and 5179 were absent after shutdown. No system trust changes.

F1 command logs are local, ignored files under
`experiments/moq-media/logs/f1-*.log`. Lockfiles and the root workspace
were unchanged. Baseline evidence above only establishes build/connection
readiness; it does not resolve the outstanding Fedora reference cells.

### Remaining Fedora reference proof (F2–F4)

**F2 / G2 — native voice and processing (§5.2)**

- [ ] Release Tauri GUI with physical headset mic and speaker, native↔browser
  bidirectional join p95 ≤2 s, playout p95 ≤200 ms, ≤1% late/missing.
- [ ] Device switch/hotplug with playout recovery ≤2 s without app restart.
- [ ] Ten mute/PTT/activation cycles, no correlated voice after 200 ms of
  closing the gate.
- [ ] Repeatable acoustic or controlled fixture, on/off AEC and NS reductions
  ≥6 dB each, AGC output spread reduction ≥6 dB for inputs 12 dB apart,
  without clipping or muting near-end signal.
- [ ] Metadata-only Tauri IPC evidence, Linux release process tree mean
  CPU ≤1 core and peak RSS ≤450 MiB; retain GUI/device and timing logs.

**F3 / G3 — Wayland display/window video (§5.3)**

- [x] KDE portal display and window picker consent and repeated grants
  (F2a PASS for acquisition; window performance FAIL).
- [ ] Picker cancel/deny (F2d FAIL trial: fresh app ID returned Success
  (0), remote refused and session closed; actual cancellation/denial
  response unproven).
- [x] User revoke and capture/publish stop ≤1 s; no automatic recapture
  (F2d Closed signal; last publish +21.6 ms).
- [x] PipeWire capture of actual 1920×1080 60 Hz display and window with
  moving counter/chart (F2a capture-only display PASS, window FAIL).
- [ ] VAAPI/NVIDIA hardware encode/decode attribution where available,
  independent GPU/backend evidence and utilization (F2b synthetic NVENC
  PASS; NVENC-in-publish and hardware decode remain unproven).
- [ ] Rust/Tauri native rendering for each mode, ≥57 distinct frames/s mean,
  ≥55 in 95% of 1 s windows, ≤5% missing/late, p95 join ≤3 s and
  input-to-display ≤300 ms.
- [ ] Target 8 Mb/s with steady payload 5–10 Mb/s; each capture→publish and
  subscribe→render path ≤2 cores mean and ≤750 MiB peak RSS.
- [ ] Synthetic 1080p30 camera-shaped control at 4 Mb/s, ≥29 fps and p95
  join ≤3 s; distinguish physical camera evidence if exercised.

**F4 / G4 — Wayland game audio (§5.4)**

- [ ] Existing PipeWire per-app selection of labeled game/test source,
  separate unrelated app and mic signatures; record sanitized graph,
  distinguish global-monitor diagnostic.
- [ ] Selected stereo 48 kHz, payload 48–160 kb/s, p95 join ≤2 s,
  playout ≤250 ms, ≤1% late/missing pulses.
- [ ] Unrelated app and mic ≥40 dB below selected signal and individually
  undetectable above calibrated noise threshold; no disabled-track
  subscription payload after 1 s.
- [ ] With G3 picture counter, absolute A/V skew p95 ≤80 ms; added publisher
  mean CPU ≤0.5 core and peak RSS increase ≤100 MiB against video-only.
- [ ] Stop/revoke capture ≤1 s following notification; process restart
  reselects intended node only. Record node lifecycle, subscription and
  isolation observations.

### Fedora G3 F2a — Wayland portal capture only (2027-01-01)

DESIGN §5.3 reference, on the F1 host at `f60fcf3`. No publisher,
relay, codec, subscriber or Tauri rendering was started.

**Environment and implementation.** Fedora 45, KDE/Wayland, KWin
6.8.4-3, xdg-desktop-portal 1.22.2-1, KDE portal 6.8.4-2, ScreenCast
API 6, PipeWire 1.6.12-1, NVIDIA RTX 4080 SUPER (F1). Temporarily set
DP-3 from 2560×1440@59.95 to 1920×1080@60.00, scale 1; DP-1 remained
2560×1440@59.95. The experiment-local
[portal probe](../../experiments/moq-media/portal-probe/README.md) uses
ashpd 0.14.3 with its own locked Cargo workspace (Rust 1.100.1).
PipeWire development headers are installed, but GTK4, SDL2 and GStreamer
development pkg-config files are absent. GTK4 4.24.2 and GStreamer
1.28.10 are available through Python GI (PyGObject 3.58.1), including
the installed `pipewiresrc` plugin. Used the existing GI stack for the
chart and appsink instead of implementing SPA buffer negotiation; no
pipewire-rs build was attempted. The Rust client implements
CreateSession → SelectSources (single MONITOR or WINDOW, cursor hidden,
PersistMode DoNot) → Start (180 s wait) → OpenPipeWireRemote, passes the
consent-scoped remote FD and node to GStreamer, and closes the session
after the worker exits. Locked release build, formatting and Clippy
with warnings denied passed.

**Measurement.** Fullscreen native GTK4 chart titled
`spec009-counter`, with S4's 24-bit sequence and 32-bit timestamp in
56 binary luma cells of 16×16 pixels at the top-left and a moving chart.
Sequence follows a 60 Hz monotonic schedule. Source timestamp is
CLOCK_MONOTONIC at draw entry (integer milliseconds modulo 2³²);
arrival is CLOCK_MONOTONIC immediately after appsink pull on the same
host. The timestamp quantization bound is <1 ms, exclusive of scheduling
and pull delay (both included in the measured latency). Decode only
the 56 cells in memory; save numeric timing metadata, no frame pixels.
Score a 60-second interval from first valid chart frame; distinct means
unique sequence IDs, windows count first arrivals, expected 3,600
frames. Late >300 ms. Missing vs synthetic schedule includes any chart,
compositor or capture loss. The negotiated sink caps report BGRx,
1920×1080 progressive, variable rate 0/1 with max-framerate 60/1.
No end-to-end render or hardware encode/decode timing is implied.

**Consent and error observations.** First monitor request at 09:48:11
returned DP-1 (node 114, 2560×1440), and the restrictive caps request
failed verbatim:

```
gst-resource-error-quark: stream error: no more input formats (1): ../src/gst/gstpipewiresrc.c(933): on_state_changed (): /GstPipeline:pipeline0/GstPipeWireSrc:pipewiresrc0
```

Removed that caps restriction; second picker at 09:49:01 returned DP-3
(node 102, 1920×1080), but the first GI appsink API call failed with
`AttributeError: 'GstAppSink' object has no attribute 'try_pull_sample'`.
Corrected the binding/import and used the signal call. Both sessions
closed successfully. Third monitor picker at 09:49:11 granted DP-3
(node 107, position 0,0). Window picker at 09:50:34 returned node 110,
source type WINDOW (portal geometry absent, negotiated 1080p).
A repeat window request at 09:51:52 returned node 123. The operator
was prompted for each selection; the portal response proves grants
of the selected modes. The actual picker clicks were not independently
observed by the probe.

Cancel-only trials at 09:50:17, 09:50:24 and 09:51:44 all returned
successful grants, the last explicitly `Success (0), 1 stream(s);
remote not opened`. The client rejected the unexpected grants, exited
with status 1, and reported `session close: Ok(())` each time. There
was no PipeWire remote opened by these clients and no capture worker.
No cancel response (code 1) or denial response (code 2) was observed.
The reason for the grants is unresolved (operator click vs picker
behavior unconfirmed); the cancellation acceptance trial failed,
and actual cancellation semantics remain blocked pending observed
operator cancellation. No automatic recapture was attempted.

Portal KDE journal during probes includes repeated
`PipeWire remote error:  -2 no global <node>` messages; exact node IDs
and messages are in the sanitized portal log. These appeared around
session changes, including successful capture runs; no causal
attribution. The completed runs reported successful session close.

**Results against DESIGN §5.3 capture-path-only bars.** Three full
60-second runs, all with zero invalid chart frames and no >300 ms
late frames.

| Probe / capture interval (PST) | Frames / distinct | Distinct fps ≥57 | Windows ≥55 fps (≥57/60) | Missing/late ≤5% | Capture p95 ≤300 ms |
| --- | ---: | ---: | ---: | ---: | ---: |
| DP-3 display 09:49:13–09:50:13 | 3,597 / 3,591 | **PASS** 59.85 | **PASS** 60/60 (100%) | **PASS** 9/3,600 (0.25%) | **PASS** 19 ms |
| Window 09:50:37–09:51:37 | 3,288 / 3,288 | **FAIL** 54.80 | **FAIL** 36/60 (60%) | **FAIL** 312/3,600 (8.67%) | **PASS** 29 ms |
| Window retry 09:51:54–09:52:54 | 3,390 / 3,389 | **FAIL** 56.48 | **FAIL** 45/60 (75%) | **FAIL** 211/3,600 (5.86%) | **PASS** 28 ms |

Monitor latency p50/max 17/33 ms; window 18/41 ms; window retry
25/34 ms. Window delivery is below the reference threshold on both
attempts. The scheduled counter and receiver measurement include
source and compositor scheduling; the component causing the window
shortfall is unisolated.

| F2a proof cell | Verdict |
| --- | --- |
| Display/window consent and local PipeWire frame delivery | **PASS** (both selected source types, real chart decoded at 1080p) |
| Cancel/deny | **FAIL** cancellation trial (three unexpected grants); actual cancel/deny behavior **BLOCKED** |
| Display capture-only rate, windows, missing/late and latency | **PASS** |
| Window capture-only rate, windows and missing/late | **FAIL** after one bounded retry |
| Window capture-only latency | **PASS** |
| G3 full end-to-end | **BLOCKED** for remaining F2b checks; window performance failure retained |

Evidence: [aggregate JSON](../../experiments/moq-media/results/fedora-f2a-summary.json),
[monitor](../../experiments/moq-media/results/fedora-f2a-monitor.log),
[window](../../experiments/moq-media/results/fedora-f2a-window.log),
[window retry](../../experiments/moq-media/results/fedora-f2a-window-retry.log),
[cancel](../../experiments/moq-media/results/fedora-f2a-cancel.log),
[portal errors](../../experiments/moq-media/results/fedora-f2a-portal-pipewire.log).
Earlier attempts are retained in the same results directory. Per-frame
monotonic arrival and decoded source timestamp/sequence are included
in successful-run logs; recomputing their aggregates matched all
reported frame counts, window counts and p95 values.

**Effort and cleanup.** 09:46:59–09:53:02 PST (approximately six
minutes elapsed including waiting for picker and three measurement
intervals). Stopped the chart and verified no portal-probe or
capture worker remains. Restored DP-3 to its original
2560×1440@59.95 and original geometry; DP-1 geometry/mode unchanged.
Probe traffic used local D-Bus and the consent-scoped PipeWire remote.
No network listener, certificate, sudo or production change.

**BLOCKED / F2b remainder:** observe actual Cancel and denial, then
revoke notification and stop capture/publishing ≤1 s with live
publication, explicit re-consent/restart, and no automatic capture.
Isolate and resolve the window delivery shortfall. Both capture modes
have been exercised; native publishing/rendering, end-to-end timing,
join, bitrate and resource measurements, independent NVENC attribution
and hardware decoding, and camera-shaped control remain unverified.

### Fedora G3 F2b — live display publish and revoke (2027-01-01)

**BLOCKED on interactive portal consent.** F2a's display capture-only
PASS and window delivery FAIL remain the relevant live-capture evidence.
This slice adds experiment-only glue for the live path. The independent
encoder and pipe-input transport controls below ran successfully.

**Implementation and method.** DP-3 remains 2560×1440@59.95, scale 1.
The ashpd 0.14.3 portal client makes a fresh single-monitor request
with no persisted grant. The inherited PipeWire remote feeds GStreamer
`pipewiresrc` → `videoscale`/`videoconvert` → 1920×1080 I420 appsink.
The worker feeds raw frames through stdin to the existing
`native-video` encoder, catalog and Hang publisher, and the standalone
loopback relay serves the S4 Chromium canvas watcher. The GTK chart's
16×16 cells scale to 12×12. The timestamp is wall-clock milliseconds
modulo 2³² at GTK drawing entry, matched to source metadata at
browser canvas paint (same host; software timing, no physical display
instrumentation). Score distinct frame IDs against 60 Hz, including
missing and >300 ms late frames. The user-revoke test records portal
Closed, last PipeWire arrival and worker/publisher end; a bounded
session close is labeled client-close. The steady run requests three
fresh watcher joins and 300 s of measurement. Resource samples include
the portal/GI/native publisher tree and the isolated Chrome watcher tree.
The runner and reproducible commands are in the
[portal probe README](../../experiments/moq-media/portal-probe/README.md).

**Consent attempt.** At 09:56:22 PST the first portal Start request
waited 180 s. No grant or response arrived; the client reported
`Error: deadline has elapsed` and `session close: Ok(())` at 09:59:22.
There was no consent-scoped PipeWire remote, capture, publish, watcher
join or revoke opportunity. This was a grant-only request. At 10:02:26
the active Wayland session was confirmed to report `LockedHint=yes`.
A fresh grant request was issued at 10:01 PST after the independent
controls. Cancel/deny trials belong to F2c.

**Independent hardware attribution (synthetic diagnostic).** The
missing grant prevented acquisition of a matched captured chart
segment. As a diagnostic, both encoders received the identical FFmpeg
`testsrc2` 1920×1080 I420 60 fps segment (120 frames, repeated 20 times
unpaced, 2,400 frames per path). Both targeted 8 Mb/s, 60-frame GOP,
zero B-frames and 8 Mb VBV buffer. NVENC used p4/ull/CBR; libx264 used
veryfast/zerolatency with a constrained rate. Stock Fedora FFmpeg 9.0.3
exposes h264_nvenc but lacks libx264; the software control used the
pre-existing Flatpak Freedesktop 26.08 FFmpeg and codecs-extra
libraries via a process-local library path. GPU samples are device-wide
`nvidia-smi` GPU/encoder utilization and memory, with a pre-run baseline.
CPU and RSS are GNU time's encoder process user+system time / harness
elapsed and maximum RSS. FPS includes startup and sampling overhead.
The unpaced CPU figures therefore describe encode throughput headroom.

| Encoder actually engaged | Frames | Effective fps | Mean cores | Peak RSS MiB | GPU / encoder utilization | GPU memory MiB | Payload |
| --- | ---: | ---: | ---: | ---: | --- | --- | ---: |
| FFmpeg h264_nvenc | 2,400 | 544.89 | 0.50 | 363.00 | 0/0% baseline; up to 9/50% during encode | 2,884 → 3,189 | 8.00 Mb/s |
| FFmpeg libx264 | 2,400 | 564.92 | 5.99 | 181.85 | 0/0% throughout settled encode (first sample retains prior NVENC utilization) | 2,884 | 8.08 Mb/s |

NVENC log reports `Loaded Nvenc version 13.1`, `Nvenc initialized
successfully`, NVIDIA RTX 4080 SUPER and `supports NVENC`; output
reported 2,400 encoded frames / 40,001,927 bytes. libx264 reported
2,400 frames / 40,409,491 bytes with encoder-specific I/P statistics.
Both exited zero. This establishes functional NVIDIA encode on the
reference machine for generated video. The matched **captured** segment
comparison remains BLOCKED. VAAPI remains unavailable from F1's
`vainfo` failure; no additional VAAPI work was attempted.
[Encoder aggregate](../../experiments/moq-media/results/fedora-f2b-encode-synthetic.json).

**Pipe-input publisher control.** A separate ten-second 600-frame
generated I420 binary-cell fixture passed through the new stdin mode
and standalone loopback WebTransport (`moq-lite-07`) to Chromium.
Catalog reports H.264 `avc3.42c02a`, 1920×1080, 60 fps, 8 Mb/s
configured. Publisher reported 600 encoded frames and 116,945 bytes
at EOF. The watcher observed 594 distinct canvas paints at
1920×1080, with no reported browser errors. This low-motion smoke
fixture is a functional transport control, and has no live-capture
quality verdict. The actual native encoder reports OpenH264,
LowLatency, low complexity, QP 22–51. The release binary has the
`openh264` feature enabled; moq-video 0.22.11 also exposes an upstream
`nvidia` feature, whose integration remains untested in this slice.
[Pipe smoke aggregate](../../experiments/moq-media/results/fedora-f2b-pipe-smoke.json).

| DESIGN §5.3 Fedora live metric | Bar | F2b result |
| --- | --- | --- |
| Display distinct presented FPS | ≥57 | BLOCKED |
| 1 s windows at ≥55 FPS | ≥95% | BLOCKED |
| Missing / late | ≤5% | BLOCKED |
| Fresh joins / p95 | ≥3 / ≤3 s | BLOCKED (0 live joins) |
| Draw-to-canvas-paint p95 | ≤300 ms | BLOCKED |
| Steady duration | ≥120 s (target 300 s) | BLOCKED (0 s) |
| Steady payload | 5–10 Mb/s at 8 Mb/s target | BLOCKED |
| Capture+encode+publish mean CPU / peak RSS | ≤2 cores / ≤750 MiB | BLOCKED |
| Watcher mean CPU / peak RSS | ≤2 cores / ≤750 MiB | BLOCKED |
| User-revoke notification to capture and publication stop | ≤1 s | BLOCKED (no granted session) |
| Hardware encode attribution | Verified backend and GPU use | PASS synthetic diagnostic; captured comparison BLOCKED |
| Window delivery and render | Same display bars | F2a capture FAIL retained; F2b window not run |

KWin window capture damage/update rate versus GTK counter redraw cadence
is a possible contributor to F2a's window shortfall; the component
remains unisolated. Fedora Tauri native rendering, hardware decode,
camera control and consent lifecycle remain open. F2c owns cancel/deny.

**Retry, effort and cleanup.** The second grant request also reached
its 180 s deadline at 10:04:23 PST, with `session close: Ok(())`.
The Wayland login remained locked at cleanup. Both grant attempts
therefore ended before publication. Neither is a user-revoke nor a
client-close-after-publication result. Evidence:
[first timeout](../../experiments/moq-media/results/fedora-f2b-revoke-picker-timeout.json)
and [retry timeout](../../experiments/moq-media/results/fedora-f2b-revoke-picker-timeout-retry.json).
The synthetic encode diagnostic ran at 09:59:39–09:59:47; the
successful pipe-input smoke at 10:00:48–10:00:58. F2b effort
09:54:36–10:04:27 PST (approximately ten minutes including both picker
waits). The locked release builds and Clippy checks passed, as did
JavaScript syntax checks and Git whitespace validation. The counter,
portal client, capture worker, publisher, watcher and relay are stopped;
ports 4443 TCP/UDP and 5179 TCP are clear. Generated certificates and
the synthetic RAM segment are removed. DP-3 remains at its original
2560×1440@59.95 mode and neither output was reconfigured.

Live F2b requires the unlocked graphical session and two explicit
DP-3 grants (revoke trial and fresh steady trial). No production
changes or commit.


### Fedora G3 F2c — fresh application identity and combined live display trial (2027-01-01)

**BLOCKED by the locked KDE session.** Two fresh application IDs
were registered successfully, but neither Start request received a
portal response within 180 seconds. The prior F2a display consent
and capture PASS and window capture FAIL stand. The operator had
been scheduled for the two picker interactions; during the actual
attempts logind reported `LockedHint=yes` and KDE's
`org.freedesktop.ScreenSaver.GetActive` returned true.

**Cancel/deny.** The probe accepts `--app-id` and calls ashpd 0.14.3's
host Registry before constructing the ScreenCast proxy (same shared
D-Bus connection). A direct registration without a desktop entry
failed at 10:05:44 PST: `ZBus Error: org.freedesktop.portal.Error.Failed:
Could not register app ID: App info not found for
'org.spec009.Cancel.t1798826744'`. A temporary local desktop entry
allowed registration of `org.spec009.Cancel.t1798826752` with portal
version 6. With `PersistMode::DoNot` and no restore token, the request
waited from 10:05:52 to 10:08:52 PST. Exact terminal result:
`session close: Ok(())`, then `Error: deadline has elapsed`.
No success (0), Cancelled (1), or Other (2) response arrived; no
PipeWire remote was opened and no capture worker started. There was
no unexpected grant in this attempt, so the conditional grant retry
was unnecessary. The registration setup failure preceded any picker.

The portal uses application identity for permission lookup; the
local screencast and kde-authorized permission-store files existed,
but both modification timestamps were unchanged across F2c.
`flatpak permission-show` returned no rows for either new registered
ID. Whether KDE remembered a grant in F2a remains unresolved; the
fresh-ID timeout cannot establish remembered-grant behavior or a
real Cancel/deny response. **Cancel/deny acceptance BLOCKED**, with
successful local session cleanup and no acquisition observed.
[Cancel evidence](../../experiments/moq-media/results/fedora-f2c-cancel.log).

**Combined live trial.** At 10:09:06 PST the loopback relay and
fullscreen DP-3 chart started using OpenSSL 3.5.9 from the installed
GNOME runtime. The live probe registered
`org.spec009.Live.t1798826946` and issued the 180-second picker
request. The request ended at 10:12:08 PST with
`session close: Ok(())` and `Error: deadline has elapsed` (client
exit code 1). The runner reported `capture failed before first chart
frame`. No live grant, capture, encoded frames, watcher launch, or
revoke notification occurred. No user or client-close-after-publication
revoke measurement exists.

The combined harness is prepared to scale the original
2560×1440@59.95 DP-3 capture to 1920×1080 I420, encode through the
existing native-video OpenH264 stdin path, send Hang video over the
standalone loopback relay, and score three fresh Chromium joins and
120 seconds of steady distinct binary-cell paints. Its post-steady
revoke wait is bounded by 210 s from first publisher stats. It records
the last successful publisher call wall-clock timestamp and both
wall-clock and monotonic portal notification timestamps, together
with capture end and watcher observations. These live measurements
remain unexercised. Draw-to-canvas-paint is same-host software timing.
[Live aggregate](../../experiments/moq-media/results/fedora-f2c-live.json).

| DESIGN §5.3 display metric | Bar | F2c result |
| --- | --- | --- |
| Presented distinct FPS | ≥57 average | BLOCKED, no frames |
| 1 s windows ≥55 FPS | ≥95% | BLOCKED |
| Missing/late | ≤5% | BLOCKED |
| Fresh joins / p95 | ≥3 / ≤3 s | BLOCKED, zero joins |
| GTK draw-to-canvas-paint p95 | ≤300 ms | BLOCKED |
| Steady interval | ≥120 s | BLOCKED, 0 s |
| Steady encoded payload | 5–10 Mb/s at 8 Mb/s target | BLOCKED |
| Capture+publish CPU / RSS | ≤2 cores / ≤750 MiB | BLOCKED, zero samples |
| Watcher CPU / RSS | ≤2 cores / ≤750 MiB | BLOCKED, zero samples |
| User revoke to last published frame / watcher freeze | ≤1 s publish stop | BLOCKED, no revoke |
| Hardware encode | Independent actual backend evidence | F2b synthetic NVENC PASS; NVENC-in-publish-path unintegrated |

**Remaining G3 display blockers:** real picker cancel/deny and
consented end-to-end display publish, steady quality and resources,
and user revoke. The native/Tauri renderer, hardware decode and camera
control are also still open under the full Gate 3 DESIGN. Window mode
was skipped; F2a window rate, compliance and missing/late FAIL remain.
No full G3 pass is claimed.

**Effort and cleanup.** F2c ran from 10:05:32 to 10:12:15 PST
(including both 180 s waits and setup). The first live setup attempt
hit the existing OpenSSL 3 version guard with system OpenSSL 4.0.4;
the installed GNOME runtime executable resolved it before picker #2.
Both locked release builds, Clippy with warnings denied, JavaScript
and shell syntax checks passed. Both portal sessions closed successfully;
the relay, GTK counter and runner exited. No capture worker, publisher
or watcher started. The temporary desktop entries and certificates
were removed, TCP/UDP 4443 and TCP 5179 were clear, and DP-3 remained
2560×1440@59.95 throughout. No production changes or commit.

### Fedora G3 F2d — unlocked-desktop cancellation and live display trial (2027-01-01)

**FAIL cancellation trial and partial display performance; PASS user
revoke.** The live browser path ran successfully, but the portal Closed
signal ended it before the planned 120-second steady interval.
F2a display capture-only PASS and window capture FAIL, and F2b synthetic
NVENC PASS, remain in force.

**Cancel/deny.** With Paul available, registered the fresh temporary
desktop app ID `org.spec009.Cancel.t1798827711`, ScreenCast version 6,
with the existing nonpersistent source selection and 180 s picker
timeout. The exact response was:

```
portal response: Success (0), 1 stream(s); remote not opened
session close: Ok(())
Error: unexpected grant during cancel probe
```

Exit code 1. No consent-scoped remote was opened and no capture worker
started. This failed the requested cancel proof. The harness cannot
observe the picker click directly, and no Cancelled (1) or Other (2)
response was received. Local acquisition terminated safely on the
unexpected grant. [Cancel log](../../experiments/moq-media/results/fedora-f2d-cancel.log).

**Live display.** Fresh ID `org.spec009.Live.t1798827740` granted one
MONITOR stream at position (0,0), DP-3 2560×1440@59.95. The existing GI
worker negotiated progressive I420 at 1920×1080, variable framerate
0/1, maximum 59951/1000. The fullscreen GTK chart's cells scaled from
16×16 to 12×12. The existing native-video stdin publisher encoded H.264
(`avc3.42c02a`, 1920×1080, target 60 fps, 8 Mb/s, zero reorder) with
actual **software OpenH264**, LowLatency, low complexity and QP 22–51.
The encoder log explicitly reported no hardware encoder available in
this build. Hang over WebTransport / moq-lite-07 reached headless Chrome
via the standalone loopback relay. Three fresh browser profiles joined
and produced chart-matched canvas paints. Scored 20 complete one-second
windows after the third join and one-second settling period. The run
ended spontaneously via the portal Closed notification during the
steady interval, approximately 23.5 s after publishing began.
The requested 120 s steady proof remains incomplete.

| DESIGN §5.3 display metric | Bar | F2d observation / verdict |
| --- | --- | --- |
| Distinct painted FPS | ≥57 | **FAIL** 54.00 (1,080 distinct frames) |
| 1 s windows ≥55 FPS | ≥95% | **FAIL** 9/20 (45%) |
| Missing/late | ≤5% | **FAIL** 120/1,200 (10.00%) |
| Fresh joins / p95 | ≥3 / ≤3 s | **PASS** 3, 81.2 ms (81.2, 65.3, 65.3 ms) |
| GTK draw-to-canvas-paint p95 | ≤300 ms | **PASS** 153 ms |
| Steady interval | ≥120 s | **INCOMPLETE** 20 s, early revoke |
| Encoded payload | 5–10 Mb/s | **PASS** 6.270 Mb/s |
| Capture+publish mean CPU / peak RSS | ≤2 cores / ≤750 MiB | **PASS** 1.259 cores / 169.70 MiB |
| Browser watcher mean CPU / peak RSS | ≤2 cores / ≤750 MiB | CPU **PASS** 0.525 cores; RSS **FAIL** 1,682.61 MiB |
| User revoke → final publish | ≤1 s | **PASS** +21.59 ms |
| Hardware encode | Actual backend attribution | Software OpenH264; F2b synthetic NVENC PASS; NVENC-in-publish unintegrated |

Rate, missing/late, payload and resources are short-interval observations;
the 120 s target was not met. Resource estimates use 19 process-tree
samples per side (publisher 3 processes, watcher 9), summed RSS and
process CPU deltas. The browser path measures canvas paint on the same
host, leaving Rust/Tauri native rendering and physical display timing
unproven. Geometry is scaled rather than a native 1080p capture in this
trial; F2a separately exercised native 1080p capture. No watcher errors.

**User revoke.** The portal client received Closed at monotonic
3317659784566 ns (epoch 1798827769560 ms), before any client-close
deadline and before worker exit. Classification: `user-revoke`.
Last captured frame was 2.03 ms before Closed. The capture bus reported
`gst-resource-error-quark: stream error: target not found (1)`, and the
worker ended 106.81 ms after Closed. Last successful publish was
21.59 ms after Closed; the publisher emitted its terminal report
(1,335 frames, 18,477,095 encoded bytes) and exited. Last matching
canvas paint was 91.7 ms after Closed, with no newer distinct matched
paint through the final watcher sample 3,230 ms after Closed
(3,138.3 ms without a new matched paint). Portal exit code 0; the
follow-up Close returned UnknownMethod / Object does not exist,
consistent with the portal having already destroyed the session.
No automatic recapture, no further publication after publisher exit.
[Sanitized aggregate](../../experiments/moq-media/results/fedora-f2d-live.json).

**Effort and cleanup.** Picker #1 started at 10:21:51 PST; picker #2
at 10:22:20, publication at 10:22:26, Closed at 10:22:49 and watcher
observation ended at 10:22:52. Reused both locked release binaries and
the F2c harness with an F2d mode alias to preserve historical aggregates.
No picker retries. Node and Bash syntax checks passed. The wrapper
removed temporary desktop entries, certificates and browser profiles;
relay, counter, portal, capture, publisher, watcher and runner stopped.
TCP/UDP 4443 and TCP 5179 were clear. DP-3 retained its original
2560×1440@59.95 mode. No sudo, production changes or commit.

### Fedora G4 F3 — PipeWire selected application audio (2027-01-01)

**PASS for the scoped OS capture, selection, isolation, lifecycle and
revoke cells. G4 remains BLOCKED for the combined Fedora media-path
measurements.** This slice covers the OS portion of the earlier F4/G4
checklist under DESIGN §5.4. Existing S5 synthetic MoQ transport and
A/V skew results remain valid.

Fedora 45 Workstation, PipeWire 1.6.12 (Pulse compatibility server 15.0),
WirePlumber 0.5.19, Python 3 and installed NumPy 2.5.5, on the graphical
host at `a7c57e4`. No portal/picker interaction, sudo, physical headset
output or hardware input capture. The three synthetic applications were
independent native `pw-cat` processes explicitly targeting three
`module-null-sink` nodes (`spec009_game`, `spec009_unrelated`,
`spec009_mic`, 48 kHz stereo s16le) with matching monitor sources.
Each 180 s WAV contains a train of 100 ms pulses every 500 ms,
with a distinct carrier and three frequency-coded decimal digits.
Restart replays from sequence zero. The stand-in mic signature is
independently routed. The selected recorder is `parec -d
spec009_game.monitor --format=s16le --rate=48000 --channels=2`,
with 20 ms requested latency and 10 ms process time. Separate diagnostic
recorders captured the other two monitors. Playback and recording use
`node.dont-fallback`, `node.dont-reconnect`, `node.dont-move` set to
true and verified in the live graph, preventing automatic retargeting.
Only the game process is routed to the selected virtual sink.

| F3 criterion | Bar | Result |
| --- | --- | --- |
| Real selected application capture | 48 kHz stereo, ≤1% late/missing, sequence integrity | **PASS** — 122.020 s steady, 243/244 scheduled IDs (0.41% inclusive missing, 0 late with 250 ms deadline). ID 248 was deliberately truncated by the transition to wrong route. All 243 complete-window IDs arrived in order, with 0% missing. Schedule-to-capture receipt median 26.067 ms, p95 31.230 ms, max 31.310 ms. |
| Unrelated and mic exclusion | ≥40 dB below selected, no individual detections | **PASS** — both ≥82.92 dB below game (16-bit correlation-floor bound), 0 detected unwanted signatures. Each independent 32 s monitor control decoded 63 own-source pulses with no game pulses. |
| Wrong-route negative | Lose game signature ≤2 s, return after restoring route | **PASS** — last nontrivial game PCM chunk 16.069 ms after stop, no complete game pulse during 3.032 s wrong-route window. Restored game first received at 43.024 ms. Follow-up unrelated monitor detected 6 game carrier impulses on the wrong route, max sustained amplitude 0.427229, then zero after restoration. |
| Application node stop / restart | No game payload ≤1 s; explicitly reselect intended source only | **PASS** — primary kill occurred during a quiet gap, previous PCM chunk 385.585 ms before kill; 3.018 s without game pulses. New process first marker at 39.286 ms. Active-edge follow-up last nontrivial PCM 30.817 ms after kill, 0 complete markers in killed interval; first marker after restart at 34.671 ms. Both other monitors had zero game carrier detections after restart. |
| Sink revoke | End capture ≤1 s | **PASS** — original unload command 4.270 ms, capture EOF 8.443 ms after request, previous nontrivial chunk 388.556 ms before request. Repeat targeted ongoing impulse: previous nontrivial chunk 9.887 ms before request, no post-request nontrivial PCM, unload command 6.548 ms, capture EOF 10.488 ms. Both `parec` and game `pw-cat` exited 1; `parec` reported `Stream error: Entity killed`. |
| Combined A/V skew | p95 absolute ≤80 ms | **BLOCKED / deferred** — no simultaneous F2 video in F3. S5 synthetic p95 6.60 ms remains PASS. |
| End-to-end encoded audio and combined resource cost | 48–160 kb/s, p95 join ≤2 s and playout ≤250 ms, added publisher ≤0.5 core / ≤100 MiB, disabled subscription stops ≤1 s | **BLOCKED** — F3 measures local raw PCM and capture receipt. Encoded MoQ publication/subscription, playback and matched video-only resource comparison are outside this slice. |

**Detector calibration.** The 10 ms FFT windows use the larger
stereo-channel correlation amplitude and median of three consecutive
windows for sustained carrier level. Threshold 0.08 identifies carrier
pulses; digits use their own frequency bins. Selected sustained
amplitude is 0.427228. Uncalibrated maximum unwanted carrier readings of
0.021537 and 0.006976 (25.95/35.74 dB attenuation) contain deterministic
spectral leakage from the game's abrupt digit transitions. To establish
the calibrated exclusion bound, align the known game WAV to the first
nonzero sample and compare all 5,832,000 stereo frames (121.5 s of
complete steady periods, including inter-pulse silence). Every channel
sample is bit-identical to the selected fixture, with zero residual
LSBs. Therefore the residual correlation at either unwanted carrier
is undetectable, bounded conservatively at one normalized 16-bit LSB
(0.00003052, 82.92 dB below game). The positive controls establish that
both signatures are detectable on their own monitor. The mixed
wrong-route follow-up detects the game carrier on the unrelated
monitor; its overlapped digits are not confidently decoded. The
selection evidence is the named sink/monitor link, process node changes,
and negative/positive capture controls, with no global monitor used.

Schedules use monotonic playback process launch time plus WAV sample
offsets. The receipt estimate interpolates within the observed 20 ms
capture chunks. It includes startup, sink/source buffering and pipe
delivery and may vary by chunk duration and scheduling delay. The
last-audio timings use receipt of the chunk containing the last
nontrivial PCM (>1500 LSB), an upper bound on its delivery time.
No acoustic or network latency is inferred. The repeat deliberately
targets the active impulse 2.07 s after playback launch and captures
all three monitors through the restart/revoke phases.

**Effort and cleanup.** Initial inventory and review at approximately
10:24–10:25 PST, primary measurement 10:25:53–10:28:14, supplemental
active-edge measurement 10:29:38–10:29:54, analysis and recording from
10:30 PST. Primary allocated modules 536870916 (game), 536870917
(unrelated), 536870918 (mic). Follow-up recreated all three with IDs
536870917, 536870918, 536870916 respectively. Both runs unloaded the game
module during capture and unloaded the two remaining modules after
terminating owned processes. Both pre/post sink and source name
inventories matched exactly: three sinks (two RAOP, one HyperX) and four
sources (their three monitors plus HyperX mono input). The active/suspended
state of existing devices can change independently. No F3 sink, source,
module or child process remains; no listening ports were opened.

Reproduction and teardown are in the [experiment README](../../experiments/moq-media/README.md#fedora-f3--selected-application-audio-on-pipewire).
[Sanitized aggregate including selection graphs](../../experiments/moq-media/results/fedora-f3-summary.json).
Raw WAV, PCM, monotonic schedules, receipt timestamps and unsanitized
baseline inventory are under `results/raw-f3/`, verified ignored.

### Fedora G2 F4 — real device voice and Tauri onboarding smoke (2027-01-01)

**G2 remains FAIL (essential pinned AGC), with acoustic and app-level
voice evidence still BLOCKED.** Fedora 45, Linux x86_64, KDE Wayland,
PipeWire 1.6.12 / Pulse compatibility 15.0, WirePlumber 0.5.19.
Worktree baseline `89f89b0`. Paul did not need to speak or manipulate
hardware. The existing S3 interop, IPC and digital AEC controls remain
separate evidence.

| F4 criterion | Verdict and observation |
| --- | --- |
| HyperX default microphone, 30 s, 48 kHz mono s16le | **FAIL signal / PASS stream acquisition**: 1,440,000 samples, all exactly zero. RMS and peak digitally silent (−∞ dBFS, aggregate floor −200 dBFS); no spectral energy. Pulse source unmuted, 100% volume. Hardware mute or other cause unverified. |
| NexiGo webcam microphone, same format and duration | **PASS presence/capture; level caveat**: RMS −18.10 dBFS, peak 0.00 dBFS, 99.976% nonzero, 12,975 full-scale samples (0.90%). USB card initially `off`; temporarily enabled `input:analog-stereo`, captured mono, restored `off`. |
| NS on real recordings, ≥6 dB | **PASS NexiGo**: −40.92 → −54.25 dBFS, 13.33 dB reduction. **BLOCKED HyperX**: zero recorded noise; numerical processor residual −120.87 → −118.64 dBFS (−2.23 dB change) cannot measure actual noise suppression. |
| AGC, ≥6 dB spread reduction for levels 12 dB apart | **FAIL**: both recordings, both adjacent 12 dB pairs, 12.00 → 12.00 dB, 0.00 dB reduction. The ±12 dB extremes likewise 24.00 → 24.00 dB. Replicates S3. No clipping or muted impulses in the processed fixtures. |
| HyperX acoustic bleed / AEC | **BLOCKED**: 15 s capture with 12 s far-end sequence, all mic samples zero. Projected bleed digitally silent (−∞ dBFS, −200 dBFS numerical floor; below −40 dBFS). Correlation and lag undefined for zero-energy capture. Nothing measurable to cancel; cannot distinguish closed-back isolation from inactive mic signal. |
| Default device switch, ≤2 s recovery | **PASS PipeWire/Pulse routing and PCM level transition**: same persistent `parec` process with explicit `@DEFAULT_SOURCE@`. Follow-up NexiGo route observed by 13.95 ms, first nonzero PCM by 73.78 ms; HyperX route by 66.84 ms, zero-level PCM by 97.38 ms and sustained through 2.56 s. App/relay subscriber recovery and playout remain BLOCKED. |
| Duplex HyperX in/out | **PASS OS routing**: active graph nodes 67 (sink), 68 (source), 131 (playback stream), 133 (capture stream), all running; active links 68→133 and stereo 131→67. `paplay` exit 0. Mic signal failure remains as above. |
| Linux Tauri GUI | **PASS connect screen render**: native release executable built and alive at 12 s; noninteractive Spectacle active-window PNG 1260×954, 100,103 bytes. Visual inspection shows Squelch window title, “Connect to an instance”, instance URL input and Connect button. Screenshot stored locally and ignored. |
| Tauri onboarding idle resources | 60.309 s, 61 samples, three processes; mean CPU 0.000995 cores, peak 0.00995 cores; summed RSS mean 565.71 MiB, peak 565.77 MiB. CPU below 1 core; RSS exceeds the 450 MiB Gate 2 reference even idle. This is an onboarding baseline, not the required native voice-load measurement. |
| Physical unplug/hotplug | **BLOCKED**: requires Paul's hands. |
| Acoustic speech processing/gating, actual Linux Tauri voice interop, login/chat GUI interaction | **BLOCKED / remaining**: no human acoustic speech fixture or app voice integration exercised. |

Spectrum uses Hann-windowed FFT relative power. NexiGo power by band
(Hz): 0–80 20.86%, 80–300 70.99%, 300–1000 6.24%, 1000–4000
1.51%, 4000–8000 0.24%, 8000–24000 0.17%. HyperX has zero power in
all bands. Webcam saturation is present in the raw data; a quarter-gain
mix prevents arithmetic clipping in the offline comparison. `processing-probe`
uses the existing S3 `moq_audio::aec::Processor` wrapping Sonora 0.3.0,
48 kHz 10 ms blocks, 12 s fixture, first 5 s excluded. Noise is the first
12 s of recorded PCM scaled by 0.25 (−12.04 dB), plus identical S3
75 ms three-frequency impulses every 500 ms. The initial unattenuated
webcam mix clipped; the recorded results use the corrected gain. NS
off/on uses identical mixed input and silent render; NexiGo on-peak
0.581, minimum impulse peak 0.575. AGC uses mixed input scaled to
0.25 × nominal and ±12 dB copies (input peaks ≤0.843; output peaks
≤0.611; minimum low/high pulse peaks ≥0.036/0.570). Offline acoustic
AEC skipped because no measured far-end return. No DSP implementation
added.

The far-end signal used S3 frequencies (400, 2200, 4000 Hz), 75 ms
bursts every 500 ms, digital peak −18.46 dBFS, `paplay --volume=32768`
(50% Pulse stream volume), explicit HyperX sink. Total playback sequence
length 16 s across primary and 4 s graph follow-up, only 2.4 s of
nonzero pulse windows. No RAOP playback. Reference-to-capture projection
search covers all valid offsets. The timing follow-up records route
identity and 50 ms PCM chunks through the same process; timestamps are
monotonic elapsed from `pactl set-default-source` request to inspection
and chunk delivery, including buffering. Zero after switching back is
consistent with the silent baseline and does not prove recovered speech.

**Build and resources.** Installed the pinned wasm-bindgen CLI 0.2.130
under the ignored experiment raw directory, ran `npm ci` and the web
production build with the available Node 22.23.4 / npm 10.9.9 (repository
pins newer versions), then `cargo build --release --locked` against
`desktop/src-tauri/Cargo.toml` (39.59 s, exit 0). GTK 3.24.52 and
WebKitGTK 2.54.5. Missing librsvg2-devel did not block executable build;
no bundle attempted. Used isolated XDG config/data/cache/state directories,
existing Wayland session and process-tree psutil CPU deltas and summed RSS
at 1 Hz, including WebKit children. SIGTERM to the owned process group
returned −15 and no surviving owned processes. No credentials entered.

**Effort and cleanup.** Review/build began approximately 10:32 PST;
primary audio 10:33:17–10:34:34, GUI 10:34:02–10:35:16, supplemental
switch/duplex 10:35 PST; analysis and documentation followed. Restored
original effective HyperX default source and original configured Bluetooth
source metadata, NexiGo card profile `off`, unchanged module inventory and
display configuration. No owned audio/GUI processes remain. No sudo,
production edits or commit.

Evidence: [audio aggregate](../../experiments/moq-media/results/fedora-f4-audio.json),
[processing aggregate](../../experiments/moq-media/results/fedora-f4-processing.json),
[route/duplex follow-up](../../experiments/moq-media/results/fedora-f4-followup.json),
[GUI aggregate](../../experiments/moq-media/results/fedora-f4-gui.json).
WAVs, screenshot, raw graph, build logs and isolated XDG directories are
under ignored `experiments/moq-media/results/raw-f4/`.

### Fedora G3 F6 — 1080p30 cap confirmation (2027-01-01)

**FAIL for full 1080p30 high-motion confirmation; BLOCKED for live
portal capture.** Both synthetic interop directions completed 120 s.
The native path delivered the requested geometry and bitrate but
missed frame rate. The browser path delivered 30 decoded fps but
rounded the geometry down and substantially exceeded the bitrate
target. These measurements inform the launch decision recorded
separately by F5.

Fedora 45 x86_64, Linux 7.3.11-300.fc45, Intel Core i9-14900KF,
Chrome 159.0.8154.58, Node 22.23.4; baseline `f4928fa`. Reused the
S4 upstream packages (moq-video 0.22.11, hang 0.22.7, @moq/publish
0.22.2, @moq/watch 0.22.1), loopback relay, WebTransport /
moq-lite-07. Native synthetic publisher requested 1080p30 H.264
at 4 Mb/s; browser synthetic publisher requested the same via
canvas and WebCodecs. Each steady interval followed 30 s settling
and three separate fresh join trials.

**Portal live (screen-shaped).** Started first, with a fresh
temporary desktop app identity, 180 s picker deadline and the F2
fullscreen counter on DP-3 (2560×1440@59.95, intended scale to
1920×1080). The counter advances its ID at 30 Hz; the capture
worker skips repeated IDs and requests 30 fps / 4 Mb/s OpenH264.
The portal returned `deadline has elapsed`, followed by a
successful session Close. No consent grant, PipeWire remote,
publisher or watcher started; no second picker. The planned run
automatically closes after its 120 s steady interval (140 s from
first publisher stats), but this acquisition never began.

**Scoring.** The 30 fps-cap tracker and screen reference use ≥29
distinct observed frames/s. Screen reference additionally applies
≥29 in 95% of one-second windows, ≤5% missing/late, p95 join ≤3 s,
and p95 draw-to-paint ≤300 ms. The camera-shaped synthetic tracker
uses p95 join ≤2 s; window and missing/late scores are reported
against the same thresholds for comparison. Payload is scored
against a 4 Mb/s target, using 2.5–5 Mb/s as the proportional
adaptation of DESIGN §5.3's 5–10 Mb/s band for 8 Mb/s. Each
endpoint uses ≤2 logical cores mean and ≤750 MiB peak summed RSS.
All rates below use the requested 30 fps schedule, including
encoder omissions.

| Adapted 30 fps criterion | Portal → browser (screen-shaped) | Native → browser (camera-shaped) | Browser → native (camera-shaped) |
| --- | --- | --- | --- |
| Effective geometry 1920×1080 | BLOCKED | PASS 1920×1080 | FAIL 1920×1072 |
| Steady ≥120 s | BLOCKED | PASS 120 s | PASS 120 s |
| Distinct observed fps ≥29 | BLOCKED | FAIL 21.85 painted (2,622) | PASS 30.00 decoded (3,600) |
| ≥29 fps in ≥95% of 1 s windows | BLOCKED | FAIL 0/120 | PASS 120/120 |
| Missing/late ≤5% | BLOCKED | FAIL 27.19% | PASS 0.00% |
| Three fresh joins, p95 ≤3 s screen / ≤2 s tracker | BLOCKED | PASS 66.38 ms (64.80, 65.56, 66.38 ms) | PASS 36.62 ms (35.20, 36.62, 35.57 ms) |
| Generation-to-observation p95 ≤300 ms | BLOCKED | PASS 122.73 ms canvas paint | PASS 20.01 ms decode callback |
| Encoded application payload 2.5–5 Mb/s (4 target) | BLOCKED | PASS 3.996 Mb/s (3.990 received) | FAIL 7.659 Mb/s |
| Publisher mean CPU ≤2 cores / peak RSS ≤750 MiB | BLOCKED | PASS 0.445 cores / 190.63 MiB | CPU PASS 0.672 cores; RSS FAIL 1,499.47 MiB |
| Watcher mean CPU ≤2 cores / peak RSS ≤750 MiB | BLOCKED | CPU PASS 0.235 cores; RSS FAIL 1,682.38 MiB | PASS 0.212 cores / 121.41 MiB |
| 1080p30 row outcome | **BLOCKED** | **FAIL** | **FAIL** |

**Motion and bitrate.** Both synthetic sources generated all 3,600
scheduled IDs. The native source cycles 31 precomputed moving
triangular luma gradients with changing 8-pixel noise tiles in
one-third of the grid and a moving box. The browser uses moving
color gradients and changing 8-pixel grayscale noise tiles, also
with the original binary counter. These are intentionally demanding
synthetic motion cases; the charts differ and no natural-camera
quality or rate claim follows. The earlier S4 4 Mb/s native camera
control produced only 0.386 Mb/s. F6 reaches the target under
load, but native timestamped encoder stats show 21.84 encoded
fps over 119.20 s, closely tracking the 21.85 painted fps.
The upstream OpenH264 software encoder reported LowLatency,
low complexity, QP 22–51 and frame drops allowed. Browser watcher
CDP reported software FFmpegVideoDecoder; no decoder late/error/stall
counts. This localizes the principal observed rate loss to the
native publisher encode output. Browser publisher CDP reported
OpenH264RsVideoEncoder, software, constant bitrate mode 4 Mb/s,
with a logged warning that bitrate control with frame skipping
disabled cannot be controlled in the selected rate control modes.
Actual output was 30.00 fps at 7.659 Mb/s. Both catalog and native
decode confirmed 1920×1072, repeating the S4 geometry resolver
limitation. No native decoder backend attribution was captured.
No hardware publish-path verification in F6; F2b independent
NVENC evidence remains separate.

Latency uses matching binary ID and low-epoch timestamp and S4
round-trip alignment. Browser maximum calibration bounds were
1.59/1.68 ms (native→browser/browser→native), common intervals
overlapped, and host wall discrepancy was ≤1.02 ms. Native
observation is decode-only. Browser observations are canvas paint
callbacks, with no physical scanout timing. Missing/late counts
use source generation interval against 3,600 scheduled frames,
while distinct fps uses observation interval. The two intervals
can differ at their endpoints. Payload is encoder application
bytes; native receiver does not expose byte counts in this harness.

**Resources.** Each endpoint has 119–120 samples at nominal 1 Hz.
CPU uses cumulative process-tree time deltas (Linux ps displays
whole seconds, so individual intervals are quantized). RSS sums
all browser helpers (nine processes) including shared pages,
with no idle baseline subtracted. The watcher RSS miss is a
headless Chrome harness measurement, and the browser publisher
RSS has the same caveat. Native/Tauri production rendering and
resource usage remain unproven.

**HyperX recheck (G2).** Five seconds of mono 48 kHz s16le from
the explicit HyperX source yielded 240,000 samples, zero nonzero
samples. RMS/peak digitally silent (−∞ dBFS, aggregate floor
−200 dBFS). Still silent, so room-tone processing and bleed
repetition skipped; no playback. F4's NexiGo NS result and
other F4 observations stand.

**Effort and cleanup.** Review/setup 11:38–11:39 PST. The one
portal picker started 11:39:30, timed out 11:42:32. Synthetic
initial attempts 11:42:37–11:42:50 failed because the S4 runner
selected an absent Playwright-bundled browser; switched Linux
to installed Chrome and resumed, preserving incomplete raw
attempts. Native steady 11:43:34–11:45:34; browser steady
11:46:14–11:48:14. HyperX 11:48:30–11:48:35; documentation
and checks followed. Locked release native-video build, Node
and Bash syntax, Python compilation and git whitespace check
passed. Relay, portal, counter, native and Chrome experiment
processes terminated; TCP/UDP 4443 and TCP 5179 clear,
temporary certificates and desktop app entry removed, no
temporary Chrome profiles remain. DP-3 retained its original
2560×1440@59.95 mode. No sudo, production edits or commit.

Evidence: [portal aggregate](../../experiments/moq-media/results/fedora-f6-live.json),
[synthetic aggregate](../../experiments/moq-media/results/fedora-f6-synthetic.json),
[mic aggregate](../../experiments/moq-media/results/fedora-f6-mic.json),
[runbook](../../experiments/moq-media/portal-probe/README.md).


## Fedora phase rollup + decision

2027-01-01 PST · F1–F6 evidence through `33a9ca4`. Mac and Fedora
reference phases executed. Final spike closeout records Paul's accepted
selection and the remaining engineering gates. The [S8 recommendation](#trigger-analysis-and-recommendation-proposed)
is retained as the historical proposal.

| Gate | Final verdict | Evidence and outstanding coverage |
| --- | --- | --- |
| G1 — browser voice | **PASS** (synthetic) | [S2](#gate-1-results), unchanged. |
| G2 — native/Tauri voice | **FAIL** (essential AGC) | 0.00 dB spread reduction on [Mac](#processing-probe-and-fail-condition-evidence) and [Fedora F4](#fedora-g2-f4--real-device-voice-and-tauri-onboarding-smoke-2027-01-01). Fedora OS device switch and duplex routing and Tauri connect-screen GUI PASS; acoustic evidence BLOCKED by digitally silent HyperX mic. App-level voice interop, playout recovery and hotplug remain BLOCKED. |
| G3 — Wayland screen/video | **FAIL** at the original 60 fps target; **partial** 30 fps evidence | [F2a](#fedora-g3-f2a--wayland-portal-capture-only-2027-01-01) display capture and display/window consent PASS; window fps FAIL. Safe abort on unexpected grant PASS (no remote opened); actual picker cancel/deny trial FAIL, semantics BLOCKED. [F2d](#fedora-g3-f2d--unlocked-desktop-cancellation-and-live-display-trial-2027-01-01) revoke PASS, 60 fps end-to-end FAIL: 54 distinct fps, watcher RSS 1,682.61 MiB, 20 s of planned 120 s. [F6](#fedora-g3-f6--1080p30-cap-confirmation-2027-01-01) browser publisher sustained 30 fps (geometry, bitrate and RSS misses); native OpenH264 21.84 encoded fps FAIL; portal-live BLOCKED after consent timeouts in F2b/F2c/F6. |
| G4 — Wayland game audio | **BLOCKED** (combined A/V deferred) | [F3](#fedora-g4-f3--pipewire-selected-application-audio-2027-01-01) PipeWire selected-app capture, unwanted-source isolation and node lifecycle PASS; combined A/V end-to-end delivery, skew and matched resources BLOCKED/deferred. [S5](#mac-sub-results-vs-design-54-bars) synthetic transport PASS. |
| G5 — mobile | **BLOCKED** (desk research only) | [S6](#sourced-mobile-feasibility-matrix) artifacts and feasibility documented; native Android integration and physical-device tests remain open. |

Original priority-gate tally: 1 PASS, 2 FAIL, 2 BLOCKED. The
first-pass 30 fps target changes the launch scope; the original
measurement verdicts stand. S7 cross-cutting failures and blocked
coverage also stand.

### Accepted decision and first-pass engineering gates

Paul (2027-01-01):

> launch on moq with a 30fps cap for now and lock in that as the goal for our first pass add voice/video
>
> we'll lock in moq only for now, but might reconsider livekit when we add mobile support

[Decision 022 as amended](../../docs/decisions.md#decision-022-amendment-accepted-2027-01-01)
records moq.dev as the selected first-pass voice/video stack following
the first usable text-chat release. This supersedes the S8 proposed
trigger for a separately authorized ≤1-day LiveKit comparison. The
first pass caps video renditions at 30 fps, maximum 1080p30. Decision
021's 1080p30 camera target stands; 1080p60 screen share is a later goal.
The cap defines the implementation goal; full 1080p30 qualification
is still outstanding.

The following are first-pass engineering gates carried forward from
the spike:

- **AGC:** integrate an existing APM-class processing library and meet
  the essential level-spread reduction requirement (≥6 dB for inputs
  12 dB apart). Pinned moq-audio gave 0.00 dB on
  [Mac S3](#processing-probe-and-fail-condition-evidence) and
  [Fedora F4](#fedora-g2-f4--real-device-voice-and-tauri-onboarding-smoke-2027-01-01).
- **Native hardware encode:** integrate a supported hardware encoder
  in the native publisher and qualify the 1080p30 path. Independent
  [F2b NVENC](#fedora-g3-f2b--live-display-publish-and-revoke-2027-01-01)
  synthetic throughput was 544.89 fps; [F6](#fedora-g3-f6--1080p30-cap-confirmation-2027-01-01)
  OpenH264 encoded 21.84 fps.
- **Authorization, isolation and admission:** implement application-scoped
  grants, revocation and admission policy including quotas. The bare
  anonymous relay forwarded unintended audience payload in
  [S7 isolation](#3-audience-isolation-design-6); scoped compensation
  passed, while [admission/quotas](#2-relay-admission-quotas-and-cache-design-6)
  remain incomplete.
- **Live portal 1080p30 re-proof:** qualify capture through publication
  and playback at the capped target, including sustained delivery,
  geometry, bitrate, timing and endpoint resources. [F2a](#fedora-g3-f2a--wayland-portal-capture-only-2027-01-01)
  passed display capture-only; [F2c](#fedora-g3-f2c--fresh-application-identity-and-combined-live-display-trial-2027-01-01)
  and [F6](#fedora-g3-f6--1080p30-cap-confirmation-2027-01-01) consent
  retries timed out.

LiveKit remains unadopted; reconsider at mobile support or sooner if
the AGC or 1080p30 gates fail.

### Effort

The [Mac accounting](#effort-and-budget-accounting) gives 3 h 52 min
gross elapsed slice effort, including known overlap. The Fedora
recorded clock span from F1 relay start (09:45:33 PST) through F6's
last mic sample (11:48:35 PST) is 2 h 03 min, including inter-slice
gaps and waits (including the roughly one-hour gap before F6). Combined documented elapsed proxy is approximately
**5 h 55 min against the 36 h Mac-spike design budget** (30 h 05 min
difference). Fedora setup before F1 relay start and documentation
after F6 are outside those timestamps, including F5 closeout;
active engineering effort is not precisely recorded. The 36 h
total and 8 h glue caps were the original Mac-spike design budget.
The combined figure is reported for transparency; no separate
Fedora glue timesheet exists.

### Remaining open items

- Retry portal-live 1080p30 with confirmed consent and actual cancel/deny
  responses; qualify both display and window paths, including native
  rendering, resource/bitrate targets and combined game-audio A/V.
- Integrate NVENC in native publishing and verify active backend and
  end-to-end performance.
- Select and integrate an existing APM-class AGC library.
- Isolate the window-mode capture fps shortfall recorded in F2a.
- Paul to check HyperX hardware mute and repeat acoustic mic/AEC/NS
  tests once signal is present; app-level voice recovery and hotplug
  proofs remain outstanding.
- Test physical iOS/Android devices and revisit the LiveKit option when
  mobile support is added.
- Complete the outstanding S7 policy, quality adaptation, admission,
  resource/load and deployment checks before production use.

### F5 cleanup verification

Read-only checks found no remaining spike processes or listeners on
TCP/UDP 4443, 4444, 4445, 4451, 4452, 4460, 4463, 4465, 5179 or 55439.
No generated spike certificate directory, PEM/key/certificate files
in the experiment (excluding dependency and build trees), or temporary
portal desktop entries remain. The local NSS trust database had no
certificate entries; the Fedora system trust-anchor directory was empty.
The effective default audio source is the original HyperX mono input
and DP-3 is at its original 2560×1440@59.95 mode. F5 changes only the
decision log, spec documentation and roadmap. No new media measurements
were taken.
