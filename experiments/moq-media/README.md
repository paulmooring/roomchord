# MoQ media spike — relay baseline and browser voice

Independent Cargo and npm workspace. See [Spec 009 validation](../../specs/009-moq-media-validation-spike/VALIDATION.md) for results. All listeners and clients use IPv4 loopback. The relay grants anonymous access under `spike` for synthetic tests.

## Prepare

Run from `experiments/moq-media/` with Rust, Node, npm and OpenSSL 3 installed.

```sh
cargo install moq-relay --version 0.22.6 --locked --root "$PWD/bin"
bin/bin/moq-relay --version
cargo build --locked
npm ci
npx playwright install chromium  # Only if matching browser is absent.
./generate-certs.sh
```

On macOS, the system LibreSSL generated a key rejected by the relay. Set `OPENSSL=/opt/homebrew/opt/openssl@3/bin/openssl` when running the script if using Homebrew OpenSSL 3. The default invocation generates two independent short-lived self-signed ECDSA identities, including an intentionally wrong trust anchor. Stop the relay before regenerating. The `certs/` directory is ignored and private material is created with a restrictive umask. No system trust-store changes are needed.

## Start and verify relay

```sh
mkdir -p logs
bin/bin/moq-relay relay.toml >logs/relay.log 2>&1 &
relay_pid=$!
lsof -nP -a -p "$relay_pid" -i
curl -fsS --max-time 5 --cacert certs/localhost.pem https://127.0.0.1:4443/certificate.sha256
```

Expect UDP and TCP `127.0.0.1:4443`, with TCP listening for HTTPS/WSS. The certificate contains both `localhost` and `127.0.0.1` SANs. Use the explicit IPv4 address to avoid ambiguous IPv6 localhost resolution.

## Smoke clients

```sh
target/debug/moq-media-smoke wt certs/localhost.pem
target/debug/moq-media-smoke wss certs/localhost.pem
node browser-smoke.mjs
target/debug/moq-media-smoke wt certs/wrong.pem   # Expected nonzero exit and TLS error.
target/debug/moq-media-smoke wss certs/wrong.pem  # Expected nonzero exit and TLS error.
```

Native trust is scoped to the supplied PEM, with system roots disabled. WT runs with WS fallback disabled, and WSS uses an explicit WSS URL. The native handshake has a 6-second library deadline and 8-second outer deadline; graceful close has a separate one-second bound. Browser WT uses the upstream certificate-hash API with fallback disabled and an 8-second handshake deadline. The Node script starts a temporary Vite server at `127.0.0.1:5179`, launches headless Chromium, prints the negotiated protocol and transport, and closes both browser and server. No media is published or subscribed in S1.

## Stop and clean up

```sh
kill -TERM "$relay_pid"
wait "$relay_pid"
lsof -nP -iUDP:4443 -iTCP:4443 -iTCP:5179
rm certs/localhost.key certs/localhost.pem certs/wrong.key certs/wrong.pem certs/openssl.cnf
rmdir certs
```

The relay should report a completed drain and exit successfully. The final `lsof` should have no output if the ports are unused. Optionally remove `logs/`, `target/`, `bin/` and `node_modules/` to reclaim disk space. Retain both lockfiles.

## S2 — synthetic bidirectional browser voice

The S2 runner uses the pinned upstream Publish audio capture/encoder and Watch
broadcast/source/decoder. Each peer owns a fresh persistent browser profile; a
WebAudio worklet generates independent seeded mono PCM (48 kHz), connects it to
a MediaStreamDestination and passes the digital audio track to Publish. A
second worklet detects the numbered impulses on the Watch decoder's real-time
playback graph. No microphone permission or physical audio route is required.
Both graph monitoring destinations have zero gain. All wire/container framing,
encoding, buffering, transport and decoding come from the pinned libraries.
The encoder targets Opus 32 kb/s, one rendition `audio/voice` on
`spike/<run>/<peer>.hang`. The receiver uses a fixed 100 ms upstream Sync delay.

The fixture encodes the peer and sequence into three simultaneous frequency
digits, once every 500 ms, on distinct seeded noise. The detector locates the
onset, then identifies the digits in the next 45 ms (confidence ratio >2 for
each digit). It reports the original onset frame, rather than the end of digit
decoding. IDs fit in 12 bits for all specified trial durations. Source and
playback frames are mapped to host epoch using each AudioContext's frame clock,
and browser/runner clock offsets are sampled via three clock round trips per
sample. This is digital playout-callback timing. The measured latency excludes
physical output device latency. Each 5 min trial excludes 30 s warmup and
allows 1.5 s for delayed detections. The gap between consecutive recognized pulses is a conservative stall proxy;
player underrun, skip and stall counters are included separately.
Process-tree RSS and cumulative CPU time
come from macOS/Linux `ps`, sampled every second. RSS sums mappings, including
shared pages; subtract the participant's own 10 s idle baseline peak and mean
CPU. Raw JSONL includes encoder/player totals, confidence, transport attempts,
protocol, clock checks and process samples.

### WASM co-load smoke

From this directory with the repository's matching wasm-bindgen CLI and
wasm32 target installed, run the existing web core build and exercise its
BrowserClient alongside the unlocked synthetic voice worklet. This needs
port 5179 free and does not connect to a relay or chat server.

```sh
npm --prefix ../../web run build:core
node voice-wasm-smoke.mjs
```

### Matrix on macOS / Docker Desktop

Use the preparation commands above, stopping any existing relay or prior S2
router first. The Docker helper builds an arm64 image, creates a private
bridge and uses NET_ADMIN only within the router. Host browsers reach the
forwarded endpoint on loopback 4444; TCP and UDP are DNATed to the host's
S1 relay on 4443. The router uses separate egress queues for the two UDP
directions. A TCP health control and qdisc/firewall counters are saved.
WSS must use actual trusted TLS. The S2 `--ca` generation mode creates a separate seven-day ECDSA
CA and signed leaf for each of the good and wrong identities. The CA has
critical DNS/IP name constraints for localhost and 127.0.0.1. The matrix
temporarily adds only the good CA as an SSL trust root in the macOS login
keychain, then removes that trust and certificate at exit. Chromium rejected
ordinary WSS with the S1 self-signed leaf despite macOS's scoped trust
entry, so use the signed-leaf mode for S2. Do not run concurrently
with another experiment using these ports or generated identities.

```sh
npm ci
npx playwright install chromium webkit  # If these runtimes are absent.
OPENSSL=/opt/homebrew/opt/openssl@3/bin/openssl ./generate-certs.sh --ca
./voice-router.sh build
mkdir -p logs results/raw
VOICE_ID=g1-local ./voice-matrix.sh
```

Allow about 75 minutes for the full matrix. Clean, shaped and UDP-blocked
rows each use ten fresh joins and three independent 300 s intervals.
Fallback skips steady trials if no join established WSS on both peers.
Restore and bad-cert are single controls. WebKit uses one 900 s session.
Approve the login keychain trust and removal prompts if macOS presents them.
Keep the machine awake and avoid switching audio devices during measurement.
For a detached run use the same
commands, replacing the final line with:

```sh
VOICE_ID=g1-local nohup ./voice-matrix.sh >logs/g1-local-supervisor.log 2>&1 &
echo $! >logs/g1-local-supervisor.pid
tail -f logs/g1-local-supervisor.log
```

The supervisor records each runner exit in `logs/g1-local-exits.log` (0 pass,
1 measured failure, 2 blocked/error). A router or TLS setup blocker is recorded
and the independent bad-cert control still runs. The matrix returns 1 if a
runner reports a failure, otherwise 2 if any row was blocked, otherwise 0.
Use `VOICE_ROWS="fallback restore bad-cert"` to select only those rows
when repeating a previously collected matrix. Per-row raw files and
incremental trial summaries are under `results/raw/g1-local-<row>/`. An
interrupted trial leaves its partial JSONL. For an individual row, start the
relay as in S1, and use the same topology and cert state as the corresponding
matrix row. Examples for a direct WT resume or fresh single trial:

```sh
VOICE_ID=g1-local VOICE_RESUME=1 VOICE_RELAY_PID="$relay_pid" node browser-voice.mjs clean
VOICE_ID=g1-recheck VOICE_TRIAL=steady-2 VOICE_RELAY_PID="$relay_pid" node browser-voice.mjs clean
```

For shaped/fallback/restore, start `./voice-router.sh start` and run
`./voice-router.sh shape` or `./voice-router.sh block` as appropriate; use
`VOICE_URL=https://127.0.0.1:4444 VOICE_ROUTER=moq-s2-router` with the runner
and preserve `./voice-router.sh counters` before and after. Use `unshape` and
`unblock` before the restore row. Trust the generated good CA for WSS/WebKit as
described in the script. For the bad-cert row, stop the good relay, replace
its config's two certificate/key paths with `certs/wrong` and restart while
the harness still pins the original certificate. The runner observes actual
transport constructor attempts and rejects media establishment in that row.

After the supervisor exits, verify cleanup:

```sh
lsof -nP -iTCP:4443 -iUDP:4443 -iTCP:4444 -iUDP:4444 -iTCP:5179
docker ps -a --filter name=moq-s2-router
docker network ls --filter name=moq-s2-private
```

Check that the generated root is absent (expect item not found) and no
matching SSL trust setting remains before deleting the files.

```sh
security find-certificate -c 'Roomchord S2 localhost test CA' "$HOME/Library/Keychains/login.keychain-db"
security dump-trust-settings 2>&1 | grep 'Roomchord S2'
```

If interrupted before traps run, stop the experiment relay and browser runner
and remove the test router with `./voice-router.sh stop`. On macOS remove
the generated CA trust if still present, then repeat the checks above.

```sh
security remove-trusted-cert certs/localhost-ca.pem
fingerprint=$(openssl x509 -in certs/localhost-ca.pem -noout -fingerprint -sha1 | cut -d= -f2 | tr -d :)
security delete-certificate -Z "$fingerprint" "$HOME/Library/Keychains/login.keychain-db"
```

After normal or manual cleanup, remove the disposable identities.

```sh
rm -f certs/localhost.key certs/localhost.pem certs/wrong.key certs/wrong.pem
rm -f certs/localhost-ca.key certs/localhost-ca.pem certs/wrong-ca.key certs/wrong-ca.pem
rm -f certs/openssl.cnf certs/wrong-relay.toml
rmdir certs
```

Raw logs and private material are gitignored. Keep the sanitized aggregate
results and the Spec 009 validation record.

Generate the sanitized aggregate from completed trial summaries and raw
measurements (this also checks that both shaped netem queues carried
packets and that the UDP-drop rule counted packets):

```sh
node summarize-voice.mjs g1-local
```

For the archived Gate 1 evidence, the clean recheck used the S1 leaf and
the same relay, fixture and WT pin mode as the original. With the original
relay already running, these were the two supplemental trials. Use new IDs
for any future measurements to preserve the original files.

```sh
for trial in steady-1 steady-2; do
  VOICE_ID=s2-clean-recheck VOICE_RESUME=1 VOICE_TRIAL="$trial" \
    VOICE_RELAY_PID="$relay_pid" node browser-voice.mjs clean
done
```

Stop the relay and remove old test trust before regenerating. The single
CA retry used only the fallback row. To regenerate the published JSON from
the retained raw files, run only the last command.

```sh
OPENSSL=/opt/homebrew/opt/openssl@3/bin/openssl ./generate-certs.sh --ca
VOICE_ROWS=fallback VOICE_ID=s2-ca-retry ./voice-matrix.sh
node summarize-voice.mjs s2-matrix s2-clean-recheck s2-ca-retry
```

The two optional IDs supply extra clean steady trials and a separate fallback
matrix. Trials carry their source run ID. The original fallback evidence is
under `rows.fallback.original`. A failed repeat still fails the row. Invalid
clean timing trials remain visible and do not count toward the three required
intervals. The aggregate retains the original runner exit status and the calibrated
result. The fixed browser-to-runner epoch offset is estimated from the intersection
of all minimum-RTT ping intervals (each widened by 1 ms for browser clock
quantization). If the entire session has no common intersection, the scorer
checks ten-second windows, requiring each window to have a common
intersection and adjacent offset estimates to differ by at most 2 ms.
Uncertainty is bounded using the sender/receiver audio clock offset ranges
and the two maximum intersection half-widths. A failed calibration blocks
clock alignment. An audio clock
discontinuity can block a run even when all numbered pulses were received.

## S3 native voice (Gate 2 host control)

The independent workspace now includes `native-voice` (shared Rust runner
and JSON-command CLI) and `processing-probe`. Native voice uses
`moq-audio = 0.22.11`, `moq-mux = 0.22.11`, Hang 0.22.7 and the existing
moq-net/moq-tokio 0.22.6. The audio producer accepts supplied PCM directly.
The native detector observes decoded PCM at the decode callback; the browser
detector observes the S2 digital playout callback. Both use the S2 numbered
500 ms impulse fixture. Native Opus uses the upstream kodecs-opus software
backend, 48 kHz mono, 32 kb/s, 20 ms packets, continuous synthetic input with
the default Opus tuning. A source change updates the fixture amplitude and
noise seed while retaining the encoder and session. Gate close calls upstream
`Producer::discontinuity` and stops writing PCM until reopened.

Run from this directory, with the S1 relay installed in `bin/bin/`, Chromium
installed and npm dependencies available. Use fresh run IDs to avoid mixing
samples in raw files.

```sh
cargo check --workspace --all-targets --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo build --release --locked --bins
target/release/processing-probe > results/s3-processing.json
OPENSSL="$(brew --prefix openssl@3)/bin/openssl" ./generate-certs.sh
bin/bin/moq-relay relay.toml > logs/s3-relay.log 2>&1 &
relay_pid=$!
trap 'kill "$relay_pid" 2>/dev/null || true; wait "$relay_pid" 2>/dev/null || true; rm -f certs/localhost.pem certs/localhost.key certs/wrong.pem certs/wrong.key certs/openssl.cnf; rmdir certs' EXIT
VOICE_ID=s3-example node native-matrix.mjs browser
VOICE_ID=s3-example node native-matrix.mjs native
node summarize-native.mjs s3-example
```

Each row runs ten fresh joins, 30 seconds warmup plus 300 seconds steady, and
a source switch followed by ten gate cycles. Repeat the rows with distinct
IDs for independent steady repetitions (the full design calls for three).
For a single diagnostic, set `VOICE_TRIAL=probe`, `join-1`, `steady`, or
`cycles`. `VOICE_SECONDS` overrides steady duration for diagnostics only.
Raw IPC metadata, browser measurements, process samples and errors are
gitignored under `results/raw/<id>-<row>/`. The matrix samples native process
trees via macOS `ps` at 1 Hz during steady intervals, taking differences of
cumulative CPU time and peak summed RSS. 100% CPU is one logical core.
Receive payload rates come from upstream decoder byte counters. Browser
clock offset is bounded by minimum-RTT epoch pings, with audio clock ranges
and native system-epoch alignment included in the aggregate. Native
decode timing is a synthetic diagnostic, and actual hardware playout
and acoustic latency remain Fedora work.

For manual CLI use, the JSON config includes the exact remote peer allowlist
(the other of A/B), loopback WT URL and scoped trust PEM. Run A and B with
the same run name in two terminals:

```sh
target/release/native-voice '{"url":"https://127.0.0.1:4443","trust":"certs/localhost.pem","run":"manual","peer":"A"}'
target/release/native-voice '{"url":"https://127.0.0.1:4443","trust":"certs/localhost.pem","run":"manual","peer":"B"}'
```

Type one JSON command per line on stdin. The supported command payloads are
`{"command":"select","source":1}`, `{"command":"gate","open":false}`,
`{"command":"gate","open":true}`, and `{"command":"stop"}`. EOF also stops
the runner. Stdout carries metadata status (roughly 1.96 Hz): epoch times,
transport/protocol, selected source, gate, current subscription’s cumulative received bytes and
numbered pulse observations/confidences. Audio samples and encoded payloads
remain within Rust. The digital processing probe uses the existing
`moq_audio::aec::Processor` with NS/AGC toggles and render reference; its
explicit Sonora adaptive-AGC diagnostic exercises the same locked processing
dependency.

### Opt-in Tauri harness

The standalone `tauri-harness/` crate embeds the same runner. Build from
the experiment directory (the target directory is shared solely to reuse
the compile cache).

```sh
CARGO_TARGET_DIR="$PWD/target" cargo build --release --locked --manifest-path tauri-harness/Cargo.toml
target/release/moq-voice-tauri
```

The page issues start, stop, source select and status invokes. Status
polling waits 500 ms after each response; the response contains only
transport/protocol, source, gate, byte count, running/error and call count.
Run `VOICE_ID=s3-tauri-example node tauri-smoke.mjs` with the relay running to launch the release
binary directly and record the actual metadata IPC trace for 12 seconds.
Alternatively, set `MOQ_VOICE_SMOKE=1` to run the UI's start, select and stop commands
automatically with the default `tauri-smoke` room, peer A. Start a CLI peer
B in that room to exercise the media path and inspect stdout for the
metadata-only IPC trace. Stop both binaries after the smoke.

After stopping the relay, ensure ports 4443, 4444 and 5179 are clear, and
delete `certs/`. The S3 self-signed leaf is pinned by Chromium and loaded
as a scoped Rust trust PEM, so no login-keychain trust installation is
needed. The S2 cleanup commands above verify that no test CA remains.

## S4 — Gate 3 synthetic video on macOS

The standalone WT relay and the S1 scoped certificate flow are reused. The
experiment adds pinned `moq-video 0.22.11` (VideoToolbox on Apple, OpenH264
software fallback enabled). The native CLI opens upstream `encode::Sink` and
`encode::Publisher` to measure actual encoded access-unit bytes, or upstream
`decode::Consumer` for a decode-only observer. No custom codec, container or
native renderer participates. Browser publishing feeds paced canvas
`VideoFrame`s into upstream Publish Video Capture/Encoder; the watcher uses
Watch Video Source/Decoder/Renderer with its Canvas2D backend and 100 ms Sync
delay. All source frames are generated live.

The chart uses a moving tiled grayscale background and moving square, plus
56 black/white 16-pixel cells containing a 24-bit counter and the low 32
bits of epoch milliseconds. This is a binary visual counter and timestamp,
read at cell centers without OCR. Each source schedules its counter from
elapsed time at the target rate, skipping missed source ticks. Browser
watcher observations subscribe to the upstream renderer's painted timestamp
and sample pixels from its actual output canvas. An independent
requestAnimationFrame observer tracks the most recently observed counter for
comparison. The default canvas uses a readback-optimized 2D context. Set
`VIDEO_PAINT_OBSERVER=0` to reproduce the initial rAF-only observer. That
observer can miss actual media-timed canvas paints between animation callbacks.
The native observer reads the decoded I420 luma plane. Native timing ends
at decode callback, and browser timing ends at canvas observation; physical
scanout and Fedora native rendering are separate proofs.

From this directory, with the S1 relay installed, run:

```sh
npm ci
npx playwright install chromium # only when the pinned runtime is absent
cargo check --workspace --all-targets --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo build --release --locked --bin native-video
OPENSSL="$(brew --prefix openssl@3)/bin/openssl" VIDEO_ID=s4-local \
  VIDEO_ROWS="browser-native native-browser camera" ./video-matrix.sh
```

Each interop row uses five independent fresh watcher joins with a live
publisher, then 30 s warmup and one 300 s steady interval. Rows are sequential
so competing workloads do not contaminate the resource measurements.
The camera row is 1920×1080 at 30 fps with a 4 Mb/s target. The optional
`vp8` row is a 1280×720 at 30 fps, 2 Mb/s browser-to-browser software
portability control. Native VP8 encoding is absent from this pinned crate,
and libvpx decoding is an opt-in system dependency. Example of a short
VP8 diagnostic:

```sh
OPENSSL="$(brew --prefix openssl@3)/bin/openssl" VIDEO_ID=s4-vp8 \
  VIDEO_ROWS=vp8 VIDEO_TRIAL=probe VIDEO_SECONDS=30 ./video-matrix.sh
```

For background supervision use `nohup` with the same command, redirect stdout
and stderr to a file in `logs/`, and record the supervisor PID.
Use a new run ID for a new independent repetition. To resume a stopped
matrix with completed rows or joins, use the original ID and
`VIDEO_RESUME=1`; completed trial summaries are skipped. An interrupted
trial preserves its JSONL. On resume the runner archives partial trial files
into a timestamped subdirectory before restarting that trial. `VIDEO_TRIAL=join-1`, `steady`, or `probe` selects one
trial. `VIDEO_SECONDS` and `VIDEO_JOINS` are diagnostic overrides. The
supervisor stops its own relay and deletes its generated identities at exit,
including when interrupted. It refuses existing certs and occupied ports.

Raw logs are under `results/raw/<id>-<row>/`, with per-trial source and
observed counter events, error logs, backend/media log evidence, clock pings,
process resource samples and incremental summary JSON. Chromium CDP Media
domain properties identify the active WebCodecs implementation where exposed,
and Rust logs VideoToolbox's actual session hardware flag. Browser
WebCodecs configure requests alone do not establish a hardware backend.
Resource samples at one-second intervals use cumulative CPU time and summed
RSS of each process tree from macOS `ps`. CPU is reported in logical cores,
with shared pages counted in each process's RSS. OS codec-service utilization
outside the tree is not attributed to the participant. The summary records
sender access-unit rate and browser decoder byte rate where available.
The smoke runner exit code reflects completion or execution errors; the
scorer below evaluates measured thresholds, including failures.

Recreate the archived aggregate after the required rows, optional VP8
control and painted-observer retry complete:

```sh
node summarize-video.mjs s4-final s4-vp8 s4-paint
```

The scorer retains both the initial and retry results. Per-row clock
interval intersections determine whether generation-to-observation latency
is qualified under DESIGN §4. Browser canvas timestamps measure digital
paint or rAF observation, and no claim is made about physical scanout.

Check teardown after each run:

```sh
lsof -nP -iTCP:4443 -iUDP:4443 -iTCP:4444 -iUDP:4444 -iTCP:5179
test ! -e certs
```

Gate 3 Fedora portal, PipeWire, Linux hardware and native rendering remain
separate blocked cells. See Spec 009 VALIDATION.md for the measured Mac
sub-results and the remaining quality/adaptation rows.

## S5 / Gate 4 synthetic game audio (Mac host control)

Run the native S4 1080p30 chart with a matching stereo Opus source. Three
separately named Hang broadcasts use the same run ID:
`spike/<run>/game.hang`, `unrelated.hang`, and `mic.hang`. Each carries
`audio/main`. The game subscriber selects the game broadcast and the S4
`video.hang` broadcast. A separate short subscriber explicitly selects
the two other broadcasts as a positive detection control. No OS capture
permissions or audio device are needed.

```sh
cargo build --release --locked --bin native-video
OPENSSL="$(brew --prefix openssl@3)/bin/openssl" VIDEO_ID=s5-local \
  VIDEO_ROWS=game ./video-matrix.sh
node summarize-game.mjs s5-local
```

Use a fresh ID for each invocation. The supervisor uses S1 scoped leaf
trust, loopback WebTransport, and its existing relay/certificate cleanup
trap. Default measurements are one 30 s warmup and one 300 s steady
interval for video-only and video-plus-game respectively, with five fresh
game joins during the combined warmup. The background unrelated and mic
tracks are hosted by a separate native process, keeping the measured
publisher tree comparable. The raw JSONL and intermediate summary are in
`results/raw/<id>-game/`, and the sanitizer writes
`results/s5-game-summary.json`. Short investigations can set
`GAME_SECONDS`, `GAME_WARMUP`, `GAME_JOINS` and
`GAME_ONLY=baseline|combined`; those investigations cannot establish the
default steady-duration and join-count bars.

The audio source sends 48 kHz, two-channel PCM to the upstream Opus
producer, with 128 kb/s requested and 20 ms frames. Every half second a
100 ms pulse contains a 12-bit counter (three 16-frequency digits) and a
source-specific tone (400, 800 or 1200 Hz), over low-level stereo
background tones/noise. Its schedule is anchored to the host epoch using
a monotonic Tokio interval. The S4 chart carries its own generated frame
counter and low 32 bits of the same host epoch. The receiver reads actual
decoded PCM with the upstream consumer and detects onset and confirmed
counter. Match audio to the expected scheduled ID and the nearest
validated chart generation timestamp before measuring the difference in
receiver callback times. The metrics are digital decode-detector timing.
The physical audio device and physical display are deferred.

The correlation detector measures both PCM channels with a Goertzel
amplitude at each source's signature frequency and uses the larger
channel amplitude. A signature spans five 20 ms windows; use the maximum
three-consecutive-window median to quantify sustained leakage, with
single-window maxima retained for codec transients. The short control
establishes detectable numbered source IDs and signal levels; quiet
windows establish the detector noise floor. Report attenuation in
20 log10(selected sustained amplitude / measured unwanted amplitude).
The detector requires amplitude 0.08 and confident digits to identify a
pulse. Compare the sustained levels to the 40 dB bar and retain the
single-window threshold-crossing count. The receiver payload rate uses
upstream consumed Opus packet-byte counters.

Sample the same native video publisher process tree at 1 Hz using the
S4 cumulative CPU/RSS method. After steady measurement, remove the game
producer and route, observe the original subscriber through the disable
window and establish a fresh game-only subscriber after restoration.
The same source labels and sequence schedule are retained. Check
subscription catalogs, received bytes, impulses, and signature levels.
This experiment establishes synthetic routing/transport evidence. The
Fedora reference still requires real PipeWire per-process/node selection,
exclusion of unrelated process and microphone capture, node stop/restart,
revocation within one second, intended-node reselection, and distinction
from a global-monitor diagnostic (DESIGN §5.4).

The optional partial socket diagnostic uses two timestamped snapshots
from `nettop -n -P -x -L 1 -J bytes_in,bytes_out -p <pid>` per native
process and relay during steady time. Store each JSONL record with
`role`, `time` (epoch ms) and `nettop` (CSV text) in the run's
`network.jsonl`; the sanitizer reports counter deltas separately.

## S7 — host relay policy, isolation and load diagnostics

Run only with ports 4443–4445, 4451–4452, 4460, 4463, 4465, 5179 and
55439 free. The standalone is the S1-installed 0.22.6 binary. The
`embedded-relay` workspace member links the published 0.22.6 library,
uses the same TOML/env/CLI loader, retains the upstream media listener and
additionally serves an independent Axum health listener on 4451.
SIGUSR1 initiates media-only drain; the canary lives for two seconds after
the media task returns. Failure of the shared process kills both listeners.

Python 3.14+ (UUIDv7 support), `websocket-client`, Docker Desktop, the
existing S2 router image and an existing Spec 007-compatible chat binary
are required for the chat diagnostic. No root build or server source change
is needed. Use a fresh run directory; the fixed S7 raw names are refused
if they already exist. Archive previous raw folders before repetition.
Do not use the regular project database or server.

```sh
cargo build --release --workspace --locked --bins
OPENSSL=/opt/homebrew/opt/openssl@3/bin/openssl ./generate-certs.sh
python3 -u s7-measure.py
python3 summarize-s7-host.py
python3 -u s7-revoke.py
S7_CHAT_BINARY=/absolute/path/to/existing/server python3 -u s7-chat-step.py
node summarize-s7-step.mjs
python3 -u s7-cache.py
S7_CACHE_ID=s7-cache-embedded S7_CACHE_EMBED=1 python3 -u s7-cache.py
python3 -u s7-shutdown.py
cargo check --workspace --all-targets --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
```

The measurement scripts own only the processes they start. They write raw
logs, config, resource samples and metrics under `results/raw/s7-*`.
The scratch chat container is named `moq-s7-chat-db`, exposes PostgreSQL
only on 127.0.0.1:55439 and is removed after explicitly dropping
`s7_chat`. The chat listener uses the generated leaf on 4452, separate
from the media and canary sockets. The chat driver uses the existing
login, invite/register/approve, connect-ticket and WSS v2 interfaces.
One message per health sample alternates between two disposable users
and records sender acknowledgement and recipient event. The full
DESIGN §6 load reference requires 20 messages/s plus the Linux mixed
media scenario. This run is a light host control.

The native `s7-peer` uses the S3 synthetic PCM source and Opus producer.
Publisher join records handshake elapsed; watcher counters record decoded
frames and received Opus payload bytes per exact path. The scale row uses
10, 25 and 50 independent publishing sessions with two independent
watchers, each requesting every publisher. Resources are single relay
process cumulative CPU-time deltas and peak resident memory. The default
60 sample intervals per row produce a short diagnostic (actual wall
duration recorded); set `S7_SCALE_SECONDS=300` for longer voice-only rows.
The 50-publisher topology has 100 directed subscriptions, distinct from
the design's grouped 80 subscriptions and separate video mix. The
per-client announcement limit is two, with one deliberately over-limit
session. A static anonymous `spike` grant demonstrates cross-audience
access; two disjoint relay instances with `spike/A` and `spike/B` grants
demonstrate the compensating deployment control. The fixed synthetic
principal strings in the loopback HTTP auth decider are test fixtures
only. Revalidation every second and expiry exercise upstream lease
handling. No production credentials or policy system are used.

The S2 browser probe's opt-in `VOICE_STEP=1` changes the existing
NET_ADMIN router at approximately 60 s (20 ms and 1% random loss per UDP
direction) and restores it at 180 s. The transition log records command
completion and both queue counters before removal. The S2 callback scorer
partitions the unchanged digital timing measurements into before/during/
after windows; recovery requires two consecutive overlapping five-second
windows at baseline callback latency/missing bounds. The browser voice
rendition remains fixed. No video adaptation is inferred.

For the optional host high-resolution control, start the S1 relay
with the same certs and run the existing S4 counter/paint harness with
explicit 1440p30/10 Mb/s and 4K30/18 Mb/s configurations:

```sh
bin/bin/moq-relay relay.toml >logs/s7-quality-relay.log 2>&1 &
relay_pid=$!
trap 'kill -TERM "$relay_pid" 2>/dev/null || true; wait "$relay_pid" 2>/dev/null || true' EXIT
VIDEO_ID=s7-quality VIDEO_TRIAL=probe VIDEO_SECONDS=30 node video-matrix.mjs s7-1440
VIDEO_ID=s7-quality VIDEO_TRIAL=probe VIDEO_SECONDS=30 node video-matrix.mjs s7-4k
node summarize-s7-quality.mjs
kill -TERM "$relay_pid"
wait "$relay_pid"
trap - EXIT
```

These short runs prove only the observed geometry, paint and source rate.
They do not exercise a simulcast ladder or network adaptation.

For the targeted setup and shutdown retries, use
`S7_CHAT_SETUP_ONLY=1` with the same chat binary and
`S7_SHUTDOWN_ID=s7-shutdown-retry` with the shutdown script.
The cache retry ID can likewise be selected using `S7_CACHE_ID`.

The cache fixture uses timestamp-keyed fetches in its millisecond timescale.
The cache diagnostic configures 32 MiB target and a one-second idle window,
advertises a two-second track max age and sends bounded 4 MiB fixture
groups over the upstream library. Explicit HTTPS group fetches and the
internal cache-byte gauges observe retained data and eviction. Cache bytes
are independent of RSS. Only loopback ops endpoints are enabled.

After all selected runs, delete the generated certs and verify no owned
listening sockets or disposable containers and networks remain. Preserve
any unrelated PostgreSQL development/test container.

```sh
for file in localhost.pem localhost.key wrong.pem wrong.key openssl.cnf; do
  if [ -f "certs/$file" ]; then unlink "certs/$file"; fi
done
rmdir certs
lsof -nP -iTCP:4443 -iUDP:4443 -iTCP:4444 -iUDP:4444 -iTCP:4445 -iUDP:4445 \
  -iTCP:4451 -iTCP:4452 -iUDP:4452 -iTCP:4460 -iTCP:4463 -iTCP:4465 \
  -iTCP:5179 -iTCP:55439
docker ps -a --filter name=moq-s7-chat-db --filter name=moq-s2-router
docker network ls --filter name=moq-s2-private
test ! -e certs
```

## Fedora F3 — selected application audio on PipeWire

Run from this directory in the existing Fedora user audio session. Requires
`pactl`, `pw-cat`, `parec`, Python 3 and installed NumPy. No sudo, portal,
physical output or microphone access is needed.

```sh
pactl list short sinks
pactl list short sources
python3 fedora-f3.py
python3 fedora-f3.py --active-edge
python3 fedora-f3-analyze.py
pactl list short sinks
pactl list short sources
git check-ignore results/raw-f3/game.wav results/raw-f3/game.pcm
```

The runner creates three 48 kHz stereo null sinks using
`pactl load-module module-null-sink sink_name=spec009_{game,unrelated,mic}
rate=48000 channels=2 channel_map=front-left,front-right format=s16le`
(one invocation per name). It records each returned module ID before
starting any playback. Dedicated native `pw-cat --playback --target
spec009_game --latency 20ms --properties ... FILE.wav` processes use the
explicit respective sink name and no-fallback, no-move and
no-reconnect node properties. Each WAV is a 180 s train of 500 ms-spaced,
numbered stereo test impulses and starts over at process restart. Each
`parec -d spec009_game.monitor --format=s16le --rate=48000 --channels=2
--latency-msec=20 --process-time-msec=10` likewise has those properties
and explicitly selects the respective monitor. The runner verifies routes
from the live Pulse-compatible PipeWire graph. The game capture is
continuous through wrong-route, process removal, explicit restart and
sink removal. Positive control captures run on the unrelated and mic
monitors during the steady game capture. The short active-edge follow-up
reuses the WAVs, records all three monitors through the lifecycle, and
schedules kill and sink removal 2.07 s after their respective playback
launches to target the active numbered impulse.

The runner kills its own child processes and unloads its own modules in a
finally block (including on SIGTERM). If interrupted by SIGKILL, first
terminate only the experiment's surviving children (check their
`spec009_f3` names/command lines), then inspect
`results/raw-f3/modules.json` and `pactl list short modules`. Run
`pactl unload-module ID` for each still-loaded F3 module ID after checking
its arguments match the corresponding test sink. Compare the sink/source
names with the pre-run inventory in `results/raw-f3/baseline.json`;
leave other applications and devices alone.

Raw WAVs, PCM, local device names, monotonic schedules, stderr and
per-read capture timestamps are under the ignored `results/raw-f3/`.
The analyzer writes a sanitized `results/fedora-f3-summary.json`.
Receipt timing is relative to process launch plus WAV sample offsets;
it includes renderer startup, sink/monitor buffering and pipe receipt,
with no physical-device or network playout measurement. The analyzer
calculates the maximum sustained carrier correlation and calibrates its
leakage against the exact selected WAV, comparing every sample of the
complete steady periods to bound the residual signal. Onset receipt
is interpolated within each captured chunk, and last nontrivial PCM
uses the containing chunk's receipt timestamp as an upper bound.
