#!/usr/bin/python3
"""Portal-scoped I420 capture, feeding the existing native-video encoder."""
import json
import os
import subprocess
import sys
import time
import gi

gi.require_version("Gst", "1.0")
gi.require_version("GstApp", "1.0")
from gi.repository import Gst, GstApp

Gst.init(None)
fd, node = map(int, sys.argv[1:])
pipeline = Gst.parse_launch(
    f"pipewiresrc fd={fd} path={node} do-timestamp=true ! video/x-raw ! "
    "videoscale ! videoconvert ! video/x-raw,format=I420,width=1920,height=1080 ! "
    "appsink name=sink sync=false max-buffers=2 drop=true"
)
sink = pipeline.get_by_name("sink")
bus = pipeline.get_bus()
fps = int(os.environ.get("F2B_FPS", "60"))
config = dict(run=os.environ["F2B_RUN"], publish=True, width=1920, height=1080,
              fps=fps, bitrate=4000000 if fps == 30 else 8000000, frames_stdin=True)
pub = subprocess.Popen(["target/release/native-video", json.dumps(config)], stdin=subprocess.PIPE)
def log(**data):
    print(json.dumps(data), flush=True)
last = None
count = 0
last_seq = None
segment = None
if os.environ.get("F2B_SEGMENT"):
    segment = os.fdopen(os.open(os.environ["F2B_SEGMENT"], os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600), "wb")
pipeline.set_state(Gst.State.PLAYING)
try:
    began = time.monotonic()
    while True:
        message = bus.pop_filtered(Gst.MessageType.ERROR | Gst.MessageType.EOS)
        if message:
            log(kind="capture_bus", message=str(message.type),
                error=str(message.parse_error()[0]) if message.type == Gst.MessageType.ERROR else None,
                monotonic_ns=time.monotonic_ns())
            break
        sample = sink.emit("try-pull-sample", 100_000_000)
        now = time.monotonic_ns()
        if sample is None:
            if (last and now-last > 1_000_000_000) or time.monotonic()-began > 15 and last is None:
                log(kind="capture_idle", monotonic_ns=now)
                break
            continue
        last = now
        if count == 0:
            log(kind="capture_start", time=time.time_ns()/1e6, monotonic_ns=now, caps=sample.get_caps().to_string())
        data = sample.get_buffer().extract_dup(0, sample.get_buffer().get_size())
        if len(data) != 1920*1080*3//2:
            raise RuntimeError("unexpected I420 layout")
        bits = [data[6*1920+bit*12+6] for bit in range(56)]
        seq = sum((x>128)<<i for i,x in enumerate(bits[:24]))
        stamp = sum((x>128)<<i for i,x in enumerate(bits[24:]))
        age = (time.time_ns()//1_000_000-stamp)&0xffffffff
        if age < 5000 and all(x<55 or x>195 for x in bits):
            if fps == 30 and seq == last_seq:
                continue
            last_seq = seq
            log(kind="capture_frame", id=seq, stamp=stamp, time=time.time_ns()/1e6)
            if segment and count < 120:
                segment.write(data)
            pub.stdin.write(data)
        count += 1
finally:
    log(kind="capture_end", last_frame_monotonic_ns=last, monotonic_ns=time.monotonic_ns(), time=time.time_ns()/1e6, count=count)
    pipeline.set_state(Gst.State.NULL)
    if segment:
        segment.close()
    pub.stdin.close()
    pub.wait(timeout=5)
