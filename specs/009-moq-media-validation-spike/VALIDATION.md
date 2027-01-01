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
