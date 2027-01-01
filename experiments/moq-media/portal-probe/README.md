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
