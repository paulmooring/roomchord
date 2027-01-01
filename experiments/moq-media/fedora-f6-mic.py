#!/usr/bin/python3
"""Recheck the HyperX signal, then conditionally repeat the F4 fixtures."""
import json
import subprocess as sp
import time
import wave
from pathlib import Path

import numpy as np

RATE = 48000
ROOT = Path(__file__).resolve().parent / "results"
RAW = ROOT / "raw" / "fedora-f6-mic"
RAW.mkdir(parents=True, exist_ok=True)


def device(kind):
    rows = sp.check_output(["pactl", "list", "short", kind], text=True).splitlines()
    return next(row.split()[1] for row in rows if "HyperX" in row and ".monitor" not in row)


def record(source):
    return sp.Popen(["parec", "-d", source, "--format=s16le", "--rate=48000",
                     "--channels=1", "--latency-msec=20", "--client-name=spec009-f6"],
                    stdout=sp.PIPE)


def read(p, seconds):
    data = p.stdout.read(RATE * 2 * seconds)
    if len(data) != RATE * 2 * seconds:
        raise RuntimeError("short recording")
    return data


def stop(p):
    if p.poll() is None:
        p.terminate()
    p.wait(timeout=5)


def normalized(data):
    return np.frombuffer(data, dtype="<i2").astype(float) / 32768


def db(value):
    return float(20 * np.log10(max(value, 1e-10)))


def stats(data):
    x = normalized(data)
    return dict(samples=len(x), seconds=len(x)/RATE, rmsDbfs=db(np.sqrt(np.mean(x*x))),
                peakDbfs=db(np.max(abs(x))), nonzeroSamples=int(np.count_nonzero(x)),
                nonzeroFraction=float(np.count_nonzero(x)/len(x)))


def capture(source, seconds):
    p = record(source)
    try:
        return read(p, seconds)
    finally:
        stop(p)


def wav(name, data):
    with wave.open(str(RAW/name), "wb") as f:
        f.setparams((1, 2, RATE, 0, "NONE", "not compressed"))
        f.writeframes(data)


source = device("sources")
result = {"started": time.strftime("%Y-%m-%d %H:%M:%S %Z")}
try:
    probe = capture(source, 5)
    result["probe"] = stats(probe)
    if result["probe"]["nonzeroSamples"] == 0:
        result["outcome"] = "still-silent"
    else:
        result["outcome"] = "signal-present"
        room = capture(source, 30)
        result["roomTone"] = stats(room)
        pcm = RAW / "room.pcm"
        pcm.write_bytes(room)
        result["processing"] = json.loads(sp.check_output(
            ["target/release/processing-probe", str(pcm)], text=True))
        # Same F4 frequencies, envelope and stream volume; only four seconds.
        phase = np.arange(RATE*4)/RATE % .5
        envelope = np.clip(np.minimum(phase/.003, (.075-phase)/.003), 0, 1)
        ref = (envelope * .04 * sum(np.sin(2*np.pi*f*phase)
               for f in (400,2200,4000)) * 32767).astype("<i2").tobytes()
        wav("far.wav", ref)
        p = record(source)
        play = None
        try:
            prefix = read(p, 1)
            play = sp.Popen(["paplay", "-d", device("sinks"), "--volume=32768",
                             "--client-name=spec009-f6", str(RAW/"far.wav")])
            data = prefix + read(p, 6)
            if play.wait(timeout=5) != 0:
                raise RuntimeError("playback failed")
            x, r = normalized(data), normalized(ref)
            n = 1 << (len(x)+len(r)-1).bit_length()
            dot = np.fft.irfft(np.fft.rfft(x,n)*np.conj(np.fft.rfft(r,n)),n)[:len(x)-len(r)+1]
            lag = int(np.argmax(abs(dot)))
            seg = x[lag:lag+len(r)]
            projection = dot[lag]/np.dot(r,r)
            result["bleed"] = dict(stats(data), projectedRmsDbfs=db(abs(projection)*np.sqrt(np.mean(r*r))),
                                  correlation=float(dot[lag]/(np.linalg.norm(seg)*np.linalg.norm(r))) if np.linalg.norm(seg) else None,
                                  lagMs=lag/RATE*1000, playbackSeconds=4, streamVolumePercent=50)
        finally:
            if play is not None:
                stop(play)
            stop(p)
finally:
    result["ended"] = time.strftime("%Y-%m-%d %H:%M:%S %Z")
    (ROOT/"fedora-f6-mic.json").write_text(json.dumps(result, indent=2)+"\n")
