# Fedora G3 portal capture probe

The independent Cargo workspace locks the Linux-only ashpd client. The
counter uses the installed GTK4 Python binding and the capture sink uses
GStreamer/PipeWire through GI. No media bytes leave the machine or are saved.

On the Fedora reference Wayland session, select a 1920×1080@60 output
(e.g. DP-3) using KDE display settings. Run:

```sh
cargo build --release --locked
/usr/bin/python3 counter.py DP-3
# In another terminal, from this directory:
target/release/portal-probe monitor > ../results/fedora-f2a-monitor.log 2>&1
target/release/portal-probe cancel > ../results/fedora-f2a-cancel.log 2>&1
target/release/portal-probe window > ../results/fedora-f2a-window.log 2>&1
```

Choose the output showing the chart for monitor mode, click Cancel for
cancel mode, and choose spec009-counter for window mode. Close the counter
and restore the original output mode after the probes.

The top-left 896×16 strip shares S4's little-endian 24-bit sequence
and 32-bit millisecond timestamp. The sequence follows a 60 Hz monotonic
schedule. Its timestamp is sampled at GTK draw entry. Capture timestamps
are CLOCK_MONOTONIC at appsink pull, modulo timestamp wrap; timestamp
quantization is below 1 ms. The measured latency includes draw/compositing,
PipeWire and appsink consumption. Each run scores 60 seconds from the first
valid chart frame. Missing is measured against 3,600 scheduled frames,
late means over 300 ms, and windows use first arrivals of distinct sequence
IDs. No encoded or rendered receiver path is exercised.

The portal session stays alive while its consent-scoped PipeWire remote FD
is inherited by the capture worker. Cancel never opens a remote. Session
close is attempted after every outcome.

## F2b live publish

From the media experiment directory, build both locked release binaries.
Use the S1-compatible OpenSSL 3 executable through `OPENSSL` and installed
Google Chrome (Playwright's `chrome` channel). Run on the graphical Wayland
session with the DP-3 output at its original 2560×1440 mode.

```sh
cargo build --release --locked --bin native-video
cargo build --release --locked --manifest-path portal-probe/Cargo.toml
segment=$(mktemp /dev/shm/f2b-chart.XXXXXX)
F2B_SEGMENT="$segment" ./fedora-f2b.sh revoke
./fedora-f2b.sh steady
```

Grant DP-3 explicitly for each run. During the first run, stop sharing
from KDE after the publisher becomes active. The second run needs a
fresh grant and three fresh watcher joins, followed by 300 seconds of
steady measurement. The capture client closes its session at the end
of the bounded run if no portal Closed notification arrives.

The consented worker scales PipeWire frames to 1920×1080 I420, passes
complete raw frames over stdin to the existing native-video encoder,
and logs chart metadata. The GTK counter uses wall-clock milliseconds
in this mode. Its original 16×16 cells become 12×12 at 1080p. The S4
canvas renderer samples those cells after its paint callback. This
measures GTK draw entry to browser canvas paint on one machine. Missing
and late frames are scored against the scheduled 60 Hz rate. The
publisher process tree includes the portal client, GI worker and
native-video process. The watcher tree includes its Chrome children.
The 120-frame encode-control segment is optional, held in a private
temporary RAM file and limited to frames with valid chart metadata.

For the independent hardware/software comparison, run the following
from the media experiment directory with a libx264-enabled FFmpeg
binary and its library directory (Fedora's stock FFmpeg lacks libx264).
Both paths replay the same segment with 8 Mb/s target, 60-frame GOP,
zero B-frames and low-latency presets. GPU samples use NVIDIA's device
and encoder utilization counters.

```sh
/usr/bin/python3 fedora-f2b-encode.py "$segment" "$x264_ffmpeg" "$x264_library_path"
unlink "$segment"
```

The native publisher is currently built with the upstream OpenH264
backend. The separate attribution probe uses NVIDIA's FFmpeg backend
and an independent libx264 software control. The S4 browser watcher
still measures the upstream Hang/WebTransport path.

## F2c cancellation and combined display measurement

The host portal Registry requires a desktop entry for a registered app ID.
Use a temporary, valid reverse-DNS ID for each cancellation attempt:

```sh
id=org.spec009.Cancel.t$(date +%s)
desktop_dir="${XDG_DATA_HOME:-$HOME/.local/share}/applications"
mkdir -p "$desktop_dir"
desktop_file="$desktop_dir/$id.desktop"
printf '[Desktop Entry]\nType=Application\nName=Spec009 Cancel Probe\nExec=/bin/false\nNoDisplay=true\n' > "$desktop_file"
trap 'unlink "$desktop_file"' EXIT
portal-probe/target/release/portal-probe cancel --app-id "$id"
```

Run from the media experiment directory with an unlocked KDE desktop.
Cancel the picker; the expected response is ashpd
`Response(Cancelled)` (portal code 1). The client closes the session
without opening a PipeWire remote, even on an unexpected grant.

For the combined live run, set `OPENSSL` to the same OpenSSL 3
executable and run `./fedora-f2b.sh f2c`. The wrapper registers a
new temporary application ID and removes its desktop entry at exit.
Select DP-3 and share; wait for the third fresh watcher join and
`STEADY COMPLETE` before stopping sharing from KDE. The run scores
120 seconds after the final join (or the available shorter interval
if sharing ends early), and waits for revoke up to the portal client's
210-second deadline measured from the first publisher stats. The
publisher records its last successful publish call timestamp;
the portal logs both monotonic and epoch timestamps for Closed or
client-close, and the watcher is sampled for three seconds after exit.
The capture-worker exit preceding Closed is labeled separately.

## Fedora F6 30 fps cap confirmation

From the media experiment directory, with the original DP-3 mode and
OpenSSL 3 selected as above:

```sh
cargo build --release --locked --bin native-video
cargo build --release --locked --manifest-path portal-probe/Cargo.toml
./fedora-f2b.sh f6
VIDEO_ID=fedora-f6 VIDEO_ROWS="f6-native f6-browser" VIDEO_JOINS=3 VIDEO_SECONDS=120 ./video-matrix.sh
node summarize-f6.mjs fedora-f6
/usr/bin/python3 fedora-f6-mic.py
```

Select Entire screen, DP-3, Share for the single portal run. The picker
has 180 seconds. A fresh desktop identity is registered for the run.
After the first publisher stats the portal closes automatically after
140 seconds, allowing three fresh watchers and a 120-second steady
interval. Keep DP-3 on the counter chart until the session closes.
The chart sequence advances at 30 Hz, and repeated captured sequence
IDs are skipped before encoding. Capture is scaled to 1920×1080,
with a 30 fps encoder configuration and 4 Mb/s target. The live chart
remains the tiled screen fixture. The synthetic controls use moving
gradients, changing noise tiles and the binary counter. Browser receive
uses the direct paint callback; native receive uses the decode callback.
The pinned browser encoder may round requested 1080 height to 1072.
Report effective catalog and observed geometry separately.

The synthetic runs each use three fresh independent joins and one 120 s
steady trial after 30 s warm-up. Raw data is ignored under results/raw;
the F6 summary retains numeric metrics and codec/backend evidence.
The mic probe records five seconds from the explicit HyperX source.
Only if the signal is present does it repeat room-tone and NS
processing and a four-second moderate-volume bleed fixture on HyperX.
