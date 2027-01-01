#!/usr/bin/python3
"""Capture only decoded chart metadata; no desktop frames are saved."""
import collections
import json
import math
import sys
import time
import gi

gi.require_version("Gst", "1.0")
gi.require_version("GstApp", "1.0")
gi.require_version("GstVideo", "1.0")
from gi.repository import Gst, GstApp, GstVideo

Gst.init(None)
fd, node = map(int, sys.argv[1:])
pipeline = Gst.parse_launch(
    f"pipewiresrc fd={fd} path={node} do-timestamp=true ! "
    "video/x-raw ! videoconvert ! video/x-raw,format=BGRx "
    "! appsink name=sink sync=false max-buffers=2 drop=true"
)
sink = pipeline.get_by_name("sink")
bus = pipeline.get_bus()
pipeline.set_state(Gst.State.PLAYING)
start = None
frames = []
invalid = 0
caps_text = None
deadline = time.monotonic() + 90
try:
    while time.monotonic() < deadline:
        message = bus.pop_filtered(Gst.MessageType.ERROR | Gst.MessageType.EOS)
        if message:
            if message.type == Gst.MessageType.ERROR:
                error, debug = message.parse_error()
                raise RuntimeError(f"{error}: {debug}")
            raise RuntimeError("unexpected PipeWire EOS")
        sample = sink.emit("try-pull-sample", 100_000_000)
        arrival = time.monotonic_ns()
        if start is not None and arrival >= start + 60_000_000_000:
            break
        if sample is None:
            continue
        caps = sample.get_caps()
        if caps_text != caps.to_string():
            caps_text = caps.to_string()
            print(json.dumps({"caps": caps_text}), flush=True)
        info = GstVideo.VideoInfo.new_from_caps(caps)
        buffer = sample.get_buffer()
        meta = GstVideo.buffer_get_video_meta(buffer)
        stride = meta.stride[0] if meta else info.stride[0]
        offset = meta.offset[0] if meta else info.offset[0]
        if info.width < 896 or info.height < 16:
            invalid += 1
            continue
        row = buffer.extract_dup(offset + 8 * stride, 896 * 4)
        bits = [row[(bit * 16 + 8) * 4] for bit in range(56)]
        seq = sum((v > 128) << bit for bit, v in enumerate(bits[:24]))
        stamp = sum((v > 128) << bit for bit, v in enumerate(bits[24:]))
        latency = (arrival // 1_000_000 - stamp) & 0xffffffff
        valid = all(v < 50 or v > 200 for v in bits) and latency < 5000
        if start is None:
            if not valid:
                continue
            start = arrival
            print(json.dumps({"measurement_start_monotonic_ns": start}), flush=True)
        if valid:
            frames.append((arrival, seq, stamp, latency))
        else:
            invalid += 1
finally:
    pipeline.set_state(Gst.State.NULL)

if start is None or time.monotonic_ns() < start + 60_000_000_000:
    raise RuntimeError("no full 60-second chart measurement")
distinct = {}
for arrival, seq, stamp, latency in frames:
    distinct.setdefault(seq, (arrival, stamp, latency))
windows = collections.Counter((v[0] - start) // 1_000_000_000 for v in distinct.values())
latencies = sorted(v[2] for v in distinct.values())
late = sum(v > 300 for v in latencies)
missing = max(0, 3600 - len(distinct))
print(json.dumps({
    "duration_s": 60, "arrival_frames": len(frames) + invalid,
    "valid_frames": len(frames), "invalid_frames": invalid,
    "distinct_frames": len(distinct), "distinct_fps": len(distinct) / 60,
    "windows_at_least_55": sum(windows[i] >= 55 for i in range(60)),
    "window_counts": [windows[i] for i in range(60)],
    "missing_vs_60hz": missing, "late_over_300ms": late,
    "missing_late_percent": (missing + late) / 36,
    "latency_ms": {"min": min(latencies), "p50": latencies[math.ceil(len(latencies)*.5)-1],
                   "p95": latencies[math.ceil(len(latencies)*.95)-1], "max": max(latencies)},
    "sequence_span": [min(distinct), max(distinct)],
}), flush=True)
# Raw timing evidence contains only the synthetic chart's decoded numbers.
for arrival, seq, stamp, latency in frames:
    print(json.dumps({"arrival_monotonic_ns": arrival, "seq": seq,
                      "source_monotonic_ms_low32": stamp, "latency_ms": latency}))
