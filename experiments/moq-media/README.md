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
